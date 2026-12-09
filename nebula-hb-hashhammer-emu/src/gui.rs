//! A HashHammer's card in a window (BLIT), drawn: its board with the four
//! chips in a row coloured by their dies' temperature, the RP2040 module in
//! its connector with its LED, the board's four LEDs, the regulator's
//! stages, the fan; what it measures and does under the drawing.

use blit_gui::color::Color;
use blit_gui::rectangle::Rectangle;
use blit_gui::style::{Border, BorderRadius};
use blit_gui_widget::layout::{Align, Sizing, flex};
use nebula_hb_emberone_emu::gui::{
    ACCENT, At, BAD, Ctx, GOOD, MUTED, PANEL, TEXT, Ui, WARN, button, glow, text,
};
use nebula_hb_emberone_emu::view::si;

use crate::hashhammer::FAN_MAX_RPM;
use crate::view::BoardView;

/// The drawing's height over its width.
const ASPECT: f32 = 0.42;
const PCB: Color = Color::rgb(0x1d, 0x3b, 0x2c);
const EDGE: Color = Color::rgb(0x2c, 0x55, 0x3e);
const MODULE: Color = Color::rgb(0x1f, 0x6b, 0x3a);
const STAGE: Color = Color::rgb(0x22, 0x24, 0x29);
const UNLIT: Color = Color::rgb(0x3a, 0x3e, 0x46);
const DARK: Color = Color::rgb(0x10, 0x12, 0x16);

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

    // the board's four LEDs
    for (i, lit) in view.pins.leds.into_iter().enumerate() {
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
        if on { &state } else { "no 12 V" },
        size * 0.85,
        if on { MUTED } else { BAD },
    );

    // the regulator's three stages along the top
    let powered = view.vdd > 0.0;
    for k in 0..3 {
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
        "TPS53647 × 3 phases",
        size * 0.8,
        MUTED,
    );

    // the four chips in a row, ASIC4 on the left to ASIC1, the chain's
    // first, on the right
    let chip = 0.15 * s;
    let gap = (0.78 * s - 4.0 * chip) / 3.0;
    for slot in 0..4 {
        let i = 3 - slot;
        let x = 0.03 * s + slot as f32 * (chip + gap);
        let y = 0.42 * h;
        let t = view.die_temps[i];
        let chip_on = view.vdd > 0.0;
        block(
            &mut pcb,
            (x, y, chip, chip),
            if chip_on { heat(t) } else { UNLIT },
            4.0,
        );
        label(
            &mut pcb,
            (x + 0.06 * chip, y + 0.1 * chip, chip, size * 1.4),
            &format!("BM1370 #{i}"),
            size * 0.85,
            DARK,
        );
        if chip_on {
            label(
                &mut pcb,
                (x + 0.06 * chip, y + 0.5 * chip, chip, size * 1.6),
                &format!("{t:.0} °C"),
                size * 1.2,
                DARK,
            );
        }
    }

    // the fan
    let fan = 0.12 * s;
    let (fx, fy) = (0.845 * s, 0.42 * h);
    let speed = view.fan_rpm / FAN_MAX_RPM;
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
