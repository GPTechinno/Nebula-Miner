//! The window (BLIT): the NUCLEO-H743ZI2 drawn with its three LEDs lit as the
//! firmware sets them, its Ethernet link and CN13's VBUS; its state, the
//! emulation's pace and its buttons (RESET, PAUSE, REAL TIME); the test pool;
//! the hashboards on the hub, each rendered with its LED lit, what it measures
//! and does, plugged in and out at will; the logs, all or by source. The miner
//! runs in its own thread, paced to real time by default (the pool is real).

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use blit_desktop::{Application, Config, DesktopContext, EventLoopProxy, TaskScope};
use blit_gui::color::Color;
use blit_gui::image::ImageHandle;
use blit_gui::rectangle::Rectangle;
use blit_gui::style::{Border, BorderRadius};
use blit_gui::text::{Text, TextStyle};
use blit_gui_widget::layout::{Align, Sizing, flex};
use nebula_emu_common::gui::{
    self, ACCENT, At, BACKGROUND, BAD, Ctx, GOOD, LogPane, MUTED, PANEL, TEXT, Ui, button, glow,
    text,
};
use nebula_emu_common::pace::Pace;
use nebula_hb_emberone_emu::gui::{board_card, board_picture};
use nebula_hb_forgeaxe_emu::gui::board_card as forgeaxe_card;
use nebula_hb_hashhammer_emu::gui::board_card as hashhammer_card;
use nebula_hb_nerdqaxe_emu::gui::{board_card as nerdqaxe_card, board_picture as nerdqaxe_picture};
use nebula_test_pool::Stats;
use nebula_usb_hub::hashboard::View;
use stm32h7_rax::devices::rcc::RESET_PIN;

use crate::Options;
use crate::miner::{Line, Miner, PortView, Source};

const PS_PER_S: f64 = 1e12;
/// Real time between two snapshots for the window.
const FRAME: Duration = Duration::from_millis(33);
/// Log lines kept for the window.
const LOG_LINES: usize = 8000;
const GAP: f32 = 16.0;
/// A hashboard picture's side, and the boards a row.
const SIDE: f32 = 200.0;
const PER_ROW: usize = 4;
const LEFT_WIDTH: f32 = PER_ROW as f32 * (SIDE + 20.0) + (PER_ROW - 1) as f32 * GAP;
const LOGS_WIDTH: f32 = 560.0;
/// The NUCLEO's drawing.
const NUCLEO: (f32, f32) = (280.0, 200.0);

#[derive(Clone, Default)]
struct Snapshot {
    /// Green, yellow, red.
    leds: [bool; 3],
    vbus: bool,
    network_up: bool,
    pool: Option<Stats>,
    boards: Vec<PortView>,
    direct: bool,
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
    /// The NUCLEO's RESET button.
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
    let mut pending: Vec<Line> = Vec::new();
    let mut stopped: Option<String> = None;
    loop {
        match inbox.try_recv() {
            Ok(Command::Quit) | Err(TryRecvError::Disconnected) => break,
            Ok(Command::Reset) => {
                miner.nucleo.reset(RESET_PIN);
                pending.push(Line {
                    source: Source::Cb,
                    text: "emu: RESET pressed".into(),
                });
            }
            Ok(Command::Plug(b, plugged)) => {
                miner.plug(b, plugged);
                pending.push(Line {
                    source: Source::Hb(b),
                    text: format!(
                        "emu: hashboard {b} {}",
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
                std::thread::sleep(pace.ahead(miner.now()).min(FRAME));
            }
        } else {
            std::thread::sleep(FRAME);
        }
        if last_frame.elapsed() >= FRAME || stopped.is_some() {
            last_frame = Instant::now();
            let boards = miner.views();
            let pool = miner.pool();
            let machine = &miner.nucleo.machine;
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
                s.speed = (machine.now() - virt) as f64 / PS_PER_S / real;
                s.mips = (machine.instructions - instructions) as f64 / real / 1e6;
                window = (Instant::now(), machine.now(), machine.instructions);
            }
            s.virtual_s = machine.now() as f64 / PS_PER_S;
            s.asleep = machine.asleep as f64 / machine.now().max(1) as f64;
            s.leds = miner.nucleo.leds;
            s.vbus = miner.nucleo.vbus.load(std::sync::atomic::Ordering::Relaxed);
            s.network_up = miner.nucleo.network_up;
            s.pool = pool;
            s.boards = boards;
            s.direct = miner.direct;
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
    picture: Option<ImageHandle>,
    /// The NerdQAxe++'s picture.
    nerdqaxe_picture: Option<ImageHandle>,
}

const BOARD_WHITE: Color = Color::rgb(0xe8, 0xe8, 0xe3);
const INK: Color = Color::rgb(0x2e, 0x30, 0x34);
const METAL: Color = Color::rgb(0xb4, 0xb8, 0xbd);
const LED_OFF: Color = Color::rgb(0xc9, 0xc9, 0xc2);
/// LD1 to LD3: green, yellow, red.
const LEDS: [(&str, [u8; 3]); 3] = [
    ("LD1", [0x3d, 0xf5, 0x6b]),
    ("LD2", [0xff, 0xd0, 0x1c]),
    ("LD3", [0xff, 0x40, 0x40]),
];

/// A rectangle at `x`, `y` of `w` by `h` in the drawing.
fn shape<L: blit::Layout<Ctx>>(
    board: &mut blit::Ui<'_, Ctx, blit::state::Open<L>>,
    (x, y, w, h): (f32, f32, f32, f32),
    color: Color,
    radius: f32,
) {
    let id = board.id();
    board
        .place(
            id,
            At {
                x,
                y,
                width: w,
                height: h,
            },
        )
        .insert(
            Rectangle::new()
                .background(color)
                .radius(BorderRadius::all(radius)),
        );
}

/// A label at `x`, `y` in the drawing.
fn label<L: blit::Layout<Ctx>>(
    board: &mut blit::Ui<'_, Ctx, blit::state::Open<L>>,
    (x, y): (f32, f32),
    s: &str,
    size: f32,
    color: Color,
) {
    let id = board.id();
    board
        .place(
            id,
            At {
                x,
                y,
                width: 200.0,
                height: size + 4.0,
            },
        )
        .insert(Text::new(s).style(TextStyle::new().size(size).color(color)));
}

/// The NUCLEO-H743ZI2, drawn: the ST-LINK on top, the STM32H743 in the
/// middle, the user LEDs and the buttons, the RJ45 and CN13 on its lower edge.
fn nucleo(ui: Ui<'_>, snap: &Snapshot) {
    let (w, h) = NUCLEO;
    let mut outer = ui.layout(flex::column());
    let mut board = outer
        .child()
        .item(
            flex::item()
                .width(Sizing::fixed(w))
                .height(Sizing::fixed(h)),
        )
        .layout(flex::column());
    board.insert(
        Rectangle::new()
            .background(BOARD_WHITE)
            .border(Border::solid(1.5, Color::rgb(0xb9, 0xb9, 0xb0)))
            .radius(BorderRadius::all(8.0)),
    );
    // the ST-LINK V3E and its USB connector, the debugger, a part apart
    shape(
        &mut board,
        (2.0, 2.0, w - 4.0, 48.0),
        Color::rgb(0xda, 0xda, 0xd3),
        6.0,
    );
    shape(
        &mut board,
        (0.0, 50.0, w, 1.5),
        Color::rgb(0xa8, 0xa8, 0xa0),
        0.0,
    );
    shape(&mut board, (w / 2.0 - 16.0, 0.0, 32.0, 12.0), METAL, 2.0);
    label(&mut board, (10.0, 26.0), "ST-LINK V3E", 10.0, INK);
    label(&mut board, (10.0, 58.0), "NUCLEO-H743ZI2", 13.0, INK);
    // the STM32H743ZI
    shape(
        &mut board,
        (w / 2.0 - 30.0, 82.0, 60.0, 60.0),
        Color::rgb(0x1d, 0x1d, 0x1f),
        3.0,
    );
    label(
        &mut board,
        (w / 2.0 - 24.0, 100.0),
        "STM32",
        10.0,
        Color::rgb(0xd8, 0xd8, 0xd8),
    );
    label(
        &mut board,
        (w / 2.0 - 24.0, 114.0),
        "H743ZI",
        10.0,
        Color::rgb(0xd8, 0xd8, 0xd8),
    );
    // the user LEDs
    for (i, ((name, rgb), lit)) in LEDS.iter().zip(snap.leds).enumerate() {
        let x = 22.0 + 26.0 * i as f32;
        shape(&mut board, (x, 124.0, 12.0, 7.0), LED_OFF, 2.0);
        label(&mut board, (x - 3.0, 134.0), name, 8.5, INK);
        if lit {
            glow(&mut board, (x + 6.0, 127.5), (12.0, 7.0), *rgb);
        }
    }
    // B1 USER, B2 RESET
    shape(
        &mut board,
        (w - 92.0, 146.0, 18.0, 18.0),
        Color::rgb(0x2a, 0x6f, 0xd6),
        9.0,
    );
    shape(
        &mut board,
        (w - 58.0, 146.0, 18.0, 18.0),
        Color::rgb(0x22, 0x22, 0x24),
        9.0,
    );
    label(&mut board, (w - 96.0, 166.0), "USER", 8.5, INK);
    label(&mut board, (w - 64.0, 166.0), "RESET", 8.5, INK);
    // CN13, the USB OTG connector, and the RJ45 with its link LED
    shape(&mut board, (30.0, h - 12.0, 30.0, 12.0), METAL, 2.0);
    label(&mut board, (28.0, h - 28.0), "CN13", 8.5, INK);
    if snap.vbus {
        label(
            &mut board,
            (64.0, h - 28.0),
            "VBUS",
            8.5,
            Color::rgb(0x1f, 0x9d, 0x4a),
        );
    }
    shape(&mut board, (w - 150.0, h - 30.0, 48.0, 30.0), METAL, 2.0);
    shape(&mut board, (w - 146.0, h - 28.0, 8.0, 5.0), LED_OFF, 1.0);
    if snap.network_up {
        glow(
            &mut board,
            (w - 142.0, h - 25.5),
            (8.0, 5.0),
            [0x3d, 0xf5, 0x6b],
        );
    }
    label(&mut board, (w - 96.0, h - 22.0), "RJ45", 8.5, INK);
}

/// What the firmware shows with the LEDs.
fn leds_meaning(leds: [bool; 3]) -> (&'static str, Color) {
    match leds {
        [true, _, _] => ("mining: pool up, boards hashing", GOOD),
        [_, true, _] => ("pool up, no board hashing", Color::rgb(0xff, 0xd0, 0x1c)),
        [_, _, true] => ("no pool", BAD),
        _ => ("starting", MUTED),
    }
}

impl Application for App {
    type Input = Wake;
    type Graphics = blit_desktop::cpu::Backend;
    type Context = Ctx;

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
        {
            let mut top = left.child().layout(flex::row().gap(GAP));
            top.child().build(|ui: Ui<'_>| nucleo(ui, &snap));
            // the control board's state and the emulation's
            {
                let mut state = top
                    .child()
                    .item(flex::item().width(Sizing::fixed(300.0)))
                    .layout(flex::column().gap(6.0));
                state
                    .child()
                    .build(|ui: Ui<'_>| text(ui, "Control board", 16.0, ACCENT));
                let (meaning, color) = leds_meaning(snap.leds);
                state
                    .child()
                    .build(|ui: Ui<'_>| text(ui, &format!("LEDs: {meaning}"), 12.5, color));
                let network = if snap.network_up {
                    "Ethernet: up, 10.0.2.15 from DHCP"
                } else {
                    "Ethernet: waiting for DHCP"
                };
                state
                    .child()
                    .build(|ui: Ui<'_>| text(ui, network, 12.5, TEXT));
                let usb = format!(
                    "USB host (CN13): VBUS {}, {}",
                    if snap.vbus { "on" } else { "off" },
                    if snap.direct {
                        "a board on the port"
                    } else {
                        "a 7-port hub"
                    }
                );
                state.child().build(|ui: Ui<'_>| text(ui, &usb, 12.5, TEXT));
                let pace = [
                    format!(
                        "{:.1} s virtual, ×{:.2} real time{}",
                        snap.virtual_s,
                        snap.speed,
                        if snap.paused { ", paused" } else { "" }
                    ),
                    format!(
                        "STM32H743 {:.0} MIPS, asleep {:.0} %",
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
            {
                let mut pool = top
                    .child()
                    .item(
                        flex::item()
                            .width(Sizing::fixed(LEFT_WIDTH - NUCLEO.0 - 300.0 - 2.0 * GAP)),
                    )
                    .layout(flex::column().gap(6.0))
                    .pad(10.0);
                pool.insert(
                    Rectangle::new()
                        .background(PANEL)
                        .radius(BorderRadius::all(8.0)),
                );
                pool.child()
                    .build(|ui: Ui<'_>| text(ui, "Test pool", 16.0, ACCENT));
                let lines: Vec<(String, Color)> = match &snap.pool {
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
                    pool.child()
                        .build(|ui: Ui<'_>| text(ui, line, 12.5, *color));
                }
            }
        }
        let hub = if snap.direct {
            "On CN13".to_string()
        } else {
            format!("On the hub: {} hashboards", snap.boards.len())
        };
        left.child()
            .build(|ui: Ui<'_>| text(ui, &hub, 14.0, ACCENT));
        for (r, row) in snap.boards.chunks(PER_ROW).enumerate() {
            let mut line = left.child().layout(flex::row().gap(GAP));
            for (i, port) in row.iter().enumerate() {
                let b = r * PER_ROW + i;
                let place = if snap.direct {
                    "the root port".to_string()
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
    let rows = (o.boards + o.forgeaxes + o.hashhammers + o.nerdqaxes)
        .div_ceil(PER_ROW)
        .max(1);
    *HANDOFF.lock().unwrap() = Some((o, pool));
    blit_desktop::run::<App>(Config {
        title: "Nebula miner emulator".into(),
        width: (LEFT_WIDTH + LOGS_WIDTH + 3.0 * GAP) as u32,
        height: (NUCLEO.1 + 40.0 + rows as f32 * (SIDE + 190.0 + GAP) + 3.0 * GAP) as u32,
        context: DesktopContext::new(gui::graphics()),
    })
    .expect("window");
    if let Some(session) = SESSION.lock().unwrap().take() {
        session.stop();
    }
}
