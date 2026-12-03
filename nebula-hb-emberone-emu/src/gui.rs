//! What the emulators' windows (BLIT) share: the fonts and colours, buttons,
//! the emberOne/00's card (the board rendered from its KiCad project, its LED
//! shining where it is, what it measures and does), and a pane of logs
//! scrolled both ways.

use std::cell::Cell;

use blit::{
    Animation, AnimationOptions, Axis, Constraints, NodeTarget, Place, PlaceCx, Point, Rect, Sides,
    Size,
};
use blit_desktop::{DesktopContext, cpu};
use blit_gui::clip::BoundsClip;
use blit_gui::color::Color;
use blit_gui::image::{Image, ImageData, ImageFormat, ImageHandle, ImagePixels, ImageSampling};
use blit_gui::rectangle::Rectangle;
use blit_gui::shadow::Shadow;
use blit_gui::style::{Border, BorderRadius};
use blit_gui::text::system::{FontStack, TextConfig, TextSystem};
use blit_gui::text::{FontId, Text, TextStyle};
use blit_gui_widgets::interact;
use blit_gui_widgets::layout::{Align, Sizing, flex};
use blit_gui_widgets::scroll::ScrollState;
use blit_gui_widgets::scroll::area::ScrollArea;
use blit_gui_widgets::scroll::uniform_list::UniformList;
use blit_text::{Family, FontData};

use crate::view::{BoardView, LedState, si};

pub type Ctx = DesktopContext<cpu::Backend>;
pub type Ui<'a> = blit::Ui<'a, Ctx>;

static FONT: &[u8] = include_bytes!(env!("NEBULA_EMU_FONT"));
static FONT_MONO: &[u8] = include_bytes!(env!("NEBULA_EMU_FONT_MONO"));
pub const MONO: FontId = FontId(1);

pub const BACKGROUND: Color = Color::rgb(0x12, 0x14, 0x18);
pub const PANEL: Color = Color::rgb(0x1c, 0x1f, 0x26);
pub const TEXT: Color = Color::rgb(0xe6, 0xe8, 0xee);
pub const MUTED: Color = Color::rgb(0x9a, 0xa3, 0xb3);
pub const ACCENT: Color = Color::rgb(0xf2, 0xc8, 0x1e);
pub const GOOD: Color = Color::rgb(0x5d, 0xd3, 0x7a);
pub const BAD: Color = Color::rgb(0xff, 0x6b, 0x6b);
pub const WARN: Color = Color::rgb(0xff, 0xc1, 0x4d);
const HOVER: Color = Color::rgba(0xff, 0xff, 0xff, 0x28);
const PRESSED: Color = Color::rgba(0xf2, 0xc8, 0x1e, 0x60);
const LOG_LINE: f32 = 16.0;
/// The scrollbars' thickness.
const BAR: f32 = 6.0;

/// The board's top, rendered from its KiCad project (`assets/render-board.sh`),
/// 6.125 pixels a millimetre, and its SK6812 (U9) in it.
static BOARD_PNG: &[u8] = include_bytes!("../assets/emberone00-v5.png");
const BOARD_PX: f32 = 784.0;
const BOARD_LED: (f32, f32) = (720.0, 33.0);

/// The text system and the renderer of a window.
pub fn graphics() -> cpu::Backend {
    let text = TextSystem::new(
        TextConfig {
            fonts: vec![
                FontStack {
                    id: FontId::default(),
                    families: vec![Family::embedded([FontData::Shared(FONT.to_vec().into())])],
                },
                FontStack {
                    id: MONO,
                    families: vec![Family::embedded([FontData::Shared(
                        FONT_MONO.to_vec().into(),
                    )])],
                },
            ],
            text_cache_capacity: 1024 * 1024,
            layout_cache_capacity: 2 * 1024 * 1024,
        },
        blit_text_parley::Backend::new(),
    )
    .expect("text system");
    cpu::Backend::new(text, cpu::Config::default())
}

/// The board's picture, if it decodes.
pub fn board_picture(ctx: &mut Ctx) -> Option<ImageHandle> {
    let decoded = (|| -> Result<(u32, u32, Vec<u8>), png::DecodingError> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(BOARD_PNG));
        decoder.set_transformations(png::Transformations::ALPHA);
        let mut reader = decoder.read_info()?;
        let mut rgba = vec![0; reader.output_buffer_size().unwrap_or(0)];
        let info = reader.next_frame(&mut rgba)?;
        rgba.truncate(info.buffer_size());
        Ok((info.width, info.height, rgba))
    })();
    match decoded {
        Ok((width, height, rgba)) => ctx
            .create_image(ImageData::new(
                ImagePixels::Owned(rgba.into_boxed_slice()),
                ImageFormat::Rgba8,
                width,
                height,
            ))
            .ok(),
        Err(e) => {
            eprintln!("the board's picture is not shown: {e}");
            None
        }
    }
}

/// Places a node at `x`, `y` in its parent, out of the parent's flow, with a
/// fixed size.
pub struct At {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl<C: blit::Context<Scalar = f32>> Place<C> for At {
    fn place(&self, cx: &mut PlaceCx<'_, C>, target: Rect<f32>) -> Point<f32> {
        cx.resolve(Constraints::tight(Size::new(self.width, self.height)));
        Point::new(target.x + self.x, target.y + self.y)
    }
}

/// Places a node its parent's origin moved left by this much, at its own
/// size: a log line scrolled sideways.
struct Shift(f32);

impl<C: blit::Context<Scalar = f32>> Place<C> for Shift {
    fn place(&self, cx: &mut PlaceCx<'_, C>, target: Rect<f32>) -> Point<f32> {
        cx.resolve(Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY)));
        Point::new(target.x - self.0, target.y)
    }
}

/// The sideways part of a scroll: across, or down for a wheel that only turns
/// (with Shift, or over the sideways bar).
fn sideways_delta(delta: Point<f32>) -> f32 {
    if delta.x != 0.0 { delta.x } else { delta.y }
}

pub fn text(ui: Ui<'_>, text: &str, size: f32, color: Color) {
    let mut ui = ui;
    ui.insert(Text::new(text).style(TextStyle::new().size(size).color(color)));
}

/// A button: its label in a frame, lit while `on`; whether it was clicked.
pub fn button(ui: Ui<'_>, label: &str, on: bool) -> bool {
    let mut b = ui
        .layout(flex::column())
        .pad(Sides::new().top(5.0).right(12.0).bottom(5.0).left(12.0));
    let press = b.interact(interact::press());
    b.insert(
        Rectangle::new()
            .background(if press.active {
                PRESSED
            } else if press.hovered {
                HOVER
            } else if on {
                Color::rgba(0xf2, 0xc8, 0x1e, 0x38)
            } else {
                BACKGROUND
            })
            .border(Border::solid(1.5, ACCENT))
            .radius(BorderRadius::uniform(6.0)),
    );
    b.child()
        .insert(Text::new(label).style(TextStyle::new().size(13.0).color(TEXT)));
    press.clicked
}

/// A lit LED of `size` centred on `centre` in its parent: a wide soft halo of
/// its colour, a tighter bright one, and the lens itself almost white.
pub fn glow<L: blit::Layout<Ctx>>(
    parent: &mut blit::Ui<'_, Ctx, blit::state::Open<L>>,
    centre: (f32, f32),
    (width, height): (f32, f32),
    [r, g, b]: [u8; 3],
) {
    let at = || At {
        x: centre.0 - width / 2.0,
        y: centre.1 - height / 2.0,
        width,
        height,
    };
    let radius = width.min(height);
    parent.child().place(NodeTarget::Parent, at()).insert(
        Shadow::new(Color::rgba(r, g, b, 0xb0))
            .blur(3.0 * radius)
            .spread(radius)
            .radius(BorderRadius::uniform(radius)),
    );
    parent.child().place(NodeTarget::Parent, at()).insert(
        Shadow::new(Color::rgba(r, g, b, 0xe0))
            .blur(radius)
            .spread(radius / 4.0)
            .radius(BorderRadius::uniform(radius / 2.0)),
    );
    let hot = |c: u8| c + ((255 - c) as f32 * 0.75) as u8;
    parent.child().place(NodeTarget::Parent, at()).insert(
        Rectangle::new()
            .background(Color::rgb(hot(r), hot(g), hot(b)))
            .radius(BorderRadius::uniform(radius / 2.0)),
    );
}

/// The LED's colour as seen: the firmware's dim values brought to full
/// brightness, its hue kept.
pub fn shown(rgb: [u8; 3]) -> Option<[u8; 3]> {
    let max = *rgb.iter().max()?;
    (max > 0).then(|| rgb.map(|c| (u32::from(c) * 255 / u32::from(max)) as u8))
}

fn state_color(state: LedState) -> Color {
    match state {
        LedState::Hashing => GOOD,
        LedState::Starting => WARN,
        LedState::Error => BAD,
        LedState::Idle => Color::rgb(0x6c, 0x9c, 0xff),
        LedState::Off | LedState::Other => MUTED,
    }
}

/// An emberOne/00's card, `side` pixels wide: its title, its picture with
/// its LED lit, what it measures and does, `notes` under them and `buttons`;
/// the button clicked.
pub fn board_card(
    ui: Ui<'_>,
    picture: Option<&ImageHandle>,
    title: &str,
    view: &BoardView,
    side: f32,
    notes: &[(String, Color)],
    buttons: &[(&str, bool)],
) -> Option<usize> {
    let mut outer = ui.layout(flex::column());
    let mut card = outer
        .child()
        .item(flex::item().width(Sizing::fixed(side + 20.0)))
        .layout(flex::column().gap(5.0))
        .pad(10.0);
    card.insert(
        Rectangle::new()
            .background(PANEL)
            .border(Border::solid(1.0, Color::rgb(0x2a, 0x2e, 0x36)))
            .radius(BorderRadius::uniform(8.0)),
    );
    {
        let state = view.led_state();
        let mut head = card
            .child()
            .layout(flex::row().gap(8.0).align(Align::Center));
        head.child()
            .build(|ui: Ui<'_>| text(ui, title, 14.0, ACCENT));
        let label = match &view.stopped {
            Some(_) => "stopped",
            None => state.label(),
        };
        let color = if view.stopped.is_some() {
            BAD
        } else {
            state_color(state)
        };
        head.child()
            .build(|ui: Ui<'_>| text(ui, label, 12.0, color));
    }
    {
        let mut board = card.child().item(
            flex::item()
                .width(Sizing::fixed(side))
                .height(Sizing::fixed(side)),
        );
        let scale = side / BOARD_PX;
        match picture {
            Some(picture) => board.insert(Image::new(picture).sampling(ImageSampling::Bilinear)),
            None => board.insert(
                Rectangle::new()
                    .background(Color::rgb(0x1f, 0x3a, 0x2a))
                    .radius(BorderRadius::uniform(4.0)),
            ),
        }
        let mut board = board.layout(flex::column());
        if let Some(rgb) = view.led.and_then(shown) {
            let centre = (BOARD_LED.0 * scale, BOARD_LED.1 * scale);
            let size = (24.0 * scale).max(5.0);
            glow(&mut board, centre, (size, size / 2.5), rgb);
        }
    }
    // short lines: a card is narrow
    let plural = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let lines = [
        (
            format!(
                "VDD {:.2} V  {:.1} A  {:.0} W",
                view.vdd,
                view.idd,
                view.vdd * view.idd
            ),
            TEXT,
        ),
        (
            format!(
                "{:.1} °C board  {:.1} °C chips",
                view.board_temp, view.chip_temp
            ),
            TEXT,
        ),
        (
            if view.hashing {
                format!("{:.0} MHz  {}", view.freq_mhz, si(view.nominal, "H/s"))
            } else if view.vdd > 0.0 {
                format!("{} × BM1362 powered, no job", view.chips())
            } else {
                format!("{} × BM1362 off", view.chips())
            },
            if view.hashing { TEXT } else { MUTED },
        ),
        (
            format!(
                "{}  {}",
                plural(view.jobs, "job"),
                plural(view.nonces, "nonce")
            ),
            MUTED,
        ),
        (format!("{} emulated", si(view.emulated, "H/s")), MUTED),
    ];
    let size = if side < 300.0 { 11.0 } else { 12.0 };
    for (line, color) in lines.iter().chain(notes) {
        card.child()
            .build(|ui: Ui<'_>| text(ui, line, size, *color));
    }
    if let Some(why) = &view.stopped {
        card.child().build(|ui: Ui<'_>| text(ui, why, size, BAD));
    }
    let mut clicked = None;
    if !buttons.is_empty() {
        let mut row = card.child().layout(flex::row().gap(8.0));
        for (i, (label, on)) in buttons.iter().enumerate() {
            if row.child().build(|ui: Ui<'_>| button(ui, label, *on)) {
                clicked = Some(i);
            }
        }
    }
    clicked
}

/// A pane of log lines, following new ones while it shows the end, scrolled
/// sideways all together.
#[derive(Default)]
pub struct LogPane {
    scroll: ScrollState,
    sideways: ScrollState,
    seen: u64,
}

impl LogPane {
    /// Builds the pane with `lines`; `count` grows with every line logged.
    pub fn build<'a, I>(&mut self, ui: Ui<'_>, lines: I, count: u64)
    where
        I: ExactSizeIterator<Item = &'a str> + Clone,
    {
        let mut logs = ui.layout(flex::column().gap(4.0));
        let scroll = &mut self.scroll;
        if count != self.seen && scroll.offset >= scroll.maximum_offset() - LOG_LINE / 2.0 {
            scroll.scroll_to(f32::MAX, Animation::default(), AnimationOptions::new());
        }
        self.seen = count;
        let longest = lines
            .clone()
            .max_by_key(|line| line.chars().count())
            .unwrap_or("");
        // Sideways, every line moves by the same offset: the bar under the
        // list (its thumb, its track, the wheel over it) moves it, and so does
        // a sideways scroll, or the wheel with Shift, over a line.
        let sideways = &mut self.sideways;
        let shift = sideways.offset.clamp(0.0, sideways.maximum_offset());
        let overflow = sideways.content_extent > sideways.viewport_extent + 0.5;
        let swiped = Cell::new(0.0f32);
        logs.child().item(flex::item().grow()).build(
            UniformList::new(scroll, lines)
                .item_extent(LOG_LINE)
                .scroll_speed(2.0)
                .scrollbar_thickness(BAR)
                .minimum_thumb_extent(24.0)
                .clip(BoundsClip)
                .build_scrollbar(
                    |ui: Ui<'_>, line: &str| {
                        let mut ui = ui.layout(flex::row());
                        let shifted = matches!(ui.input(), blit::Input::Scroll { modifiers, .. } if modifiers.shift());
                        let swipe = if shifted {
                            ui.interact(interact::scroll())
                        } else {
                            ui.interact(interact::scroll().axis(Axis::Horizontal))
                        };
                        swiped.set(swiped.get() + sideways_delta(swipe.delta));
                        let color = if line.contains("ERROR") || line.contains("rejected") {
                            BAD
                        } else if line.contains("WARN") {
                            WARN
                        } else if line.contains(" emu: ") || line.contains(" net: ") {
                            MUTED
                        } else {
                            TEXT
                        };
                        ui.child().place(NodeTarget::Parent, Shift(shift)).insert(
                            Text::new(line)
                                .style(TextStyle::new().font(MONO).size(12.0).color(color)),
                        );
                    },
                    |mut ui: Ui<'_>| {
                        ui.insert(
                            Rectangle::new()
                                .background(Color::rgb(0x1a, 0x1c, 0x22))
                                .radius(BorderRadius::uniform(3.0)),
                        );
                    },
                    |mut ui: Ui<'_>, active: bool| {
                        ui.insert(
                            Rectangle::new()
                                .background(if active { ACCENT } else { MUTED })
                                .radius(BorderRadius::uniform(3.0)),
                        );
                    },
                ),
        );
        // The bar's content is the longest line, invisible: its width is what
        // there is to scroll.
        let sideways = &mut self.sideways;
        let mut bar = logs
            .child()
            .item(flex::item().height(Sizing::fixed(BAR + 2.0)))
            .layout(flex::column());
        let wheel = bar.interact(interact::scroll());
        swiped.set(swiped.get() + sideways_delta(wheel.delta));
        bar.child().build(
            ScrollArea::new(sideways)
                .axis(Axis::Horizontal)
                .scroll_speed(2.0)
                .scrollbar_thickness(BAR)
                .minimum_thumb_extent(24.0)
                .build_scrollbar(
                    |mut ui: Ui<'_>| {
                        ui.insert(
                            Text::new(longest).style(
                                TextStyle::new()
                                    .font(MONO)
                                    .size(12.0)
                                    .color(Color::rgba(0, 0, 0, 0)),
                            ),
                        );
                    },
                    |mut ui: Ui<'_>| {
                        if overflow {
                            ui.insert(
                                Rectangle::new()
                                    .background(Color::rgb(0x1a, 0x1c, 0x22))
                                    .radius(BorderRadius::uniform(3.0)),
                            );
                        }
                    },
                    |mut ui: Ui<'_>, active: bool| {
                        if overflow {
                            ui.insert(
                                Rectangle::new()
                                    .background(if active { ACCENT } else { MUTED })
                                    .radius(BorderRadius::uniform(3.0)),
                            );
                        }
                    },
                ),
        );
        drop(bar);
        let swiped = swiped.get();
        if swiped != 0.0 {
            sideways.offset =
                (sideways.offset + 2.0 * swiped).clamp(0.0, sideways.maximum_offset());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dim_colour_is_shown_at_full_brightness() {
        assert_eq!(shown([0, 16, 0]), Some([0, 255, 0]));
        assert_eq!(shown([16, 12, 0]), Some([255, 191, 0]));
        assert_eq!(shown([0, 0, 0]), None);
    }
}
