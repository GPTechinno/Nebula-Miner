//! A HashHammer's card in a window (BLIT), drawn: its board with its
//! four or eight chips coloured by their dies' temperature, the RP2040 module in
//! its connector with its LED, the board's four LEDs, the regulator's
//! stages, the fan; what it measures and does under the drawing.

use blit_gui::color::Color;
use blit_gui::rectangle::Rectangle;
use blit_gui::style::{Border, BorderRadius};
use blit_gui_widget::layout::{Align, Sizing, flex};
use nebula_emu_common::gui::{
    ACCENT, BAD, GOOD, MUTED, PANEL, TEXT, UNLIT, Ui, WARN, block, button, glow, heat, label, text,
};
use nebula_emu_common::view::si;

use crate::view::BoardView;

/// The drawing's height over its width.
const ASPECT: f32 = 0.42;
const PCB: Color = Color::rgb(0x1d, 0x3b, 0x2c);
const EDGE: Color = Color::rgb(0x2c, 0x55, 0x3e);
const MODULE: Color = Color::rgb(0x1f, 0x6b, 0x3a);
const STAGE: Color = Color::rgb(0x22, 0x24, 0x29);
const DARK: Color = Color::rgb(0x10, 0x12, 0x16);

/// The dies' temperature drawn red, °C.
const HOT: f64 = 90.0;

/// The board drawn in `side` pixels of width.
fn drawing(ui: Ui<'_>, view: &BoardView, side: f32) {
    let s = side;
    let h = side * ASPECT;
    let mut pcb = ui.layout(flex::column());
    pcb.insert(
        Rectangle::new()
            .background(PCB)
            .border(Border::solid(2.0, EDGE))
            .radius(BorderRadius::all(6.0)),
    );
    let size = (s / 42.0).clamp(9.0, 13.0);
    let on = view.supply;

    // the RP2040 module in the connector, its LED
    let (mx, my, mw, mh) = (0.03 * s, 0.07 * h, 0.2 * s, 0.24 * h);
    block(&mut pcb, (mx, my, mw, mh), MODULE, 3.0);
    label(
        &mut pcb,
        (mx + 0.04 * mw, my + 0.2 * mh, mw, size * 1.4),
        "RP2040",
        size,
        TEXT,
    );
    let dot = (0.016 * s).max(3.0);
    let (lx, ly) = (mx + 0.85 * mw, my + 0.3 * mh);
    if view.pins.module_led {
        glow(&mut pcb, (lx, ly), (dot, dot), [0, 255, 0]);
    } else {
        block(
            &mut pcb,
            (lx - dot / 2.0, ly - dot / 2.0, dot, dot),
            UNLIT,
            dot / 2.0,
        );
    }

    // the board's LEDs: a v3 has the first two
    let leds = if view.model.is_v3() { 2 } else { 4 };
    for (i, lit) in view.pins.leds.into_iter().take(leds).enumerate() {
        let x = mx + mw + 0.04 * s + i as f32 * 2.4 * dot;
        let y = my + 0.2 * mh;
        if lit {
            glow(
                &mut pcb,
                (x + dot / 2.0, y + dot / 2.0),
                (dot, dot),
                [0, 255, 0],
            );
        } else {
            block(&mut pcb, (x, y, dot, dot), UNLIT, dot / 2.0);
        }
    }
    let state = [
        (view.pins.linked, "bus"),
        (view.pins.io, "I/O"),
        (view.pins.serial, "serial"),
    ]
    .iter()
    .map(|(on, name)| if *on { *name } else { "" })
    .filter(|n| !n.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    label(
        &mut pcb,
        (mx + mw + 0.04 * s, my + 0.55 * mh, 0.35 * s, size * 1.4),
        match (on, view.pins.alarm) {
            (false, _) => "no 12 V",
            (true, true) => "die too hot",
            (true, false) => &state,
        },
        size * 0.85,
        if on && !view.pins.alarm { MUTED } else { BAD },
    );

    // the regulator's stages along the top
    let phases = view.model.phases();
    let powered = view.vdd > 0.0;
    for k in 0..phases {
        let w = 0.07 * s;
        let x = 0.55 * s + k as f32 * (w + 0.02 * s);
        block(
            &mut pcb,
            (x, 0.08 * h, w, 0.18 * h),
            if powered {
                Color::rgb(0x55, 0x48, 0x22)
            } else {
                STAGE
            },
            3.0,
        );
    }
    label(
        &mut pcb,
        (0.55 * s, 0.27 * h, 0.3 * s, size * 1.4),
        &format!("TPS53647 × {phases} phases"),
        size * 0.8,
        MUTED,
    );

    // the chips, four to a row, the chain's first at the top right; two rows
    // of flatter ones on the larger board
    let chip = 0.15 * s;
    let gap = (0.78 * s - 4.0 * chip) / 3.0;
    let tall = if view.die_temps.len() > 4 {
        0.24 * h
    } else {
        chip
    };
    for (i, &t) in view.die_temps.iter().enumerate() {
        let (row, column) = (i / 4, 3 - i % 4);
        let x = 0.03 * s + column as f32 * (chip + gap);
        let y = 0.42 * h + row as f32 * (tall + 0.04 * h);
        let chip_on = view.vdd > 0.0;
        block(
            &mut pcb,
            (x, y, chip, tall),
            if chip_on { heat(t, HOT) } else { UNLIT },
            4.0,
        );
        label(
            &mut pcb,
            (x + 0.06 * chip, y + 0.1 * tall, chip, size * 1.4),
            &format!("BM1370 #{i}"),
            size * 0.85,
            DARK,
        );
        if chip_on {
            label(
                &mut pcb,
                (x + 0.06 * chip, y + 0.5 * tall, chip, size * 1.6),
                &format!("{t:.0} °C"),
                size * 1.2,
                DARK,
            );
        }
    }

    // the fan
    let fan = 0.12 * s;
    let (fx, fy) = (0.845 * s, 0.42 * h);
    let speed = view.fan_rpm / view.model.fan_max_rpm();
    block(
        &mut pcb,
        (fx, fy, fan, fan),
        Color::rgb(0x18, 0x1a, 0x1f),
        fan / 2.0,
    );
    let hub = fan * (0.25 + 0.5 * speed as f32);
    block(
        &mut pcb,
        (fx + (fan - hub) / 2.0, fy + (fan - hub) / 2.0, hub, hub),
        if speed > 0.0 {
            Color::rgb(0x6c, 0x9c, 0xff)
        } else {
            UNLIT
        },
        hub / 2.0,
    );
    label(
        &mut pcb,
        (fx - 0.01 * s, fy + fan + 2.0, fan + 0.04 * s, size * 1.4),
        &if s < 300.0 {
            format!("{:.0}", view.fan_rpm)
        } else {
            format!("{:.0} rpm", view.fan_rpm)
        },
        size * 0.85,
        MUTED,
    );
}

/// A HashHammer's card, `side` pixels wide: its title, its drawing, what it
/// measures and does, `notes` under them and `buttons`; the button clicked.
pub fn board_card(
    ui: Ui<'_>,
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
            None if view.pins.linked => ("idle", TEXT),
            None => ("waiting", MUTED),
        };
        head.child()
            .build(|ui: Ui<'_>| text(ui, label, 12.0, color));
    }
    card.child()
        .item(
            flex::item()
                .width(Sizing::fixed(side))
                .height(Sizing::fixed(side * ASPECT)),
        )
        .build(|ui: Ui<'_>| drawing(ui, view, side));
    let plural = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let temperatures = format!(
        "{:.1} °C board  {:.1} °C hottest die",
        view.board_temp,
        view.hottest_die()
    );
    let regulator = format!("{:.1} °C regulator", view.vrm_temp);
    let chips = view.die_temps.len();
    let mut lines = vec![(
        format!(
            "VDD {:.3} V  {:.1} A  {:.0} W  (VIN {:.1} V)",
            view.vdd,
            view.idd,
            view.vdd * view.idd,
            view.vin
        ),
        TEXT,
    )];
    // a narrow card gives the regulator's temperature a line of its own
    if side < 300.0 {
        lines.push((temperatures, TEXT));
        lines.push((regulator, TEXT));
    } else {
        lines.push((format!("{temperatures}  {regulator}"), TEXT));
    }
    lines.extend([
        (
            if view.hashing {
                format!("{:.0} MHz  {}", view.freq_mhz, si(view.nominal, "H/s"))
            } else if view.vdd > 0.0 {
                format!("{chips} × BM1370 powered, no job")
            } else {
                format!("{chips} × BM1370 off")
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
