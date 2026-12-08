//! The dashboard's colours, widgets and number formats.

use alloc::format;
use alloc::string::String;

use blit::Sides;
use blit::state::Open;
use blit_gui::color::Color;
use blit_gui::rectangle::Rectangle;
use blit_gui::style::{Border, BorderRadius};
use blit_gui::text::{HorizontalAlign, Text, TextOptions, TextStyle};
use blit_widget::layout::flex;
use blit_widget::layout::{Align, Justify, Sizing};

use super::screen::{Context, MONO, Ui};

pub const BACKGROUND: Color = Color::rgb(0x08, 0x0A, 0x14);
pub const PANEL: Color = Color::rgb(0x11, 0x15, 0x25);
pub const CARD: Color = Color::rgb(0x18, 0x1D, 0x31);
pub const EDGE: Color = Color::rgb(0x24, 0x2A, 0x44);
pub const TEXT: Color = Color::rgb(0xEA, 0xEC, 0xF8);
pub const MUTED: Color = Color::rgb(0x8E, 0x94, 0xB2);
pub const DIM: Color = Color::rgb(0x58, 0x5E, 0x80);
pub const DEEP_VIOLET: Color = Color::rgb(0x5B, 0x21, 0xB6);
pub const MAGENTA: Color = Color::rgb(0xC0, 0x26, 0xD3);
pub const PINK: Color = Color::rgb(0xEC, 0x48, 0x99);
pub const CYAN: Color = Color::rgb(0x22, 0xD3, 0xEE);
pub const GREEN: Color = Color::rgb(0x34, 0xD3, 0x99);
pub const AMBER: Color = Color::rgb(0xFB, 0xBF, 0x24);
pub const RED: Color = Color::rgb(0xF8, 0x71, 0x71);

/// A node laid out as a flex column or row, open for children.
pub type Flex<'a> = blit::Ui<'a, Context, Open<flex::Layout<f32>>>;

/// `a` to `b` by `t` (0 to 1).
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = (t.clamp(0.0, 1.0) * 256.0) as u16;
    let channel = |a: u8, b: u8| ((u16::from(a) * (256 - t) + u16::from(b) * t) >> 8) as u8;
    Color::rgb(
        channel(a.red, b.red),
        channel(a.green, b.green),
        channel(a.blue, b.blue),
    )
}

/// `n` with its thousands apart: `1 296 810`.
pub fn grouped(n: u64) -> String {
    let digits = format!("{n}");
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(d);
    }
    out
}

/// A value with three significant figures and a decimal prefix: `512`, `1.24 k`, `98.3 M`.
pub fn si(value: f64) -> String {
    const PREFIXES: [&str; 7] = ["", " k", " M", " G", " T", " P", " E"];
    if !(value.is_finite() && value > 0.0) {
        return String::from("0");
    }
    if value < 1.0 {
        return format!("{value:.3}");
    }
    let mut v = value;
    let mut i = 0;
    while v >= 999.5 && i + 1 < PREFIXES.len() {
        v /= 1000.0;
        i += 1;
    }
    let prefix = PREFIXES[i];
    if i == 0 {
        format!("{v:.0}")
    } else if v >= 99.95 {
        format!("{v:.0}{prefix}")
    } else if v >= 9.995 {
        format!("{v:.1}{prefix}")
    } else {
        format!("{v:.2}{prefix}")
    }
}

/// A hashrate given in GH/s, as its figure and unit: `("512.3", "GH/s")`, `("1.54", "TH/s")`.
pub fn hashrate(ghs: f32) -> (String, &'static str) {
    if ghs >= 1000.0 {
        (format!("{:.2}", ghs / 1000.0), "TH/s")
    } else if ghs >= 100.0 {
        (format!("{ghs:.1}"), "GH/s")
    } else {
        (format!("{ghs:.2}"), "GH/s")
    }
}

/// A duration as `3 d 04 h`, `4 h 05 min`, `5 min 07 s` or `7 s`.
pub fn duration(seconds: u64) -> String {
    let (d, h, m, s) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
        seconds % 60,
    );
    if d > 0 {
        format!("{d} d {h:02} h")
    } else if h > 0 {
        format!("{h} h {m:02} min")
    } else if m > 0 {
        format!("{m} min {s:02} s")
    } else {
        format!("{s} s")
    }
}

pub fn text(mut ui: Ui<'_>, s: &str, size: f32, color: Color) {
    ui.insert(Text::new(s).style(TextStyle::new().size(size).color(color)));
}

pub fn bold(mut ui: Ui<'_>, s: &str, size: f32, color: Color) {
    ui.insert(Text::new(s).style(TextStyle::new().size(size).weight(700).color(color)));
}

pub fn mono(mut ui: Ui<'_>, s: &str, size: f32, color: Color) {
    ui.insert(Text::new(s).style(TextStyle::new().font(MONO).size(size).color(color)));
}

fn right(mut ui: Ui<'_>, s: &str, style: TextStyle) {
    ui.insert(
        Text::new(s)
            .style(style)
            .options(TextOptions::new().horizontal_align(HorizontalAlign::Right)),
    );
}

pub fn text_right(ui: Ui<'_>, s: &str, size: f32, color: Color) {
    right(ui, s, TextStyle::new().size(size).color(color));
}

pub fn bold_right(ui: Ui<'_>, s: &str, size: f32, color: Color) {
    right(ui, s, TextStyle::new().size(size).weight(700).color(color));
}

pub fn mono_right(ui: Ui<'_>, s: &str, size: f32, color: Color) {
    right(ui, s, TextStyle::new().font(MONO).size(size).color(color));
}

/// An empty child taking the room left.
pub fn spacer(parent: &mut Flex<'_>) {
    parent
        .child()
        .item(flex::item().grow())
        .build(|_: Ui<'_>| {});
}

/// A rectangle of a fixed size.
pub fn block(parent: &mut Flex<'_>, width: f32, height: f32, rectangle: Rectangle<'_>) {
    parent
        .child()
        .item(
            flex::item()
                .width(Sizing::fixed(width))
                .height(Sizing::fixed(height)),
        )
        .build(|mut ui: Ui<'_>| {
            ui.insert(rectangle);
        });
}

/// A round light of `color`, `size` across, in a faint halo of its colour.
pub fn dot(parent: &mut Flex<'_>, size: f32, color: Color, under: Color) {
    let halo = size + 6.0;
    let mut ring = parent
        .child()
        .item(
            flex::item()
                .width(Sizing::fixed(halo))
                .height(Sizing::fixed(halo)),
        )
        .layout(flex::row().align(Align::Center).justify(Justify::Center));
    ring.insert(
        Rectangle::new()
            .background(mix(under, color, 0.25))
            .radius(BorderRadius::all(halo / 2.0)),
    );
    block(
        &mut ring,
        size,
        size,
        Rectangle::new()
            .background(color)
            .radius(BorderRadius::all(size / 2.0)),
    );
}

/// A label in capitals on a tint of its colour.
pub fn pill(parent: &mut Flex<'_>, label: &str, color: Color, under: Color) {
    let mut pill = parent
        .child()
        .item(flex::item().height(Sizing::fixed(18.0)))
        .layout(flex::row().align(Align::Center))
        .pad(Sides::new().left(8.0).right(8.0));
    pill.insert(
        Rectangle::new()
            .background(mix(under, color, 0.18))
            .border(Border::solid(1.0, mix(under, color, 0.45)))
            .radius(BorderRadius::all(9.0)),
    );
    pill.child()
        .build(|ui: Ui<'_>| bold(ui, label, 11.0, color));
}

/// A panel: a rounded frame around a column, its title on top with `badge` on the right.
pub fn panel(
    parent: &mut Flex<'_>,
    item: flex::Item<f32>,
    title: &str,
    badge: impl FnOnce(&mut Flex<'_>),
    build: impl FnOnce(&mut Flex<'_>),
) {
    let mut panel = parent
        .child()
        .item(item)
        .layout(flex::column().gap(5.0).align(Align::Stretch))
        .pad(Sides::new().top(8.0).bottom(10.0).left(12.0).right(12.0));
    panel.insert(
        Rectangle::new()
            .background(PANEL)
            .border(Border::solid(1.0, EDGE))
            .radius(BorderRadius::all(12.0)),
    );
    {
        let mut head = panel
            .child()
            .item(flex::item().height(Sizing::fixed(20.0)))
            .layout(flex::row().align(Align::Center));
        head.child()
            .build(|ui: Ui<'_>| bold(ui, title, 11.0, MUTED));
        spacer(&mut head);
        badge(&mut head);
    }
    build(&mut panel);
}

/// A label on the left, a value on the right.
pub fn row(parent: &mut Flex<'_>, label: &str, value: &str) {
    row_with(parent, label, |ui| text_right(ui, value, 13.0, TEXT));
}

/// A label on the left, a value in the mono font on the right.
pub fn row_mono(parent: &mut Flex<'_>, label: &str, value: &str) {
    row_with(parent, label, |ui| mono_right(ui, value, 13.0, TEXT));
}

fn row_with(parent: &mut Flex<'_>, label: &str, value: impl FnOnce(Ui<'_>)) {
    let mut row = parent
        .child()
        .item(flex::item().height(Sizing::fixed(16.0)))
        .layout(flex::row().align(Align::Center));
    row.child().build(|ui: Ui<'_>| text(ui, label, 12.0, MUTED));
    spacer(&mut row);
    row.child().build(value);
}
