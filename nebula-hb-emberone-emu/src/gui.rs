//! The emberOne/00's card in a window (BLIT): the board rendered from its
//! KiCad project, its LED shining where it is, what it measures and does.

use blit_gui::color::Color;
use blit_gui::image::{Image, ImageHandle, ImageSampling};
use blit_gui::rectangle::Rectangle;
use blit_gui::style::{Border, BorderRadius};
use blit_gui_widget::layout::{Align, Sizing, flex};
use nebula_emu_common::gui::{
    ACCENT, BAD, Ctx, MUTED, PANEL, TEXT, Ui, button, glow, picture, shown, state_color, text,
};
use nebula_emu_common::view::si;

use crate::view::BoardView;

/// The board's top, rendered from its KiCad project (`assets/render-board.sh`),
/// 6.125 pixels a millimetre, and its SK6812 (U9) in it.
static BOARD_PNG: &[u8] = include_bytes!("../assets/emberone00-v5.png");
const BOARD_PX: f32 = 784.0;
const BOARD_LED: (f32, f32) = (720.0, 33.0);

/// The board's picture, if it decodes.
pub fn board_picture(ctx: &mut Ctx) -> Option<ImageHandle> {
    picture(ctx, BOARD_PNG)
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
