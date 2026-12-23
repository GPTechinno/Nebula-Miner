//! The window (BLIT): each board's card (its drawing with its ring and LEDs lit,
//! what it measures and does, what the control board's side of it saw), the
//! emulation's pace and its PAUSE, REAL TIME and RESTART buttons, the logs.
//! The boards run in their own thread.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use blit_desktop::{Application, Config, DesktopContext, EventLoopProxy, TaskScope};
use blit_gui::color::Color;
use blit_gui::rectangle::Rectangle;
use blit_gui::style::BorderRadius;
use blit_gui_widget::layout::{Align, Sizing, flex};
use nebula_emu_common::gui::{
    self, ACCENT, BACKGROUND, BAD, Ctx, GOOD, LogPane, MUTED, PANEL, TEXT, Ui, button, text,
};
use nebula_emu_common::pace::Pace;
use nebula_hb_forgeaxe_emu::gui::board_card;
use nebula_hb_forgeaxe_emu::view::BoardView;
use nebula_hicd::{DiagState, DiagStatus};

use crate::Options;
use crate::rig::{HostView, Rig};

const PS_PER_MS: u64 = 1_000_000_000;
/// Real time between two snapshots for the window.
const FRAME: Duration = Duration::from_millis(33);
/// Log lines kept for the window.
const LOG_LINES: usize = 5000;
const GAP: f32 = 16.0;
const SIDE_WIDTH: f32 = 600.0;

#[derive(Clone, Default)]
struct Snapshot {
    boards: Vec<(BoardView, HostView)>,
    logs: VecDeque<String>,
    log_count: u64,
    virtual_s: f64,
    /// Virtual time over real time, lately.
    speed: f64,
    mips: f64,
    paused: bool,
    realtime: bool,
    /// Why the boards stopped.
    stopped: Option<String>,
}

enum Command {
    Pause(bool),
    RealTime(bool),
    /// Starts every board again from power on.
    Restart,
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

fn start(o: Options, wake: impl Fn() + Send + 'static) -> Session {
    let snapshot = Arc::new(Mutex::new(Snapshot {
        realtime: o.realtime,
        ..Snapshot::default()
    }));
    let (commands, inbox) = channel();
    let shared = snapshot.clone();
    let thread = std::thread::spawn(move || emulate(o, inbox, shared, wake));
    Session {
        snapshot,
        commands,
        thread: Some(thread),
    }
}

fn log(s: &mut Snapshot, line: String) {
    s.logs.push_back(line);
    s.log_count += 1;
    while s.logs.len() > LOG_LINES {
        s.logs.pop_front();
    }
}

fn emulate(o: Options, inbox: Receiver<Command>, shared: Arc<Mutex<Snapshot>>, wake: impl Fn()) {
    let mut rig = Rig::new(&o);
    let mut paused = false;
    let mut realtime = o.realtime;
    let mut pace = Pace::new(0);
    let mut last_frame = Instant::now();
    let mut window = (Instant::now(), 0u64, 0u64);
    let mut pending: Vec<String> = Vec::new();
    let mut stopped: Option<String> = None;
    if let Err(e) = &rig {
        stopped = Some(e.clone());
    }
    loop {
        match inbox.try_recv() {
            Ok(Command::Quit) | Err(TryRecvError::Disconnected) => break,
            Ok(Command::Pause(on)) => paused = on,
            Ok(Command::RealTime(on)) => {
                realtime = on;
                if let Ok(r) = &rig {
                    pace = Pace::new(r.ms() * PS_PER_MS);
                }
            }
            Ok(Command::Restart) => {
                rig = Rig::new(&o);
                stopped = rig.as_ref().err().cloned();
                pending.push("emu: every board restarted from power on".into());
                pace = Pace::new(0);
                window = (Instant::now(), 0, 0);
                shared.lock().unwrap().boards.clear();
            }
            Err(TryRecvError::Empty) => {}
        }
        match rig.as_mut() {
            Ok(r) if stopped.is_none() && !paused => {
                if let Err(e) = r.step(&mut pending) {
                    pending.push(format!("emu: {e}"));
                    stopped = Some(e);
                }
                if realtime {
                    std::thread::sleep(pace.ahead(r.ms() * PS_PER_MS).min(FRAME));
                }
            }
            _ => std::thread::sleep(FRAME),
        }
        if last_frame.elapsed() >= FRAME || stopped.is_some() || paused {
            last_frame = Instant::now();
            let views = rig.as_mut().map(Rig::views).unwrap_or_default();
            let mut s = shared.lock().unwrap();
            for line in pending.drain(..) {
                log(&mut s, line);
            }
            if let Ok(r) = &rig {
                let (wall, virt, instructions) = window;
                let real = wall.elapsed().as_secs_f64();
                if real >= 1.0 {
                    s.speed = (r.ms() - virt) as f64 / 1000.0 / real;
                    s.mips = (r.instructions() - instructions) as f64 / real / 1e6;
                    window = (Instant::now(), r.ms(), r.instructions());
                }
                s.virtual_s = r.ms() as f64 / 1000.0;
            }
            s.boards = views;
            s.paused = paused;
            s.realtime = realtime;
            s.stopped = stopped.clone();
            drop(s);
            wake();
        }
    }
}

/// Wakes the window after each snapshot.
pub struct Wake;

static HANDOFF: Mutex<Option<Options>> = Mutex::new(None);
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

struct App {
    snapshot: Arc<Mutex<Snapshot>>,
    logs: LogPane,
}

/// Boards a row, and their drawings' width.
fn grid(boards: usize) -> (usize, f32) {
    match boards {
        0..=2 => (boards.max(1), 360.0),
        3..=4 => (2, 300.0),
        _ => (3, 260.0),
    }
}

/// What the board says of its diagnosis, and the power it was given.
fn diag_notes(h: &HostView) -> Vec<(String, Color)> {
    let mut notes = Vec::new();
    match h.diag {
        Some(DiagStatus {
            state: DiagState::Running,
            points,
            trying,
            ..
        }) => {
            let trying = trying.map_or(String::new(), |s| {
                format!(", trying {} MHz {} mV", s.freq_mhz, s.vdd_mv)
            });
            notes.push((format!("diagnosis: {points} points{trying}"), ACCENT));
        }
        _ => {
            if let (Some(first), Some(last)) = (h.points.first(), h.points.last()) {
                let w = |mw: u32| f64::from(mw) / 1e3;
                notes.push((
                    format!(
                        "diagnosed: {} points, {:.1} to {:.1} W",
                        h.points.len(),
                        w(first.power_mw),
                        w(last.power_mw)
                    ),
                    TEXT,
                ));
            }
        }
    }
    if let Some(mw) = h.power_mw {
        notes.push((format!("{} W given", mw / 1000), TEXT));
    }
    notes
}

/// The notes of the control board's side of a board.
fn host_notes(h: &HostView) -> Vec<(String, Color)> {
    let started = match h.started {
        Some(n) => (format!("control board: chain of {n} started"), TEXT),
        None => ("control board: waiting for the chain".into(), MUTED),
    };
    let shares = format!(
        "{} jobs sent   {} shares   {} invalid   best {:.2e}",
        h.jobs_sent, h.valid, h.invalid, h.best
    );
    let mut notes = vec![started];
    notes.extend(diag_notes(h));
    notes.push((shares, if h.invalid > 0 { BAD } else { GOOD }));
    notes
}

impl Application for App {
    type Input = Wake;
    type Graphics = blit_desktop::cpu::Backend;
    type Context = Ctx;

    fn new(proxy: EventLoopProxy<Wake>, _: TaskScope<Self>, _: &mut Ctx) -> Self {
        let o = HANDOFF.lock().unwrap().take().expect("emulator handoff");
        let session = start(o, move || {
            let _ = proxy.send_event(Wake);
        });
        let snapshot = session.snapshot.clone();
        *SESSION.lock().unwrap() = Some(session);
        Self {
            snapshot,
            logs: LogPane::default(),
        }
    }

    fn input(&mut self, _: Wake) {}

    fn build(&mut self, ui: Ui<'_>) {
        let snap = self.snapshot.lock().unwrap().clone();
        let mut root = ui.layout(flex::row().gap(GAP)).pad(GAP);
        root.insert(Rectangle::new().background(BACKGROUND));
        let (per_row, side) = grid(snap.boards.len());

        // The boards.
        {
            let mut boards = root.child().layout(flex::column().gap(GAP));
            for (r, row) in snap.boards.chunks(per_row).enumerate() {
                let mut line = boards.child().layout(flex::row().gap(GAP));
                for (i, (view, host)) in row.iter().enumerate() {
                    let b = r * per_row + i;
                    let notes = host_notes(host);
                    line.child().build(|ui: Ui<'_>| {
                        board_card(ui, &format!("Forge Axe #{b}"), view, side, &notes, &[])
                    });
                }
            }
        }

        // The emulation, its buttons, and the logs.
        let pause;
        let realtime;
        let restart;
        {
            let mut side_panel = root
                .child()
                .item(flex::item().width(Sizing::fixed(SIDE_WIDTH)).grow())
                .layout(flex::column().gap(8.0))
                .pad(12.0);
            side_panel.insert(
                Rectangle::new()
                    .background(PANEL)
                    .radius(BorderRadius::all(8.0)),
            );
            side_panel
                .child()
                .build(|ui: Ui<'_>| text(ui, "Forge Axe emulator", 16.0, ACCENT));
            side_panel.child().build(|ui: Ui<'_>| {
                text(
                    ui,
                    "RP2350B on rp2350-rax running nebula-hb-forgeaxe, 4 × BM1370, TPS53647, SLG46826, TMP102 × 2, TMP464, EMC2302 and two fans, 16 × WS2812",
                    12.0,
                    MUTED,
                )
            });
            let pace = format!(
                "{:.1} s virtual, ×{:.2} real time, {:.0} MIPS{}",
                snap.virtual_s,
                snap.speed,
                snap.mips,
                if snap.paused { ", paused" } else { "" }
            );
            side_panel
                .child()
                .build(|ui: Ui<'_>| text(ui, &pace, 12.0, TEXT));
            if let Some(stopped) = &snap.stopped {
                side_panel
                    .child()
                    .build(|ui: Ui<'_>| text(ui, stopped, 13.0, BAD));
            }
            {
                let mut buttons = side_panel
                    .child()
                    .layout(flex::row().gap(10.0).align(Align::Center));
                pause = buttons
                    .child()
                    .build(|ui: Ui<'_>| button(ui, "PAUSE", snap.paused));
                realtime = buttons
                    .child()
                    .build(|ui: Ui<'_>| button(ui, "REAL TIME", snap.realtime));
                restart = buttons
                    .child()
                    .build(|ui: Ui<'_>| button(ui, "RESTART", false));
            }
            side_panel
                .child()
                .build(|ui: Ui<'_>| text(ui, "Logs", 14.0, ACCENT));
            let lines: Vec<&str> = snap.logs.iter().map(String::as_str).collect();
            let logs = &mut self.logs;
            side_panel
                .child()
                .item(flex::item().grow())
                .build(|ui: Ui<'_>| logs.build(ui, &lines));
        }
        if let Some(session) = SESSION.lock().unwrap().as_ref() {
            if pause {
                session.send(Command::Pause(!snap.paused));
            }
            if realtime {
                session.send(Command::RealTime(!snap.realtime));
            }
            if restart {
                session.send(Command::Restart);
            }
        }
    }
}

/// Opens the window with the boards of `o` running, until it closes.
pub fn run(o: Options) {
    let (per_row, side) = grid(o.boards);
    let rows = o.boards.div_ceil(per_row).max(1);
    let cards_width = per_row as f32 * (side + 20.0 + GAP);
    let card_height = side * 0.62 + 200.0;
    *HANDOFF.lock().unwrap() = Some(o);
    blit_desktop::run::<App>(Config {
        title: "Forge Axe emulator".into(),
        width: (cards_width + SIDE_WIDTH + 2.0 * GAP) as u32,
        height: (rows as f32 * (card_height + GAP) + GAP).max(700.0) as u32,
        context: DesktopContext::new(gui::graphics()),
    })
    .expect("window");
    if let Some(session) = SESSION.lock().unwrap().take() {
        session.stop();
    }
}
