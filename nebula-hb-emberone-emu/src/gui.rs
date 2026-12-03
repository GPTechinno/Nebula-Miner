//! What the emulators' windows (BLIT) share: the fonts and colours, buttons,
//! the emberOne/00's card (the board rendered from its KiCad project, its LED
//! shining where it is, what it measures and does), and a pane of logs
//! scrolled both ways.

use std::sync::Arc;

use blit::{Axis, Constraints, LogicalPoint, Place, PlaceCx, Point, Rect, Sides, Size};
use blit_desktop::{DesktopContext, cpu};
use blit_gui::color::Color;
use blit_gui::image::{Image, ImageData, ImageFormat, ImageHandle, ImagePixels, ImageSampling};
use blit_gui::rectangle::Rectangle;
use blit_gui::shadow::Shadow;
use blit_gui::style::{Border, BorderRadius};
use blit_gui::text::{FontId, Text, TextStyle};
use blit_gui_widget::interact;
use blit_gui_widget::layout::{Align, Sizing, flex};
use blit_gui_widget::scroll::{Scroll, ScrollList, ScrollListState, ScrollState};
use blit_text_parley::parley::{FontFamilyName, fontique::Blob};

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

/// The families of the font `data`, registered in `text`.
fn families(
    text: &mut blit_text_parley::Backend,
    data: &'static [u8],
) -> Vec<FontFamilyName<'static>> {
    let collection = &mut text.fonts.collection;
    let fonts = collection.register_fonts(Blob::new(Arc::new(data.to_vec())), None);
    let mut names = Vec::new();
    for (id, _) in fonts {
        if let Some(name) = collection.family_name(id) {
            names.push(FontFamilyName::Named(name.to_owned().into()));
        }
    }
    names
}

/// The text system and the renderer of a window.
pub fn graphics() -> cpu::Backend {
    let mut text = blit_text_parley::Backend::default();
    let sans = families(&mut text, FONT);
    let mono = families(&mut text, FONT_MONO);
    let text = text.font(FontId::default(), sans).font(MONO, mono);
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
            .radius(BorderRadius::all(6.0)),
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
    let id = parent.id();
    parent.place(id, at()).insert(
        Shadow::new(Color::rgba(r, g, b, 0xb0))
            .blur(3.0 * radius)
            .spread(radius)
            .radius(BorderRadius::all(radius)),
    );
    parent.place(id, at()).insert(
        Shadow::new(Color::rgba(r, g, b, 0xe0))
            .blur(radius)
            .spread(radius / 4.0)
            .radius(BorderRadius::all(radius / 2.0)),
    );
    let hot = |c: u8| c + ((255 - c) as f32 * 0.75) as u8;
    parent.place(id, at()).insert(
        Rectangle::new()
            .background(Color::rgb(hot(r), hot(g), hot(b)))
            .radius(BorderRadius::all(radius / 2.0)),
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
            .radius(BorderRadius::all(8.0)),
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
                    .radius(BorderRadius::all(4.0)),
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
/// sideways all together by the bar under it.
pub struct LogPane {
    list: ScrollListState,
    sideways: ScrollState,
    /// Lines shown last time, and whether the last of them was in view.
    seen: usize,
    following: bool,
}

impl Default for LogPane {
    fn default() -> Self {
        Self {
            list: ScrollListState::default(),
            sideways: ScrollState::default(),
            seen: 0,
            following: true,
        }
    }
}

fn track(ui: Ui<'_>) {
    let mut ui = ui.constrain(Constraints {
        min: Size::uniform(BAR),
        max: Size::uniform(f32::INFINITY),
    });
    ui.insert(
        Rectangle::new()
            .background(Color::rgb(0x1a, 0x1c, 0x22))
            .radius(BorderRadius::all(3.0)),
    );
}

fn thumb(ui: Ui<'_>, active: bool) {
    ui.layout(()).child().insert(
        Rectangle::new()
            .background(if active { ACCENT } else { MUTED })
            .radius(BorderRadius::all(3.0)),
    );
}

impl LogPane {
    pub fn build(&mut self, ui: Ui<'_>, lines: &[&str]) {
        let count = lines.len();
        if count != self.seen && self.following && count > 0 {
            self.list.jump_to(count - 1, 0.0);
        }
        self.seen = count;
        let shift = self
            .sideways
            .offset
            .clamp(0.0, self.sideways.maximum_offset());
        let mut pane = ui.layout(flex::column().gap(4.0));
        {
            let mut viewport = pane.child().item(flex::item().grow()).clip(0.0).layout(());
            let height = viewport.area().map_or(0.0, |area| area.height);
            let mut rows = ScrollList::new(&mut self.list)
                .count(count)
                .scroll_speed(2.0)
                .minimum_thumb_extent(24.0)
                .begin(viewport.child());
            while let Some((index, row)) = rows.next() {
                let line = lines[index];
                let color = if line.contains("ERROR") || line.contains("share rejected") {
                    BAD
                } else if line.contains("WARN") {
                    WARN
                } else if line.contains(" emu: ") || line.contains(" net: ") {
                    MUTED
                } else {
                    TEXT
                };
                let mut row = row.constrain(Constraints {
                    min: Size::new(0.0, LOG_LINE),
                    max: Size::new(f32::INFINITY, LOG_LINE),
                });
                row.insert(
                    Text::new(line)
                        .style(TextStyle::new().font(MONO).size(12.0).color(color))
                        .offset(LogicalPoint::new(shift, 0.0)),
                );
            }
            rows.scrollbar(track, thumb);
            // the list builds rows beyond the view: whether the last line is in view
            // comes from the view's position
            let (first, within) = self.list.position();
            self.following =
                first as f32 * LOG_LINE + within + height >= (count as f32 - 0.5) * LOG_LINE;
        }
        // the bar's content is the longest line, invisible: its width is what
        // there is to scroll
        let longest = lines
            .iter()
            .max_by_key(|line| line.chars().count())
            .copied()
            .unwrap_or("");
        Scroll::new(&mut self.sideways)
            .axis(Axis::Horizontal)
            .scroll_speed(2.0)
            .minimum_thumb_extent(24.0)
            .begin(
                pane.child()
                    .item(flex::item().height(Sizing::fixed(BAR + 2.0))),
            )
            .content(|mut ui: Ui<'_>| {
                ui.insert(
                    Text::new(longest).style(
                        TextStyle::new()
                            .font(MONO)
                            .size(12.0)
                            .color(Color::rgba(0, 0, 0, 0)),
                    ),
                );
            })
            .scrollbar(track, thumb);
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
