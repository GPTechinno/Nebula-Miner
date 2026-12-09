//! The CoreP4X's dashboard drawn on the PC by the firmware's own code (its status, screen, text
//! system and GUI), with sample values, saved as PNG files in the firmware's `docs/`.
//!
//! It also shows a few frames in turn in two buffers turned half a turn, as the board does, and
//! checks that the last one, copied only where it changed, matches the same frame drawn whole.

extern crate alloc;

/// The firmware's configuration, with a sample pool.
mod config {
    pub const MAX_BOARDS: usize = 3;
    pub const POOL_HOST: &str = "public-pool.io";
    pub const POOL_PORT: u16 = 21496;
    pub const POOL_USER: &str = "bc1qnebulaexampleaddressxxxxxxxxxxxxxxxxxx.nebula";
}

#[allow(dead_code)]
#[path = "../../src/status.rs"]
mod status;

#[allow(dead_code)]
#[path = "../../src/display"]
mod display {
    pub mod gui;
    pub mod screen;
    pub mod text;
    pub mod ui;
}

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use display::gui::{self, SIZE, View};
use display::screen::{HalfTurn, Output, Rect, Rgb565, Screen, Ui};
use heapless::String;
use status::{Board, BoardState, ChainFault, PoolError, PoolState, Status};

const DOCS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs");

/// The canvas alone: the picture is the canvas.
struct Canvas;

impl Output for Canvas {
    async fn show(&mut self, _: &[Rgb565], _: usize, _: &[Rect]) {}
}

/// Two frame buffers shown in turn, as the board's DSI host does.
struct Buffers {
    buffers: [Vec<Rgb565>; 2],
    back: usize,
    turn: HalfTurn,
}

impl Buffers {
    fn new() -> Self {
        Self {
            buffers: [vec![Rgb565(0); SIZE * SIZE], vec![Rgb565(0); SIZE * SIZE]],
            back: 1,
            turn: HalfTurn::new(2),
        }
    }

    /// The buffer shown last.
    fn front(&self) -> &[Rgb565] {
        &self.buffers[1 - self.back]
    }
}

impl Output for Buffers {
    async fn show(&mut self, canvas: &[Rgb565], width: usize, damage: &[Rect]) {
        self.turn
            .copy(canvas, &mut self.buffers[self.back], width, damage);
        self.back = 1 - self.back;
    }
}

fn canvas() -> &'static mut [Rgb565] {
    Box::leak(vec![Rgb565(0); SIZE * SIZE].into_boxed_slice())
}

/// Runs a future that never waits.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

fn draw<O: Output>(screen: &mut Screen<O>, status: &Status, uptime: u64) {
    let logo = screen.logo();
    let view = View {
        status,
        logo: &logo,
        uptime,
    };
    block_on(screen.draw(|ui: Ui<'_>| gui::dashboard(ui, &view)));
}

fn save_png(name: &str, pixels: &[Rgb565]) {
    let path = format!("{DOCS}/{name}.png");
    let file = std::fs::File::create(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut encoder = png::Encoder::new(file, SIZE as u32, SIZE as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("PNG header");
    let rgb: Vec<u8> = pixels.iter().flat_map(|p| p.rgb()).collect();
    writer.write_image_data(&rgb).expect("PNG data");
    println!("{path}");
}

fn text<const N: usize>(s: &str) -> String<N> {
    let mut out = String::new();
    let _ = out.push_str(s);
    out
}

/// A board of twelve BM1362.
fn emberone(state: BoardState, ghs: f32, temp_c: Option<f32>) -> Board {
    Board {
        state,
        name: text("emberOne/00"),
        asic: text("BM1362"),
        chips: 12,
        firmware: text("0.2.0"),
        ghs,
        temp_c,
        vin: Some(12.1),
    }
}

/// Mining: two boards hashing, one that has no power.
fn mining() -> Status {
    Status {
        link: true,
        address: Some(([192, 168, 1, 64], 24)),
        gateway: Some([192, 168, 1, 1]),
        mac: [0x30, 0xed, 0xa0, 0x1c, 0x5e, 0x47],
        pool: PoolState::Authorized,
        difficulty: 100_000.0,
        jobs: 1_284,
        accepted: 2_093,
        rejected: 3,
        best: 4.82e9,
        boards: [
            Some(emberone(BoardState::Hashing, 1_046.3, Some(58.4))),
            Some(emberone(BoardState::Hashing, 998.7, Some(61.2))),
            Some(emberone(
                BoardState::Failed(ChainFault::Power),
                0.0,
                Some(24.9),
            )),
        ],
    }
}

/// Just started: no link yet, the pool waiting, one board found.
fn starting() -> Status {
    let mut found = emberone(BoardState::Attached, 0.0, None);
    found.chips = 0;
    found.name = String::new();
    found.vin = None;
    Status {
        link: false,
        address: None,
        gateway: None,
        mac: [0x30, 0xed, 0xa0, 0x1c, 0x5e, 0x47],
        pool: PoolState::Waiting,
        difficulty: 0.0,
        jobs: 0,
        accepted: 0,
        rejected: 0,
        best: 0.0,
        boards: [Some(found), None, None],
    }
}

/// The pool unreachable, a board starting.
fn reconnecting() -> Status {
    let mut s = mining();
    s.pool = PoolState::Failed(PoolError::Connect);
    s.boards = [
        Some(emberone(BoardState::Starting, 0.0, Some(31.0))),
        None,
        None,
    ];
    s.best = 0.0;
    s
}

fn main() {
    std::fs::create_dir_all(DOCS).expect(DOCS);
    for (name, status, uptime) in [
        ("dashboard", mining(), 2 * 3600 + 17 * 60),
        ("dashboard-starting", starting(), 4),
    ] {
        let mut screen = Screen::new(Canvas, canvas(), SIZE, SIZE, 64 * 1024);
        draw(&mut screen, &status, uptime);
        save_png(name, screen.canvas());
    }

    // frames shown in turn in two buffers, each copied where it changed, on a stack the size of
    // the firmware's display thread's
    std::thread::Builder::new()
        .stack_size(STACK_SIZE)
        .spawn(frames_in_turn)
        .expect("a thread")
        .join()
        .expect("the frames in turn");
}

/// The firmware's display thread's stack, bytes.
const STACK_SIZE: usize = 32 * 1024;

fn frames_in_turn() {
    let frames = [
        (starting(), 4),
        (reconnecting(), 9),
        (mining(), 75),
        (mining(), 76),
    ];
    let mut screen = Screen::new(Buffers::new(), canvas(), SIZE, SIZE, 64 * 1024);
    for (status, uptime) in &frames {
        draw(&mut screen, status, *uptime);
    }
    let mut whole = Screen::new(Canvas, canvas(), SIZE, SIZE, 64 * 1024);
    let (status, uptime) = &frames[frames.len() - 1];
    draw(&mut whole, status, *uptime);
    let differ = screen
        .output()
        .front()
        .iter()
        .zip(whole.canvas().iter().rev())
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(
        differ, 0,
        "{differ} pixels differ from the frame drawn whole"
    );
    println!("two buffers turned half a turn: the last frame matches the frame drawn whole");
}
