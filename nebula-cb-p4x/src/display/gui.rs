//! What the display shows, drawn with BLIT: the miner's dashboard on the 480 x 480 screen.
//!
//! - The header: the miner's name and the uptime.
//! - The total hashrate on a gradient, with the boards, chips and best share beside it.
//! - The network (link, address, gateway, MAC) and the pool (server, session, difficulty, jobs,
//!   shares) side by side.
//! - The hashboards on the USB-C host port, one card a slot: its state, hashrate, temperature.

use alloc::format;
use alloc::string::String;

use blit::Sides;
use blit_gui::color::Color;
use blit_gui::image::{Image, ImageHandle};
use blit_gui::rectangle::Rectangle;
use blit_gui::style::{Border, BorderRadius, GradientStop, LinearGradient};
use blit_widget::layout::flex;
use blit_widget::layout::{Align, Justify, Sizing};

use super::screen::Ui;
use super::ui::*;
use crate::config::{MAX_BOARDS, POOL_HOST, POOL_PORT, POOL_USER};
use crate::status::{BoardState, ChainFault, PoolError, PoolState, Status};

/// The screen's side, pixels.
pub const SIZE: usize = 480;

/// Everything the dashboard shows.
pub struct View<'a> {
    pub status: &'a Status,
    pub logo: &'a ImageHandle,
    /// Since boot, seconds.
    pub uptime: u64,
}

/// The uptime as the header shows it: the dashboard changes when it does.
pub fn uptime_text(seconds: u64) -> String {
    duration(seconds)
}

/// The dashboard.
pub fn dashboard(ui: Ui<'_>, view: &View<'_>) {
    let mut root = ui
        .layout(flex::column().gap(6.0).align(Align::Stretch))
        .pad(Sides::new().top(10.0).bottom(8.0).left(10.0).right(10.0));
    root.insert(Rectangle::new().background(BACKGROUND));
    header(&mut root, view);
    hero(&mut root, view.status);
    {
        let mut middle = root
            .child()
            .layout(flex::row().gap(8.0).align(Align::Stretch));
        network(&mut middle, view.status);
        pool(&mut middle, view.status);
    }
    boards(&mut root, view.status);
    spacer(&mut root);
    footer(&mut root);
}

/// The mark: the miner's logo, at its own size.
fn logo(parent: &mut Flex<'_>, image: &ImageHandle) {
    let side = image.size().width as f32;
    let image = image.clone();
    parent
        .child()
        .item(
            flex::item()
                .width(Sizing::fixed(side))
                .height(Sizing::fixed(side)),
        )
        .build(move |mut ui: Ui<'_>| {
            ui.insert(Image::new(image));
        });
}

fn header(root: &mut Flex<'_>, view: &View<'_>) {
    let mut header = root
        .child()
        .item(flex::item().height(Sizing::fixed(40.0)))
        .layout(flex::row().gap(10.0).align(Align::Center))
        .pad(Sides::new().left(2.0).right(4.0));
    logo(&mut header, view.logo);
    {
        let mut name = header.child().layout(flex::column().gap(1.0));
        name.child()
            .build(|ui: Ui<'_>| bold(ui, "Nebula Miner", 20.0, TEXT));
        name.child()
            .build(|ui: Ui<'_>| text(ui, "control board · M5Stack CoreP4X", 11.0, MUTED));
    }
    spacer(&mut header);
    let mut up = header
        .child()
        .layout(flex::column().gap(1.0).align(Align::End));
    up.child()
        .build(|ui: Ui<'_>| bold_right(ui, "UPTIME", 11.0, DIM));
    let uptime = uptime_text(view.uptime);
    up.child()
        .build(|ui: Ui<'_>| bold_right(ui, &uptime, 14.0, TEXT));
}

/// The total hashrate on a gradient, figures about the boards beside it.
fn hero(root: &mut Flex<'_>, status: &Status) {
    const STOPS: [GradientStop; 3] = [
        GradientStop::new(0.0, DEEP_VIOLET),
        GradientStop::new(0.55, MAGENTA),
        GradientStop::new(1.0, PINK),
    ];
    let soft = Color::rgb(0xF3, 0xE8, 0xFF);
    let mut hero = root
        .child()
        .item(flex::item().height(Sizing::fixed(86.0)))
        .layout(flex::row().align(Align::Center))
        .pad(Sides::new().left(16.0).right(16.0));
    hero.insert(
        Rectangle::new()
            .background(LinearGradient::new(&STOPS).angle(15.0))
            .radius(BorderRadius::all(16.0)),
    );
    {
        let mut left = hero.child().layout(flex::column().gap(0.0));
        left.child()
            .build(|ui: Ui<'_>| bold(ui, "TOTAL HASHRATE", 11.0, soft));
        let (figure, unit) = hashrate(status.total_ghs());
        let mut line = left.child().layout(flex::row().gap(8.0).align(Align::End));
        line.child()
            .build(|ui: Ui<'_>| bold(ui, &figure, 46.0, Color::WHITE));
        let mut unit_box = line
            .child()
            .layout(flex::column())
            .pad(Sides::new().bottom(10.0));
        unit_box
            .child()
            .build(|ui: Ui<'_>| bold(ui, unit, 20.0, soft));
    }
    spacer(&mut hero);
    let present = status.boards.iter().flatten().count();
    let hashing = status
        .boards
        .iter()
        .flatten()
        .filter(|b| b.state == BoardState::Hashing)
        .count();
    let chips: u32 = status
        .boards
        .iter()
        .flatten()
        .filter(|b| b.state == BoardState::Hashing)
        .map(|b| u32::from(b.chips))
        .sum();
    let mut right = hero
        .child()
        .layout(flex::column().gap(3.0).align(Align::End));
    let boards = format!("{hashing} / {present}");
    let chips = format!("{chips}");
    let best = if status.best > 0.0 {
        si(status.best)
    } else {
        String::from("–")
    };
    for (label, value) in [
        ("BOARDS HASHING", boards.as_str()),
        ("CHIPS", chips.as_str()),
        ("BEST SHARE", best.as_str()),
    ] {
        let mut stat = right
            .child()
            .layout(flex::row().gap(8.0).align(Align::Center));
        stat.child()
            .build(|ui: Ui<'_>| bold_right(ui, label, 11.0, soft));
        stat.child()
            .item(flex::item().width(Sizing::fixed(54.0)))
            .build(|ui: Ui<'_>| bold_right(ui, value, 14.0, Color::WHITE));
    }
}

fn network(middle: &mut Flex<'_>, status: &Status) {
    let (badge, color) = if status.link {
        ("LINK UP", GREEN)
    } else {
        ("NO LINK", RED)
    };
    panel(
        middle,
        flex::item().width(Sizing::grow()),
        "NETWORK",
        |head| pill(head, badge, color, PANEL),
        |panel| {
            row(panel, "Interface", "Ethernet");
            match status.address {
                Some(([a, b, c, d], prefix)) => {
                    row_mono(panel, "Address", &format!("{a}.{b}.{c}.{d}/{prefix}"));
                }
                None => row(panel, "Address", "waiting for DHCP"),
            }
            let gateway = match status.gateway {
                Some([a, b, c, d]) => format!("{a}.{b}.{c}.{d}"),
                None => String::from("–"),
            };
            row_mono(panel, "Gateway", &gateway);
            let m = status.mac;
            row_mono(
                panel,
                "MAC",
                &format!(
                    "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    m[0], m[1], m[2], m[3], m[4], m[5]
                ),
            );
        },
    );
}

fn pool_badge(state: PoolState) -> (&'static str, Color) {
    match state {
        PoolState::Waiting => ("WAITING", DIM),
        PoolState::Resolving => ("RESOLVING", AMBER),
        PoolState::Connecting => ("CONNECTING", AMBER),
        PoolState::Subscribing => ("SUBSCRIBING", AMBER),
        PoolState::Authorized => ("AUTHORIZED", GREEN),
        PoolState::Failed(PoolError::Dns) => ("NO ADDRESS", RED),
        PoolState::Failed(PoolError::Connect) => ("REFUSED", RED),
        PoolState::Failed(PoolError::Session) => ("DROPPED", RED),
    }
}

fn pool(middle: &mut Flex<'_>, status: &Status) {
    let (badge, color) = pool_badge(status.pool);
    panel(
        middle,
        flex::item().width(Sizing::grow()),
        "POOL",
        |head| pill(head, badge, color, PANEL),
        |panel| {
            let server = format!("{POOL_HOST}:{POOL_PORT}");
            panel
                .child()
                .item(flex::item().height(Sizing::fixed(16.0)))
                .build(|ui: Ui<'_>| mono(ui, &server, 12.0, CYAN));
            let difficulty = if status.difficulty > 0.0 {
                si(status.difficulty)
            } else {
                String::from("–")
            };
            row(panel, "Difficulty", &difficulty);
            row(panel, "Jobs", &grouped(u64::from(status.jobs)));
            row(panel, "Accepted", &grouped(status.accepted));
            row(panel, "Rejected", &grouped(status.rejected));
        },
    );
}

fn board_badge(state: BoardState) -> (String, Color) {
    let (label, color) = match state {
        BoardState::Attached => ("FOUND", CYAN),
        BoardState::Starting => ("STARTING", AMBER),
        BoardState::Diagnosing => ("DIAGNOSIS", CYAN),
        BoardState::Hashing => ("HASHING", GREEN),
        BoardState::Failed(ChainFault::Power) => ("NO POWER", RED),
        BoardState::Failed(ChainFault::NoChip) => ("NO CHIP", RED),
        BoardState::Failed(ChainFault::MissingChips(found)) => {
            return (format!("{found} CHIPS"), RED);
        }
        BoardState::Failed(ChainFault::Serial) => ("SERIAL", RED),
        BoardState::Stopped => ("STOPPED", DIM),
        BoardState::Silent => ("SILENT", RED),
    };
    (String::from(label), color)
}

fn boards(root: &mut Flex<'_>, status: &Status) {
    let present = status.boards.iter().flatten().count();
    let badge = format!("USB-C · {present} / {MAX_BOARDS}");
    panel(
        root,
        flex::item(),
        "HASHBOARDS",
        |head| {
            head.child()
                .build(|ui: Ui<'_>| bold_right(ui, &badge, 11.0, MUTED))
        },
        |panel| {
            for board in &status.boards {
                let mut card = panel
                    .child()
                    .item(flex::item().height(Sizing::fixed(32.0)))
                    .layout(flex::row().gap(10.0).align(Align::Center))
                    .pad(Sides::new().left(10.0).right(10.0));
                let Some(board) = board else {
                    card.insert(
                        Rectangle::new()
                            .border(Border::solid(1.0, EDGE))
                            .radius(BorderRadius::all(10.0)),
                    );
                    dot(&mut card, 8.0, EDGE, PANEL);
                    card.child()
                        .build(|ui: Ui<'_>| text(ui, "Free slot: plug in a hashboard", 12.0, DIM));
                    continue;
                };
                card.insert(
                    Rectangle::new()
                        .background(CARD)
                        .radius(BorderRadius::all(10.0)),
                );
                let (badge, color) = board_badge(board.state);
                dot(&mut card, 8.0, color, CARD);
                {
                    let mut name = card.child().layout(flex::column().gap(1.0));
                    let title = if board.name.is_empty() {
                        "hashboard"
                    } else {
                        board.name.as_str()
                    };
                    name.child().build(|ui: Ui<'_>| bold(ui, title, 13.0, TEXT));
                    let detail = if board.chips > 0 {
                        format!(
                            "{} × {} · firmware {}",
                            board.chips,
                            board.asic.as_str(),
                            board.firmware.as_str()
                        )
                    } else {
                        String::from("reading its description")
                    };
                    name.child()
                        .build(|ui: Ui<'_>| text(ui, &detail, 11.0, MUTED));
                }
                spacer(&mut card);
                pill(&mut card, &badge, color, CARD);
                let mut figures = card
                    .child()
                    .item(flex::item().width(Sizing::fixed(92.0)))
                    .layout(flex::column().gap(1.0).align(Align::End));
                let rate = if board.state == BoardState::Hashing {
                    let (figure, unit) = hashrate(board.ghs);
                    format!("{figure} {unit}")
                } else {
                    String::from("–")
                };
                figures
                    .child()
                    .build(|ui: Ui<'_>| bold_right(ui, &rate, 13.0, TEXT));
                let mut sensors = String::new();
                if let Some(t) = board.temp_c {
                    sensors = format!("{t:.1} °C");
                }
                if let Some(v) = board.vin {
                    if !sensors.is_empty() {
                        sensors.push_str(" · ");
                    }
                    sensors.push_str(&format!("{v:.1} V"));
                }
                figures
                    .child()
                    .build(|ui: Ui<'_>| text_right(ui, &sensors, 11.0, MUTED));
            }
        },
    );
}

fn footer(root: &mut Flex<'_>) {
    let mut footer = root
        .child()
        .item(flex::item().height(Sizing::fixed(14.0)))
        .layout(
            flex::row()
                .align(Align::Center)
                .justify(Justify::SpaceBetween),
        )
        .pad(Sides::new().left(4.0).right(4.0));
    let version = concat!("nebula-cb-p4x ", env!("CARGO_PKG_VERSION"));
    footer
        .child()
        .build(|ui: Ui<'_>| text(ui, version, 11.0, DIM));
    // the worker: what follows the payout address
    let worker = POOL_USER.rsplit('.').next().unwrap_or(POOL_USER);
    let worker: String = worker.chars().take(32).collect();
    let worker = format!("worker {worker}");
    footer
        .child()
        .build(|ui: Ui<'_>| text_right(ui, &worker, 11.0, DIM));
}
