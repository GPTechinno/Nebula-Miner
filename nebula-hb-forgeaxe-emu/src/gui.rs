//! A Forge Axe's card in a window (BLIT), drawn: its hashboard with the four
//! chips coloured by their dies' temperature, its ring of 16 LEDs lit as the
//! firmware lights them, its two fans, its four status LEDs; what it measures
//! and does under the drawing.

use blit_gui::color::Color;
use blit_gui::rectangle::Rectangle;
use blit_gui::style::{Border, BorderRadius};
use blit_gui_widget::layout::{Align, Sizing, flex};
use nebula_hb_emberone_emu::gui::{
    ACCENT, At, BAD, Ctx, GOOD, MUTED, PANEL, TEXT, Ui, WARN, button, glow, shown, text,
};
use nebula_hb_emberone_emu::view::{LedState, si};

use crate::forgeaxe::FAN_MAX_RPM;
use crate::view::BoardView;

/// The drawing's height over its width.
const ASPECT: f32 = 0.62;
const CASE: Color = Color::rgb(0x2b, 0x2e, 0x35);
const PCB: Color = Color::rgb(0x1d, 0x3b, 0x2c);
const UNLIT: Color = Color::rgb(0x3a, 0x3e, 0x46);

fn state_color(state: LedState) -> Color {
    match state {
        LedState::Hashing => GOOD,
        LedState::Starting => WARN,
        LedState::Error => BAD,
        LedState::Idle => Color::rgb(0x6c, 0x9c, 0xff),
        LedState::Off | LedState::Other => MUTED,
    }
}

/// A die at `t` °C: blue when cold, through amber, to red at 110 °C.
fn heat(t: f64) -> Color {
    let x = ((t - 25.0) / 85.0).clamp(0.0, 1.0) as f32;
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
    let mut box_ = ui.layout(flex::column());
    box_.insert(
        Rectangle::new()
            .background(CASE)
            .border(Border::solid(1.0, Color::rgb(0x45, 0x49, 0x52)))
            .radius(BorderRadius::all(10.0)),
    );
    let size = (s / 30.0).clamp(9.0, 13.0);

    // the hashboard and its four chips
    let (px, py, pw, ph) = (0.04 * s, 0.07 * h, 0.52 * s, 0.86 * h);
    block(&mut box_, (px, py, pw, ph), PCB, 6.0);
    let chip = 0.19 * s;
    let gap = (pw - 2.0 * chip) / 3.0;
    let vgap = (ph - 2.0 * chip) / 3.0;
    for i in 0..4 {
        let (col, row) = (i % 2, i / 2);
        let x = px + gap + col as f32 * (chip + gap);
        let y = py + vgap + row as f32 * (chip + vgap);
        let t = view.die_temps[i];
        let on = view.vdd > 0.0;
        block(
            &mut box_,
            (x, y, chip, chip),
            if on { heat(t) } else { UNLIT },
            4.0,
        );
        label(
            &mut box_,
            (x + 0.06 * chip, y + 0.12 * chip, chip, size * 1.4),
            &format!("BM1370 #{i}"),
            size * 0.85,
            Color::rgb(0x10, 0x12, 0x16),
        );
        if on {
            label(
                &mut box_,
                (x + 0.06 * chip, y + 0.55 * chip, chip, size * 1.6),
                &format!("{t:.0} °C"),
                size * 1.2,
                Color::rgb(0x10, 0x12, 0x16),
            );
        }
    }

    // the ring of 16 LEDs
    let (cx, cy, r) = (0.79 * s, 0.36 * h, 0.13 * s);
    let dot = (0.022 * s).max(3.0);
    let lit = view.ring.and_then(shown);
    for k in 0..16 {
        let a = std::f32::consts::TAU * k as f32 / 16.0;
        let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
        match lit {
            Some(rgb) => glow(&mut box_, (x, y), (dot, dot), rgb),
            None => block(
                &mut box_,
                (x - dot / 2.0, y - dot / 2.0, dot, dot),
                UNLIT,
                dot / 2.0,
            ),
        }
    }
    label(
        &mut box_,
        (cx - r * 0.75, cy - size * 0.7, 1.5 * r, size * 1.6),
        view.ring_state().label(),
        size,
        TEXT,
    );

    // the two fans
    let fan = 0.13 * s;
    for (f, rpm) in view.fan_rpm.into_iter().enumerate() {
        let x = 0.63 * s + f as f32 * (fan + 0.04 * s);
        let y = 0.66 * h;
        let speed = rpm / FAN_MAX_RPM;
        let color = if speed > 0.0 {
            Color::rgb(0x6c, 0x9c, 0xff)
        } else {
            UNLIT
        };
        block(
            &mut box_,
            (x, y, fan, fan),
            Color::rgb(0x18, 0x1a, 0x1f),
            fan / 2.0,
        );
        let hub = fan * (0.25 + 0.5 * speed as f32);
        block(
            &mut box_,
            (x + (fan - hub) / 2.0, y + (fan - hub) / 2.0, hub, hub),
            color,
            hub / 2.0,
        );
        label(
            &mut box_,
            (x, y + fan + 2.0, fan + 0.04 * s, size * 1.4),
            &if s < 300.0 {
                format!("{rpm:.0}")
            } else {
                format!("{rpm:.0} rpm")
            },
            size * 0.85,
            MUTED,
        );
    }

    // the status LEDs: green #1, red #1, green #2, red #2
    let leds = [
        (view.leds.green1, [0, 255, 0]),
        (view.leds.red1, [255, 0, 0]),
        (view.leds.green2, [0, 255, 0]),
        (view.leds.red2, [255, 0, 0]),
    ];
    let led = (0.02 * s).max(3.0);
    for (i, (on, rgb)) in leds.into_iter().enumerate() {
        let x = 0.63 * s + i as f32 * 2.2 * led;
        let y = 0.08 * h;
        if on {
            glow(&mut box_, (x + led / 2.0, y + led / 2.0), (led, led), rgb);
        } else {
            block(&mut box_, (x, y, led, led), UNLIT, led / 2.0);
        }
    }
}

/// A Forge Axe's card, `side` pixels wide: its title, its drawing, what it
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
        let state = view.ring_state();
        let mut head = card
            .child()
            .layout(flex::row().gap(8.0).align(Align::Center));
        head.child()
            .build(|ui: Ui<'_>| text(ui, title, 14.0, ACCENT));
        let (label, color) = match &view.stopped {
            Some(_) => ("stopped", BAD),
            None => (state.label(), state_color(state)),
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
    let lines = [
        (
            format!(
                "VDD {:.3} V  {:.1} A  {:.0} W  (VIN {:.1} V)",
                view.vdd,
                view.idd,
                view.vdd * view.idd,
                view.vin
            ),
            TEXT,
        ),
        (
            format!(
                "{:.1} °C board  {:.1} °C hottest die",
                view.board_temp,
                view.hottest_die()
            ),
            TEXT,
        ),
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
                "{}  {}   supervisor {}",
                plural(view.jobs, "job"),
                plural(view.nonces, "nonce"),
                if view.heartbeat { "fed" } else { "starved" }
            ),
            if view.heartbeat { MUTED } else { WARN },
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
