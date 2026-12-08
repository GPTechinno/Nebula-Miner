//! The CoreP4X's screen: a 480 × 480 IPS panel on a Sitronix ST7102, on the
//! chip's MIPI DSI link, its supply, reset and backlight on the M5IOE1: G10
//! switches its supply on; G11 resets it while driven low (pulled up on the
//! board: an input or a released open drain lets it run); G9 drives the
//! backlight's boost converter, at the duty of the expander's PWM channel 0
//! while that is enabled, else at its level (off as an input).
//!
//! The controller takes the DCS commands most panels take (sleep in and
//! out, display on and off, pixel format; [`Panel`]), and the maker's own
//! commands, kept and not acted on; its ID bytes read zero. Unpowered or held
//! in reset it takes nothing, and comes back asleep, its display off. A read
//! sent then is answered with a zero: the host waits for an answer for ever.
//!
//! The panel is mounted upside down: the frame's first pixel is the screen's
//! last, the picture the frame turned half a turn. The screen shows the last
//! frame the panel received while it is powered, out of reset, awake with
//! its display on, the video stream running and the backlight lit, its
//! colours scaled by the backlight's duty; it is black otherwise.

use std::sync::{Arc, Mutex, MutexGuard};

use esp32p4_rax::devices::dsi::{DsiDevice, DsiPacket, Frame, Panel, PanelState, PixelFormat};

use crate::m5ioe1::{PWM_FULL, Pins};

/// The screen's side, pixels.
pub const SIDE: u32 = 480;
/// The M5IOE1's pins for the screen.
const LCD_POWER: u8 = 10;
const LCD_RESET: u8 = 11;
const BACKLIGHT: u8 = 9;
const BACKLIGHT_PWM: u8 = 0;

/// What the display shows, RGBA row by row, and how many times it changed.
#[derive(Clone)]
pub struct Screen {
    pub rgba: Arc<Vec<u8>>,
    pub generation: u64,
}

/// A black screen's pixels.
fn black() -> Vec<u8> {
    [0, 0, 0, 0xFF].repeat((SIDE * SIDE) as usize)
}

impl Screen {
    /// A display that shows nothing.
    fn dark() -> Self {
        Self {
            rgba: Arc::new(black()),
            generation: 0,
        }
    }
}

/// The controller, shared by the link and the board.
struct Controller {
    panel: Panel,
    state: Arc<Mutex<PanelState>>,
    /// Powered and out of reset.
    live: bool,
}

impl Controller {
    /// A controller after its reset: asleep, its display off.
    fn new(live: bool) -> Self {
        let panel = Panel::new([0; 3]);
        Self {
            state: panel.state(),
            panel,
            live,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The ST7102 on the DSI link.
pub struct St7102(Arc<Mutex<Controller>>);

impl DsiDevice for St7102 {
    fn write(&mut self, packet: &DsiPacket) {
        let mut c = lock(&self.0);
        if c.live {
            c.panel.write(packet);
        }
    }

    fn read(&mut self, packet: &DsiPacket) -> Vec<u8> {
        let mut c = lock(&self.0);
        if c.live {
            c.panel.read(packet)
        } else {
            vec![0]
        }
    }
}

/// The screen's state, for the window.
#[derive(Clone, Copy, Debug, Default)]
pub struct DisplayState {
    /// Its supply on (G10).
    pub powered: bool,
    /// Held in reset (G11 low).
    pub in_reset: bool,
    pub sleeping: bool,
    pub display_on: bool,
    /// The backlight's brightness, of [`PWM_FULL`]; 0 off.
    pub backlight: u16,
    /// The video stream's frames a second, while it runs.
    pub frame_rate: Option<f64>,
    /// The frames the panel received.
    pub frames: u64,
    /// The screen shows a picture.
    pub shows: bool,
}

impl DisplayState {
    /// The state in a line: "ST7102 480 x 480, 61.7 fps, backlight on".
    pub fn describe(&self) -> String {
        if !self.powered {
            return "ST7102 480 x 480, unpowered".into();
        }
        if self.in_reset {
            return "ST7102 480 x 480, held in reset".into();
        }
        let mut parts = vec!["ST7102 480 x 480".to_string()];
        parts.push(match self.frame_rate {
            Some(rate) => format!("{rate:.1} fps"),
            None => "no video".into(),
        });
        if self.sleeping {
            parts.push("asleep".into());
        } else if !self.display_on {
            parts.push("display off".into());
        }
        parts.push(match self.backlight {
            0 => "backlight off".into(),
            PWM_FULL => "backlight on".into(),
            b => format!(
                "backlight {:.0} %",
                100.0 * f64::from(b) / f64::from(PWM_FULL)
            ),
        });
        parts.join(", ")
    }
}

/// The board's side of the screen.
pub struct Display {
    controller: Arc<Mutex<Controller>>,
    state: DisplayState,
    /// The last frame the panel received, while it keeps one.
    frame: Option<Frame>,
    /// Frames received since the panel last came out of reset.
    since_reset: u64,
    /// Whether the screen shows a picture, and at what brightness, as it
    /// was last made.
    made: (bool, u16),
    /// The screen is to be made again.
    stale: bool,
    screen: Screen,
}

impl Display {
    /// The screen, and its panel for the DSI link.
    pub fn new() -> (Self, St7102) {
        let controller = Arc::new(Mutex::new(Controller::new(false)));
        let display = Self {
            controller: controller.clone(),
            state: DisplayState {
                sleeping: true,
                ..DisplayState::default()
            },
            frame: None,
            since_reset: 0,
            made: (false, 0),
            stale: false,
            screen: Screen::dark(),
        };
        (display, St7102(controller))
    }

    pub fn state(&self) -> DisplayState {
        self.state
    }

    /// The M5IOE1's pins `ioe`, the `frame` the DSI sent since the last
    /// call and the stream's `frame_rate` taken: a line for each change.
    pub fn update(
        &mut self,
        ioe: &Pins,
        frame: Option<Frame>,
        frame_rate: Option<f64>,
        lines: &mut Vec<String>,
    ) {
        let powered = ioe.driven_high(LCD_POWER);
        let in_reset = ioe.driven_low(LCD_RESET);
        let backlight = backlight(ioe);
        let s = &mut self.state;
        if powered != s.powered {
            lines.push(format!(
                "emu: M5IOE1 G10: the LCD's supply {}",
                if powered { "on" } else { "off" }
            ));
        }
        if in_reset != s.in_reset {
            lines.push(
                if in_reset {
                    "emu: M5IOE1 G11: the LCD held in reset"
                } else {
                    "emu: M5IOE1 G11: the LCD out of reset"
                }
                .into(),
            );
        }
        if backlight != s.backlight {
            let pwm = ioe.pwm(BACKLIGHT_PWM);
            lines.push(match backlight {
                0 => "emu: M5IOE1 G9: the backlight off".into(),
                b if pwm.enabled => format!(
                    "emu: M5IOE1 G9: the backlight on, PWM channel 0 at {} Hz, {b} of {PWM_FULL}",
                    pwm.frequency
                ),
                _ => "emu: M5IOE1 G9: the backlight on".into(),
            });
        }
        let live = powered && !in_reset;
        let (sleeping, display_on) = {
            let mut c = lock(&self.controller);
            if c.live && !live {
                *c = Controller::new(false);
            }
            c.live = live;
            let p = lock(&c.state);
            (p.sleeping, p.display_on)
        };
        if live && s.powered && !s.in_reset {
            if sleeping != s.sleeping {
                lines.push(format!(
                    "emu: ST7102: sleep {}",
                    if sleeping { "in" } else { "out" }
                ));
            }
            if display_on != s.display_on {
                lines.push(format!(
                    "emu: ST7102: display {}",
                    if display_on { "on" } else { "off" }
                ));
            }
        }
        s.powered = powered;
        s.in_reset = in_reset;
        s.backlight = backlight;
        s.sleeping = sleeping;
        s.display_on = display_on;
        s.frame_rate = frame_rate;
        if !live || frame_rate.is_none() {
            // the panel keeps no picture without its video stream
            self.frame = None;
        }
        if !live {
            self.since_reset = 0;
        }
        let shown = (live && !sleeping && display_on && backlight > 0).then_some(backlight);
        if let Some(f) = frame.filter(|_| live && frame_rate.is_some()) {
            s.frames += 1;
            self.since_reset += 1;
            if self.since_reset == 1 {
                lines.push(format!(
                    "emu: ST7102: first frame, {} x {} {} at {:.1} frames a second",
                    f.width,
                    f.height,
                    format_name(f.format),
                    frame_rate.unwrap_or(0.0)
                ));
            }
            let changed = self.frame.as_ref().is_none_or(|old| {
                (old.width, old.height, old.format, old.link_format)
                    != (f.width, f.height, f.format, f.link_format)
                    || old.data != f.data
            });
            if changed && shown.is_some() {
                self.stale = true;
            }
            self.frame = Some(f);
        }
        s.shows = shown.is_some() && self.frame.is_some();
        let made = (s.shows, if s.shows { backlight } else { 0 });
        if made != self.made {
            self.made = made;
            self.stale = true;
        }
    }

    /// The screen, made again from the last frame if it changed.
    pub fn screen(&mut self) -> &Screen {
        if self.stale {
            self.stale = false;
            let rgba = match (&self.frame, self.made) {
                (Some(frame), (true, brightness)) => picture(frame, brightness),
                _ => black(),
            };
            self.screen = Screen {
                rgba: Arc::new(rgba),
                generation: self.screen.generation + 1,
            };
        }
        &self.screen
    }
}

/// The backlight's brightness, of [`PWM_FULL`].
fn backlight(ioe: &Pins) -> u16 {
    if !ioe.is_output(BACKLIGHT) {
        return 0;
    }
    let pwm = ioe.pwm(BACKLIGHT_PWM);
    if pwm.enabled {
        pwm.high()
    } else if ioe.driven_high(BACKLIGHT) {
        PWM_FULL
    } else {
        0
    }
}

pub fn format_name(format: PixelFormat) -> String {
    match format {
        PixelFormat::Rgb888 => "RGB888".into(),
        PixelFormat::Rgb666 => "RGB666".into(),
        PixelFormat::Rgb565 => "RGB565".into(),
        PixelFormat::Other(n) => format!("pixel type {n}"),
    }
}

/// The screen showing `frame` on the panel mounted upside down, its colours
/// scaled by `brightness` (of [`PWM_FULL`]).
fn picture(frame: &Frame, brightness: u16) -> Vec<u8> {
    let side = SIDE as usize;
    let mut out = black();
    let scale = |c: u8| (u32::from(c) * u32::from(brightness) / u32::from(PWM_FULL)) as u8;
    for y in 0..frame.height.min(SIDE) {
        for x in 0..frame.width.min(SIDE) {
            let [r, g, b] = frame.pixel(x, y).unwrap_or_default();
            let at = ((side - 1 - y as usize) * side + (side - 1 - x as usize)) * 4;
            out[at..at + 3].copy_from_slice(&[scale(r), scale(g), scale(b)]);
        }
    }
    out
}

/// Writes `screen` as an RGBA PNG at `path`.
pub fn write_png(path: &str, screen: &Screen) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{path}: {e}"))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), SIDE, SIDE);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| format!("{path}: {e}"))?;
    writer
        .write_image_data(&screen.rgba)
        .map_err(|e| format!("{path}: {e}"))?;
    writer.finish().map_err(|e| format!("{path}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::m5ioe1::M5ioe1;
    use esp32p4_rax::devices::dsi::data_type;
    use esp32p4_rax::devices::i2c::I2cDevice;

    fn write(dev: &mut M5ioe1, bytes: &[u8]) {
        dev.start(false);
        for &b in bytes {
            dev.write(b);
        }
        dev.stop();
    }

    fn dcs(panel: &mut St7102, command: u8) {
        panel.write(&DsiPacket {
            virtual_channel: 0,
            data_type: data_type::DCS_SHORT_WRITE_0,
            data: vec![command, 0],
        });
    }

    /// A 480 × 480 RGB565 frame, red at its first pixel, blue at its last.
    fn frame() -> Frame {
        let mut data = vec![0u8; (SIDE * SIDE * 2) as usize];
        data[..2].copy_from_slice(&0xF800u16.to_le_bytes());
        let n = data.len();
        data[n - 2..].copy_from_slice(&0x001Fu16.to_le_bytes());
        Frame {
            number: 1,
            time: 0,
            width: SIDE,
            height: SIDE,
            format: PixelFormat::Rgb565,
            link_format: PixelFormat::Rgb565,
            virtual_channel: 0,
            data,
        }
    }

    fn pixel(screen: &Screen, x: usize, y: usize) -> &[u8] {
        let at = (y * SIDE as usize + x) * 4;
        &screen.rgba[at..at + 4]
    }

    #[test]
    fn a_dark_screen_is_opaque_black() {
        let s = Screen::dark();
        assert_eq!(s.rgba.len(), 480 * 480 * 4);
        assert!(s.rgba.chunks(4).all(|p| p == [0, 0, 0, 0xFF]));
    }

    #[test]
    fn the_screen_shows_the_frame_half_turned_once_all_is_on() {
        let mut ioe = M5ioe1::new();
        let pins = ioe.pins();
        let (mut display, mut panel) = Display::new();
        let mut lines = Vec::new();
        // the supply on, the reset released (open drain), the panel awake
        write(&mut ioe, &[0x13, 0x00, 0x04]);
        write(&mut ioe, &[0x05, 0x00, 0x06]);
        write(&mut ioe, &[0x03, 0x00, 0x06]);
        display.update(&pins, None, Some(61.7), &mut lines);
        dcs(&mut panel, 0x11);
        dcs(&mut panel, 0x29);
        display.update(&pins, Some(frame()), Some(61.7), &mut lines);
        assert_eq!(
            lines,
            [
                "emu: M5IOE1 G10: the LCD's supply on",
                "emu: ST7102: sleep out",
                "emu: ST7102: display on",
                "emu: ST7102: first frame, 480 x 480 RGB565 at 61.7 frames a second"
            ]
        );
        // dark until the backlight is lit
        assert_eq!(display.screen().generation, 0);
        assert!(!display.state().shows);
        // G9 an output with PWM channel 0 at half its duty
        write(&mut ioe, &[0x1B, 0x00, 0x88]);
        write(&mut ioe, &[0x03, 0x00, 0x07]);
        lines.clear();
        display.update(&pins, None, Some(61.7), &mut lines);
        assert!(lines[0].starts_with("emu: M5IOE1 G9: the backlight on"));
        let s = display.state();
        assert!(s.shows);
        assert_eq!(s.describe(), "ST7102 480 x 480, 61.7 fps, backlight 50 %");
        let screen = display.screen().clone();
        assert_eq!(screen.generation, 1);
        // the frame's first pixel at the bottom right, its last at the top left
        assert_eq!(pixel(&screen, 479, 479), [0x7F, 0, 0, 0xFF]);
        assert_eq!(pixel(&screen, 0, 0), [0, 0, 0x7F, 0xFF]);
        assert_eq!(pixel(&screen, 1, 0), [0, 0, 0, 0xFF]);
        // the same frame again changes nothing
        display.update(&pins, Some(frame()), Some(61.7), &mut lines);
        assert_eq!(display.screen().generation, 1);
    }

    #[test]
    fn a_reset_darkens_the_screen_and_puts_the_panel_to_sleep() {
        let mut ioe = M5ioe1::new();
        let pins = ioe.pins();
        let (mut display, mut panel) = Display::new();
        let mut lines = Vec::new();
        // the supply and the backlight on (G10, G9), the reset an input
        write(&mut ioe, &[0x05, 0x00, 0x03]);
        write(&mut ioe, &[0x03, 0x00, 0x03]);
        display.update(&pins, None, Some(60.0), &mut lines);
        dcs(&mut panel, 0x11);
        dcs(&mut panel, 0x29);
        display.update(&pins, Some(frame()), Some(60.0), &mut lines);
        assert!(display.state().shows);
        assert_eq!(display.screen().generation, 1);
        // G11 low
        write(&mut ioe, &[0x03, 0x00, 0x07]);
        lines.clear();
        display.update(&pins, None, Some(60.0), &mut lines);
        assert_eq!(lines, ["emu: M5IOE1 G11: the LCD held in reset"]);
        assert!(!display.state().shows);
        let screen = display.screen();
        assert_eq!(screen.generation, 2);
        assert!(screen.rgba.chunks(4).all(|p| p == [0, 0, 0, 0xFF]));
        // a command sent in reset is not taken; out of reset it is asleep
        dcs(&mut panel, 0x11);
        write(&mut ioe, &[0x03, 0x00, 0x03]);
        display.update(&pins, None, Some(60.0), &mut lines);
        let s = display.state();
        assert!(s.sleeping && !s.display_on);
        // a read is answered in reset too
        write(&mut ioe, &[0x03, 0x00, 0x07]);
        display.update(&pins, None, Some(60.0), &mut lines);
        let read = DsiPacket {
            virtual_channel: 0,
            data_type: data_type::DCS_READ,
            data: vec![0x0A, 0],
        };
        assert_eq!(panel.read(&read), [0]);
    }
}
