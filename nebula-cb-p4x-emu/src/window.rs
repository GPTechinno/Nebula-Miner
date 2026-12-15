//! The window (BLIT): the M5Stack CoreP4X drawn, its aluminium frame, its
//! black bezel and its 480 × 480 screen at its size, showing what the
//! firmware draws; the control board's state (its rails, its Ethernet, its
//! display), the emulation's pace and its buttons
//! (RESET, PAUSE, REAL TIME); the test pool; the hashboards on the USB-C host
//! port; the logs, all or by source. The miner runs in its own thread, paced
//! to real time by default (the pool is real).

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use blit::LogicalPoint;
use blit_desktop::{Application, Config, DesktopContext, EventLoopProxy, TaskScope};
use blit_gui::color::Color;
use blit_gui::image::{Image, ImageData, ImageFormat, ImageHandle, ImagePixels, ImageSampling};
use blit_gui::rectangle::Rectangle;
use blit_gui::shadow::Shadow;
use blit_gui::style::{Border, BorderRadius, GradientStop, LinearGradient};
use blit_gui_widget::layout::{Align, Sizing, flex};
use nebula_emu_common::gui::{
    self, ACCENT, At, BACKGROUND, BAD, Ctx, GOOD, LogPane, MUTED, PANEL, TEXT, Ui, button, text,
};
use nebula_emu_common::pace::Pace;
use nebula_hb_emberone_emu::gui::{board_card, board_picture};
use nebula_hb_forgeaxe_emu::gui::board_card as forgeaxe_card;
use nebula_hb_hashhammer_emu::gui::board_card as hashhammer_card;
use nebula_hb_nerdqaxe_emu::gui::{board_card as nerdqaxe_card, board_picture as nerdqaxe_picture};
use nebula_test_pool::Stats;
use nebula_usb_hub::hashboard::View;

use crate::corep4x::{Traffic, UsbState};
use crate::display::{DisplayState, SIDE as SCREEN_SIDE, Screen};
use crate::miner::{Line, Miner, PortView, Source};
use crate::{Options, usb_c_line};

const PS_PER_S: f64 = 1e12;
/// Real time between two snapshots for the window.
const REFRESH: Duration = Duration::from_millis(33);
/// Log lines kept for the window.
const LOG_LINES: usize = 8000;
const GAP: f32 = 16.0;
/// A hashboard picture's side, and the boards a row.
const SIDE: f32 = 200.0;
const PER_ROW: usize = 4;
const LEFT_WIDTH: f32 = PER_ROW as f32 * (SIDE + 20.0) + (PER_ROW - 1) as f32 * GAP;
const LOGS_WIDTH: f32 = 560.0;

/// The CoreP4X drawn: the screen at its size, the bezel around it, the frame
/// around the bezel, rounded.
const SCREEN: f32 = SCREEN_SIDE as f32;
const BEZEL: f32 = 38.0;
const FRAME: f32 = 18.0;
const DEVICE: f32 = SCREEN + 2.0 * (BEZEL + FRAME);
const FRAME_RADIUS: f32 = 48.0;
const BEZEL_RADIUS: f32 = 34.0;
const STATE_WIDTH: f32 = LEFT_WIDTH - DEVICE - GAP;
/// The hashboards' heading under the device, and a row of their cards.
const BOARDS_HEADING: f32 = 40.0;
const CARD: f32 = SIDE + 190.0;

/// The frame, anodised aluminium, light from the top left.
static ALUMINIUM: [GradientStop; 3] = [
    GradientStop::new(0.0, Color::rgb(0xd8, 0xda, 0xdd)),
    GradientStop::new(0.5, Color::rgb(0xc8, 0xca, 0xcd)),
    GradientStop::new(1.0, Color::rgb(0xb6, 0xb9, 0xbd)),
];
/// Its outer edge, lighter.
static ALUMINIUM_EDGE: [GradientStop; 2] = [
    GradientStop::new(0.0, Color::rgb(0xf2, 0xf3, 0xf5)),
    GradientStop::new(1.0, Color::rgb(0xd6, 0xd8, 0xdb)),
];
/// Where the frame meets the bezel.
const CHAMFER: Color = Color::rgb(0x8e, 0x92, 0x97);
const BEZEL_BLACK: Color = Color::rgb(0x18, 0x19, 0x1b);
/// The light's direction on the frame, degrees from the right, clockwise.
const LIGHT: f32 = 60.0;

#[derive(Clone, Default)]
struct Snapshot {
    screen: Option<Screen>,
    cpu_mhz: u64,
    /// The M5IOE1's rails: the shared 3.3 V, the USB-C host port's 5 V.
    rail_3v3: bool,
    usb_c_5v: bool,
    /// The PHY's link, the address the router leased, the firmware's word
    /// that its network is up, the MAC's frames.
    link: bool,
    ip: Option<Ipv4Addr>,
    network_up: bool,
    traffic: Traffic,
    display: DisplayState,
    /// The USB host, and whether the OTG drives the USB-C port's PHY.
    usb: UsbState,
    usb_c_routed: bool,
    /// The hashboards on the USB-C port, and whether one is there alone.
    boards: Vec<PortView>,
    direct: bool,
    pool: Option<Stats>,
    logs: VecDeque<(Source, String)>,
    log_count: u64,
    virtual_s: f64,
    /// Virtual time over real time, lately.
    speed: f64,
    mips: f64,
    asleep: f64,
    paused: bool,
    realtime: bool,
    stopped: Option<String>,
}

enum Command {
    /// The CoreP4X's RESET button.
    Reset,
    /// Hashboard `b`'s cable in or out.
    Plug(usize, bool),
    Pause(bool),
    RealTime(bool),
    Quit,
}

struct Session {
    snapshot: Arc<Mutex<Snapshot>>,
    commands: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    fn stop(mut self) {
        self.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn start(o: Options, pool: Option<Arc<Mutex<Stats>>>, wake: impl Fn() + Send + 'static) -> Session {
    let snapshot = Arc::new(Mutex::new(Snapshot {
        realtime: true,
        ..Snapshot::default()
    }));
    let (commands, inbox) = channel();
    let shared = snapshot.clone();
    let thread = std::thread::spawn(move || emulate(o, pool, inbox, shared, wake));
    Session {
        snapshot,
        commands,
        thread: Some(thread),
    }
}

fn emulate(
    o: Options,
    pool: Option<Arc<Mutex<Stats>>>,
    inbox: Receiver<Command>,
    shared: Arc<Mutex<Snapshot>>,
    wake: impl Fn(),
) {
    let mut miner = match Miner::new(&o, pool) {
        Ok(miner) => miner,
        Err(e) => {
            shared.lock().unwrap().stopped = Some(e);
            wake();
            return;
        }
    };
    let mut paused = false;
    let mut realtime = true;
    let mut pace = Pace::new(miner.now());
    let mut last_frame = Instant::now();
    let mut window = (Instant::now(), miner.now(), 0u64);
    let mut pending: Vec<Line> = vec![Line {
        source: Source::Cb,
        text: usb_c_line(&o),
    }];
    let mut stopped: Option<String> = None;
    loop {
        match inbox.try_recv() {
            Ok(Command::Quit) | Err(TryRecvError::Disconnected) => break,
            Ok(Command::Reset) => {
                miner.board.reset();
                pending.push(Line {
                    source: Source::Cb,
                    text: format!(
                        "{:>10.3} ms  [cb] emu: RESET pressed",
                        miner.now() as f64 / PS_PER_S * 1e3
                    ),
                });
            }
            Ok(Command::Plug(b, plugged)) => {
                miner.plug(b, plugged);
                pending.push(Line {
                    source: Source::Hb(b),
                    text: format!(
                        "{:>10.3} ms  [hb{b}] emu: hashboard {b} {}",
                        miner.now() as f64 / PS_PER_S * 1e3,
                        if plugged { "plugged in" } else { "unplugged" }
                    ),
                });
            }
            Ok(Command::Pause(on)) => {
                paused = on;
                pace = Pace::new(miner.now());
            }
            Ok(Command::RealTime(on)) => {
                realtime = on;
                pace = Pace::new(miner.now());
            }
            Err(TryRecvError::Empty) => {}
        }
        if stopped.is_none() && !paused {
            if let Err(e) = miner.step(&mut pending) {
                pending.push(Line {
                    source: Source::Cb,
                    text: format!("emu: {e}"),
                });
                stopped = Some(e);
            }
            if realtime {
                std::thread::sleep(pace.ahead(miner.now()).min(REFRESH));
            }
        } else {
            std::thread::sleep(REFRESH);
        }
        if last_frame.elapsed() >= REFRESH || stopped.is_some() {
            last_frame = Instant::now();
            let pool = miner.pool();
            let boards = miner.views();
            // the screen made again at most once a snapshot
            let screen = miner.board.screen().clone();
            let board = &miner.board;
            let traffic = board.traffic();
            let usb = board.usb();
            let chip = &board.chip;
            let cpu = chip.periph().freqs().cpu;
            let mut s = shared.lock().unwrap();
            for line in pending.drain(..) {
                s.logs.push_back((line.source, line.text));
                s.log_count += 1;
            }
            while s.logs.len() > LOG_LINES {
                s.logs.pop_front();
            }
            let (wall, virt, instructions) = window;
            let real = wall.elapsed().as_secs_f64();
            if real >= 1.0 {
                s.speed = (chip.now() - virt) as f64 / PS_PER_S / real;
                s.mips = (chip.instructions - instructions) as f64 / real / 1e6;
                window = (Instant::now(), chip.now(), chip.instructions);
            }
            s.virtual_s = chip.now() as f64 / PS_PER_S;
            s.asleep = chip.asleep as f64 / chip.now().max(1) as f64;
            s.cpu_mhz = cpu / 1_000_000;
            s.rail_3v3 = board.rail_3v3;
            s.usb_c_5v = board.usb_c_5v.load(Ordering::Relaxed);
            s.link = board.link.load(Ordering::Relaxed);
            s.ip = board.ip;
            s.network_up = board.network_up;
            s.traffic = traffic;
            s.display = board.display();
            s.usb = usb;
            s.usb_c_routed = board.usb_c_routed.load(Ordering::Relaxed);
            s.boards = boards;
            s.direct = miner.direct;
            s.pool = pool;
            if s.screen
                .as_ref()
                .is_none_or(|shown| shown.generation != screen.generation)
            {
                s.screen = Some(screen);
            }
            s.paused = paused;
            s.realtime = realtime;
            s.stopped = stopped.clone();
            drop(s);
            wake();
        }
    }
}

/// Which logs the pane shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    ControlBoard,
    Hashboards,
    Pool,
}

impl Filter {
    fn shows(self, source: Source) -> bool {
        match self {
            Filter::All => true,
            Filter::ControlBoard => source == Source::Cb,
            Filter::Hashboards => matches!(source, Source::Hb(_)),
            Filter::Pool => source == Source::Pool,
        }
    }
}

/// Wakes the window after each snapshot.
pub struct Wake;

/// What [`run`] hands to the window: the options and the pool.
type Handoff = (Options, Option<Arc<Mutex<Stats>>>);

static HANDOFF: Mutex<Option<Handoff>> = Mutex::new(None);
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

struct App {
    snapshot: Arc<Mutex<Snapshot>>,
    logs: LogPane,
    filter: Filter,
    /// The screen's picture, and the generation of the screen it shows.
    screen: Option<(u64, ImageHandle)>,
    /// The emberOne/00's picture.
    picture: Option<ImageHandle>,
    /// The NerdQAxe++'s picture.
    nerdqaxe_picture: Option<ImageHandle>,
}

/// A layer of the drawing at `x`, `y`, `w` by `h`, out of its parent's flow.
fn at((x, y, width, height): (f32, f32, f32, f32)) -> At {
    At {
        x,
        y,
        width,
        height,
    }
}

/// The test pool's panel: its client and the worker it authorized, the
/// shares it accepted and rejected, the best one and the difficulty it sets,
/// the jobs it sent; `None` when there is no pool.
fn pool_panel(ui: Ui<'_>, pool: Option<&Stats>) {
    let mut panel = ui.layout(flex::column().gap(6.0)).pad(10.0);
    panel.insert(
        Rectangle::new()
            .background(PANEL)
            .radius(BorderRadius::all(8.0)),
    );
    panel
        .child()
        .build(|ui: Ui<'_>| text(ui, "Test pool", 16.0, ACCENT));
    let lines: Vec<(String, Color)> = match pool {
        None => vec![("none (--no-pool)".into(), MUTED)],
        Some(p) => vec![
            (
                match (&p.client, &p.worker) {
                    (Some(_), Some(w)) => format!("{w} authorized"),
                    (Some(c), None) => format!("{c} connected"),
                    _ => "no client".into(),
                },
                if p.worker.is_some() { GOOD } else { MUTED },
            ),
            (
                format!("{} shares accepted", p.accepted),
                if p.accepted > 0 { GOOD } else { TEXT },
            ),
            (
                format!("{} rejected", p.rejected),
                if p.rejected > 0 { BAD } else { TEXT },
            ),
            (
                format!("best {:.3e}, set {:.0e}", p.best, p.difficulty),
                TEXT,
            ),
            (
                format!("{} job{} sent", p.jobs, if p.jobs == 1 { "" } else { "s" }),
                MUTED,
            ),
        ],
    };
    for (line, color) in &lines {
        panel
            .child()
            .build(|ui: Ui<'_>| text(ui, line, 12.5, *color));
    }
}

/// The CoreP4X from the front: a rounded square of aluminium, a black bezel
/// inside it, the screen in the middle (dark until the firmware shows a
/// frame and lights its backlight).
fn corep4x(ui: Ui<'_>, screen: Option<&ImageHandle>) {
    let mut outer = ui.layout(flex::column());
    let mut device = outer
        .child()
        .item(
            flex::item()
                .width(Sizing::fixed(DEVICE))
                .height(Sizing::fixed(DEVICE)),
        )
        .layout(flex::column());
    let id = device.id();
    device.place(id, at((0.0, 0.0, DEVICE, DEVICE))).insert(
        Shadow::new(Color::rgba(0, 0, 0, 0xa0))
            .blur(22.0)
            .spread(1.0)
            .offset(LogicalPoint::new(0.0, 8.0))
            .radius(BorderRadius::all(FRAME_RADIUS)),
    );
    device.place(id, at((0.0, 0.0, DEVICE, DEVICE))).insert(
        Rectangle::new()
            .background(LinearGradient::new(&ALUMINIUM).angle(LIGHT))
            .border(Border::gradient(
                2.0,
                LinearGradient::new(&ALUMINIUM_EDGE).angle(LIGHT),
            ))
            .radius(BorderRadius::all(FRAME_RADIUS)),
    );
    let inner = DEVICE - 2.0 * FRAME;
    device.place(id, at((FRAME, FRAME, inner, inner))).insert(
        Rectangle::new()
            .background(BEZEL_BLACK)
            .border(Border::solid(1.5, CHAMFER))
            .radius(BorderRadius::all(BEZEL_RADIUS)),
    );
    let glass = at((FRAME + BEZEL, FRAME + BEZEL, SCREEN, SCREEN));
    match screen {
        Some(picture) => device
            .place(id, glass)
            .insert(Image::new(picture).sampling(ImageSampling::Nearest)),
        None => device
            .place(id, glass)
            .insert(Rectangle::new().background(Color::rgb(0, 0, 0))),
    }
}

impl Application for App {
    type Input = Wake;
    type Graphics = blit_desktop::cpu::Backend;
    type Context = gui::Ctx;

    fn new(proxy: EventLoopProxy<Wake>, _: TaskScope<Self>, ctx: &mut Ctx) -> Self {
        let picture = board_picture(ctx);
        let nerdqaxe_picture = nerdqaxe_picture(ctx);
        let (o, pool) = HANDOFF.lock().unwrap().take().expect("emulator handoff");
        let session = start(o, pool, move || {
            let _ = proxy.send_event(Wake);
        });
        let snapshot = session.snapshot.clone();
        *SESSION.lock().unwrap() = Some(session);
        Self {
            snapshot,
            logs: LogPane::default(),
            filter: Filter::All,
            screen: None,
            picture,
            nerdqaxe_picture,
        }
    }

    fn input(&mut self, _: Wake) {}

    fn build(&mut self, ui: Ui<'_>) {
        let snap = self.snapshot.lock().unwrap().clone();
        let mut root = ui.layout(flex::row().gap(GAP)).pad(GAP);
        root.insert(Rectangle::new().background(BACKGROUND));
        let reset;
        let pause;
        let realtime;
        let mut plug = None;

        let mut left = root
            .child()
            .item(flex::item().width(Sizing::fixed(LEFT_WIDTH)))
            .layout(flex::column().gap(GAP));
        if let Some(screen) = &snap.screen
            && self
                .screen
                .as_ref()
                .is_none_or(|(generation, _)| *generation != screen.generation)
            && let Ok(image) = left.context_mut().create_image(ImageData::new(
                ImagePixels::Owned(screen.rgba.as_slice().into()),
                ImageFormat::Rgba8,
                SCREEN_SIDE,
                SCREEN_SIDE,
            ))
        {
            self.screen = Some((screen.generation, image));
        }
        {
            let mut top = left.child().layout(flex::row().gap(GAP));
            let picture = self.screen.as_ref().map(|(_, image)| image);
            top.child().build(|ui: Ui<'_>| corep4x(ui, picture));
            let mut column = top
                .child()
                .item(flex::item().width(Sizing::fixed(STATE_WIDTH)))
                .layout(flex::column().gap(GAP));
            // the control board's state and the emulation's
            {
                let mut state = column.child().layout(flex::column().gap(6.0));
                state
                    .child()
                    .build(|ui: Ui<'_>| text(ui, "Control board", 16.0, ACCENT));
                let chip = if snap.cpu_mhz > 0 {
                    format!("M5Stack CoreP4X, ESP32-P4 at {} MHz", snap.cpu_mhz)
                } else {
                    "M5Stack CoreP4X, ESP32-P4".into()
                };
                state
                    .child()
                    .build(|ui: Ui<'_>| text(ui, &chip, 12.5, TEXT));
                let on_off = |on: bool| if on { "on" } else { "off" };
                let ethernet = match (snap.link, snap.ip) {
                    (false, _) => ("Ethernet (IP101GRI): link down".to_string(), MUTED),
                    (true, None) => ("Ethernet: link up, no lease yet".to_string(), TEXT),
                    (true, Some(ip)) => (
                        format!("Ethernet: link up, {ip} by DHCP"),
                        if snap.network_up { GOOD } else { TEXT },
                    ),
                };
                let display = &snap.display;
                let usb = match (snap.usb_c_5v, snap.usb_c_routed, snap.usb.enabled) {
                    (false, _, _) => ("USB-C host port: no 5 V".to_string(), MUTED),
                    (true, false, _) => (
                        "USB-C host port: 5 V on, the OTG elsewhere".to_string(),
                        MUTED,
                    ),
                    (true, true, false) => (
                        format!(
                            "USB-C host port: 5 V on, {}",
                            if snap.boards.is_empty() {
                                "nothing plugged in"
                            } else {
                                "port disabled"
                            }
                        ),
                        TEXT,
                    ),
                    (true, true, true) => (
                        format!(
                            "USB-C host port: {} on the OTG",
                            if snap.direct { "a board" } else { "a hub" }
                        ),
                        GOOD,
                    ),
                };
                let usb_traffic = (
                    format!(
                        "transactions: {}, {} NAKed",
                        snap.usb.transactions, snap.usb.naks
                    ),
                    MUTED,
                );
                let lines = [
                    (
                        format!(
                            "Rails (M5IOE1): 3.3 V {}, USB-C 5 V {}",
                            on_off(snap.rail_3v3),
                            on_off(snap.usb_c_5v)
                        ),
                        if snap.rail_3v3 { TEXT } else { MUTED },
                    ),
                    ethernet,
                    (
                        format!(
                            "frames: {} out, {} in, {} dropped",
                            snap.traffic.sent, snap.traffic.received, snap.traffic.dropped
                        ),
                        if snap.traffic.dropped > 0 { BAD } else { MUTED },
                    ),
                    usb,
                    usb_traffic,
                    (
                        format!("Display: {}", display.describe()),
                        if display.shows {
                            GOOD
                        } else if display.powered {
                            TEXT
                        } else {
                            MUTED
                        },
                    ),
                ];
                for (line, color) in &lines {
                    state
                        .child()
                        .build(|ui: Ui<'_>| text(ui, line, 12.5, *color));
                }
                let pace = [
                    format!(
                        "{:.1} s virtual, ×{:.2} real time{}",
                        snap.virtual_s,
                        snap.speed,
                        if snap.paused { ", paused" } else { "" }
                    ),
                    format!(
                        "ESP32-P4 {:.0} MIPS, asleep {:.0} %",
                        snap.mips,
                        100.0 * snap.asleep
                    ),
                ];
                for line in &pace {
                    state
                        .child()
                        .build(|ui: Ui<'_>| text(ui, line, 11.5, MUTED));
                }
                if let Some(stopped) = &snap.stopped {
                    state
                        .child()
                        .build(|ui: Ui<'_>| text(ui, stopped, 12.5, BAD));
                }
                let mut buttons = state
                    .child()
                    .layout(flex::row().gap(8.0).align(Align::Center));
                reset = buttons
                    .child()
                    .build(|ui: Ui<'_>| button(ui, "RESET", false));
                pause = buttons
                    .child()
                    .build(|ui: Ui<'_>| button(ui, "PAUSE", snap.paused));
                realtime = buttons
                    .child()
                    .build(|ui: Ui<'_>| button(ui, "REAL TIME", snap.realtime));
            }
            // the pool
            column
                .child()
                .item(flex::item().width(Sizing::fixed(STATE_WIDTH)))
                .build(|ui: Ui<'_>| pool_panel(ui, snap.pool.as_ref()));
        }
        // the hashboards: each one's card, its place on the hub and its USB
        // address, PER_ROW a row
        let heading = match (snap.boards.len(), snap.direct) {
            (0, _) => "On the USB-C host port: nothing (no hashboard firmware given)".to_string(),
            (_, true) => "On the USB-C host port: a hashboard".to_string(),
            (n, false) => format!(
                "On the USB-C host port: a hub, {n} hashboard{}",
                if n == 1 { "" } else { "s" }
            ),
        };
        left.child()
            .build(|ui: Ui<'_>| text(ui, &heading, 14.0, ACCENT));
        for (r, row) in snap.boards.chunks(PER_ROW).enumerate() {
            let mut line = left.child().layout(flex::row().gap(GAP));
            for (i, port) in row.iter().enumerate() {
                let b = r * PER_ROW + i;
                let place = if snap.direct {
                    "the USB-C port".to_string()
                } else {
                    format!("hub port {}", b + 1)
                };
                let note = if !port.plugged {
                    (format!("{place}: unplugged"), MUTED)
                } else if port.address == 0 {
                    (format!("{place}: not enumerated"), MUTED)
                } else {
                    (format!("{place}: USB address {}", port.address), TEXT)
                };
                let buttons = [if port.plugged {
                    ("UNPLUG", false)
                } else {
                    ("PLUG IN", true)
                }];
                let title = format!("{} #{b}", port.name);
                let clicked = line.child().build(|ui: Ui<'_>| match &port.board {
                    View::EmberOne(view) => board_card(
                        ui,
                        self.picture.as_ref(),
                        &title,
                        view,
                        SIDE,
                        &[note],
                        &buttons,
                    ),
                    View::ForgeAxe(view) => {
                        forgeaxe_card(ui, &title, view, SIDE, &[note], &buttons)
                    }
                    View::HashHammer(view) => {
                        hashhammer_card(ui, &title, view, SIDE, &[note], &buttons)
                    }
                    View::NerdQAxe(view) => nerdqaxe_card(
                        ui,
                        self.nerdqaxe_picture.as_ref(),
                        &title,
                        view,
                        SIDE,
                        &[note],
                        &buttons,
                    ),
                });
                if clicked.is_some() {
                    plug = Some((b, !port.plugged));
                }
            }
        }
        drop(left);

        // The logs.
        {
            let mut logs = root
                .child()
                .item(flex::item().width(Sizing::fixed(LOGS_WIDTH)).grow())
                .layout(flex::column().gap(8.0))
                .pad(12.0);
            logs.insert(
                Rectangle::new()
                    .background(PANEL)
                    .radius(BorderRadius::all(8.0)),
            );
            let mut head = logs
                .child()
                .layout(flex::row().gap(8.0).align(Align::Center));
            head.child()
                .build(|ui: Ui<'_>| text(ui, "Logs", 14.0, ACCENT));
            for (name, filter) in [
                ("ALL", Filter::All),
                ("CONTROL BOARD", Filter::ControlBoard),
                ("HASHBOARDS", Filter::Hashboards),
                ("POOL", Filter::Pool),
            ] {
                if head
                    .child()
                    .build(|ui: Ui<'_>| button(ui, name, self.filter == filter))
                {
                    self.filter = filter;
                }
            }
            drop(head);
            let filter = self.filter;
            let shown: Vec<&str> = snap
                .logs
                .iter()
                .filter(|(source, _)| filter.shows(*source))
                .map(|(_, line)| line.as_str())
                .collect();
            let pane = &mut self.logs;
            logs.child()
                .item(flex::item().grow())
                .build(|ui: Ui<'_>| pane.build(ui, &shown));
        }
        if let Some(session) = SESSION.lock().unwrap().as_ref() {
            if reset {
                session.send(Command::Reset);
            }
            if pause {
                session.send(Command::Pause(!snap.paused));
            }
            if realtime {
                session.send(Command::RealTime(!snap.realtime));
            }
            if let Some((b, plugged)) = plug {
                session.send(Command::Plug(b, plugged));
            }
        }
    }
}

/// Opens the window with the miner of `o` running on `pool`, until it closes.
pub fn run(o: Options, pool: Option<Arc<Mutex<Stats>>>) {
    let rows = (o.boards + o.forgeaxes + o.hashhammers + o.nerdqaxes).div_ceil(PER_ROW);
    *HANDOFF.lock().unwrap() = Some((o, pool));
    blit_desktop::run::<App>(Config {
        // the Nebula miner's emulators share their title: the flake's window
        // rules on Hyprland match it
        title: "Nebula miner emulator".into(),
        width: (LEFT_WIDTH + LOGS_WIDTH + 3.0 * GAP) as u32,
        height: (DEVICE + BOARDS_HEADING + rows as f32 * (CARD + GAP) + 3.0 * GAP) as u32,
        context: DesktopContext::new(gui::graphics()),
    })
    .expect("window");
    if let Some(session) = SESSION.lock().unwrap().take() {
        session.stop();
    }
}
