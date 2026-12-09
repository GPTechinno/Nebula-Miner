//! A NerdQAxe++'s card in a window (BLIT): the board rendered from its
//! KiCad project, its four chips coloured by their dies' temperature, its
//! regulator's power stages lit while on, the Pico in the display module's
//! socket with its LED, the two fans; what it measures and does under the
//! picture.

use blit_gui::color::Color;
use blit_gui::image::{Image, ImageData, ImageFormat, ImageHandle, ImagePixels, ImageSampling};
use blit_gui::rectangle::Rectangle;
use blit_gui::style::{Border, BorderRadius};
use blit_gui_widget::layout::{Align, Sizing, flex};
use nebula_hb_emberone_emu::gui::{
    ACCENT, At, BAD, Ctx, GOOD, MUTED, PANEL, TEXT, Ui, WARN, button, glow, text,
};
use nebula_hb_emberone_emu::view::si;

use crate::nerdqaxe::FAN_MAX_RPM;
use crate::view::BoardView;

/// The board's top, rendered from its KiCad project
/// (`assets/render-board.sh`), its chips on the left: 5 pixels a
/// millimetre.
static BOARD_PNG: &[u8] = include_bytes!("../assets/nerdqaxe++-rev5.1.2.png");
const BOARD_PX: (f32, f32) = (825.0, 445.0);
/// Each chip's centre in the picture, from the first of the chain (U19,
/// U25, U20, U26), and their side.
const CHIPS: [(f32, f32); 4] = [
    (295.0, 180.0),
    (215.0, 180.0),
    (215.0, 260.0),
    (295.0, 260.0),
];
const CHIP_PX: f32 = 50.0;
/// The regulator's three power stages' centres.
const STAGES: [(f32, f32); 3] = [(664.5, 148.0), (611.5, 148.0), (558.0, 148.0)];
const STAGE_PX: f32 = 26.0;
/// The Pico in the display module's socket (x, y, width, height), its USB
/// connector at the board's edge, its RP2040 and its LED.
const PICO: (f32, f32, f32, f32) = (697.0, 150.0, 105.0, 255.0);
const PICO_USB: (f32, f32, f32, f32) = (729.0, 389.0, 41.0, 22.0);
const PICO_RP2040: (f32, f32, f32, f32) = (732.0, 262.0, 35.0, 35.0);
const PICO_LED: (f32, f32) = (782.0, 380.0);
/// The two fans, drawn on the board's free end.
const FANS: [(f32, f32); 2] = [(40.0, 120.0), (40.0, 245.0)];
const FAN_PX: f32 = 70.0;

const PICO_GREEN: Color = Color::rgb(0x1f, 0x6b, 0x3a);
const METAL: Color = Color::rgb(0xb4, 0xb8, 0xbd);
const DARK: Color = Color::rgb(0x10, 0x12, 0x16);
const UNLIT: Color = Color::rgb(0x3a, 0x3e, 0x46);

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

/// A die at `t` °C: blue when cold, through amber, to red at 90 °C.
fn heat(t: f64) -> Color {
    let x = ((t - 25.0) / 65.0).clamp(0.0, 1.0) as f32;
    let mix = |a: u8, b: u8, f: f32| (f32::from(a) + (f32::from(b) - f32::from(a)) * f) as u8;
    if x < 0.5 {
        let f = x * 2.0;
        Color::rgb(mix(0x3b, 0xe0, f), mix(0x6e, 0x9a, f), mix(0xb8, 0x30, f))
    } else {
        let f = (x - 0.5) * 2.0;
        Color::rgb(mix(0xe0, 0xe8, f), mix(0x9a, 0x3a, f), mix(0x30, 0x2c, f))
    }
}

/// A rounded rectangle of `color` at `x`, `y` in `parent`.
fn block<L: blit::Layout<Ctx>>(
    parent: &mut blit::Ui<'_, Ctx, blit::state::Open<L>>,
    (x, y, width, height): (f32, f32, f32, f32),
    color: Color,
    radius: f32,
) {
    let id = parent.id();
    parent
        .place(
            id,
            At {
                x,
                y,
                width,
                height,
            },
        )
        .insert(
            Rectangle::new()
                .background(color)
                .radius(BorderRadius::all(radius)),
        );
}

/// `label` at `x`, `y` in `parent`, in a box of `width` by `height`.
fn label<L: blit::Layout<Ctx>>(
    parent: &mut blit::Ui<'_, Ctx, blit::state::Open<L>>,
    (x, y, width, height): (f32, f32, f32, f32),
    label: &str,
    size: f32,
    color: Color,
) {
    let id = parent.id();
    parent
        .place(
            id,
            At {
                x,
                y,
                width,
                height,
            },
        )
        .build(|ui: Ui<'_>| text(ui, label, size, color));
}

/// The board drawn in `side` pixels of width.
fn drawing(ui: Ui<'_>, picture: Option<&ImageHandle>, view: &BoardView, side: f32) {
    let k = side / BOARD_PX.0;
    let mut board = ui;
    match picture {
        Some(picture) => board.insert(Image::new(picture).sampling(ImageSampling::Bilinear)),
        None => board.insert(
            Rectangle::new()
                .background(Color::rgb(0x2b, 0x33, 0x22))
                .radius(BorderRadius::all(4.0)),
        ),
    }
    let mut board = board.layout(flex::column());
    let at = |(x, y, w, h): (f32, f32, f32, f32)| (x * k, y * k, w * k, h * k);
    let size = (side / 50.0).clamp(8.0, 13.0);

    // the chips, coloured by their dies' temperature while powered
    let chip_on = view.vdd > 0.0;
    for (i, (cx, cy)) in CHIPS.into_iter().enumerate() {
        let r = (cx - CHIP_PX / 2.0, cy - CHIP_PX / 2.0, CHIP_PX, CHIP_PX);
        if !chip_on {
            continue;
        }
        let t = view.die_temps[i];
        block(&mut board, at(r), heat(t), 4.0 * k);
        if side >= 300.0 {
            label(
                &mut board,
                at((r.0 + 4.0, r.1 + 3.0, CHIP_PX, 14.0)),
                &format!("#{i}"),
                size * 0.85,
                DARK,
            );
        }
        label(
            &mut board,
            at((r.0 + 4.0, r.1 + 22.0, CHIP_PX, 18.0)),
            &format!("{t:.0}°"),
            size,
            DARK,
        );
    }

    // the regulator's power stages while its output is on
    if chip_on {
        for (sx, sy) in STAGES {
            let r = (sx - STAGE_PX / 2.0, sy - STAGE_PX / 2.0, STAGE_PX, STAGE_PX);
            block(
                &mut board,
                at(r),
                Color::rgba(0xff, 0xb0, 0x30, 0x90),
                3.0 * k,
            );
        }
    }

    // the Pico in the module's socket, its USB at the board's edge
    block(&mut board, at(PICO), PICO_GREEN, 4.0 * k);
    block(&mut board, at(PICO_USB), METAL, 2.0 * k);
    block(&mut board, at(PICO_RP2040), DARK, 2.0 * k);
    label(
        &mut board,
        at((PICO.0 + 8.0, PICO.1 + 10.0, PICO.2, 20.0)),
        "Pico",
        size,
        TEXT,
    );
    let dot = (8.0 * k).max(3.0);
    let led = (PICO_LED.0 * k, PICO_LED.1 * k);
    if view.pins.module_led {
        glow(&mut board, led, (dot, dot), [0, 255, 0]);
    } else {
        block(
            &mut board,
            (led.0 - dot / 2.0, led.1 - dot / 2.0, dot, dot),
            UNLIT,
            dot / 2.0,
        );
    }

    // the fans
    for (i, (fx, fy)) in FANS.into_iter().enumerate() {
        let rpm = view.fan_rpm[i];
        let speed = rpm / FAN_MAX_RPM;
        block(
            &mut board,
            at((fx, fy, FAN_PX, FAN_PX)),
            Color::rgb(0x18, 0x1a, 0x1f),
            FAN_PX * k / 2.0,
        );
        let hub = FAN_PX * (0.25 + 0.5 * speed as f32);
        block(
            &mut board,
            at((
                fx + (FAN_PX - hub) / 2.0,
                fy + (FAN_PX - hub) / 2.0,
                hub,
                hub,
            )),
            if speed > 0.0 {
                Color::rgb(0x6c, 0x9c, 0xff)
            } else {
                UNLIT
            },
            hub * k / 2.0,
        );
        label(
            &mut board,
            at((fx - 10.0, fy + FAN_PX + 4.0, FAN_PX + 60.0, 20.0)),
            &if side < 300.0 {
                format!("{rpm:.0}")
            } else {
                format!("M{} {rpm:.0} rpm", i + 1)
            },
            size * 0.85,
            MUTED,
        );
    }

    // what the Pico drives
    let state = [
        (view.pins.io, "I/O"),
        (view.pins.pwr_en, "PWR_EN"),
        (view.pins.vr_rdy, "VR_RDY"),
        (view.pins.running, "run"),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| *name)
    .collect::<Vec<_>>()
    .join(" · ");
    label(
        &mut board,
        at((165.0, 330.0, 400.0, 30.0)),
        if view.supply { &state } else { "no 12 V" },
        size,
        if view.supply { TEXT } else { BAD },
    );
}

/// A NerdQAxe++'s card, `side` pixels wide: its title, its picture, what it
/// measures and does, `notes` under them and `buttons`; the button clicked.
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
        // a narrow card puts its state under its title
        let layout = if side < 300.0 {
            flex::column().gap(2.0)
        } else {
            flex::row().gap(8.0).align(Align::Center)
        };
        let mut head = card.child().layout(layout);
        head.child()
            .build(|ui: Ui<'_>| text(ui, title, 14.0, ACCENT));
        let (label, color) = match &view.stopped {
            Some(_) => ("stopped", BAD),
            None if !view.supply => ("no 12 V", MUTED),
            None if view.hashing => ("hashing", GOOD),
            None if view.vdd > 0.0 => ("starting", WARN),
            None => ("idle", TEXT),
        };
        head.child()
            .build(|ui: Ui<'_>| text(ui, label, 12.0, color));
    }
    card.child()
        .item(
            flex::item()
                .width(Sizing::fixed(side))
                .height(Sizing::fixed(side * BOARD_PX.1 / BOARD_PX.0)),
        )
        .build(|ui: Ui<'_>| drawing(ui, picture, view, side));
    let plural = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let temperatures = format!(
        "{:.1} °C board  {:.1} °C hottest die",
        view.board_temp,
        view.hottest_die()
    );
    let regulator = format!("{:.1} °C regulator", view.vrm_temp);
    let supply = format!(
        "VDD {:.3} V  {:.1} A  {:.0} W",
        view.vdd,
        view.idd,
        view.vdd * view.idd
    );
    let vin = format!("VIN {:.1} V", view.vin);
    // a narrow card gives the regulator's temperature a line of its own, with
    // the input
    let mut lines = if side < 300.0 {
        vec![
            (supply, TEXT),
            (temperatures, TEXT),
            (format!("{regulator}  {vin}"), TEXT),
        ]
    } else {
        vec![
            (format!("{supply}  ({vin})"), TEXT),
            (format!("{temperatures}  {regulator}"), TEXT),
        ]
    };
    lines.extend([
        (
            if view.hashing {
                format!("{:.0} MHz  {}", view.freq_mhz, si(view.nominal, "H/s"))
            } else if view.vdd > 0.0 {
                "4 × BM1370 powered, no job".into()
            } else {
                "4 × BM1370 off".into()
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
    ]);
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
