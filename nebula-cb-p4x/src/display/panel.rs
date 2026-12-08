//! The screen: a 2.64" 480 x 480 IPS module on a Sitronix ST7102, on two MIPI DSI lanes, RGB565
//! at a 24 MHz pixel clock. The M5IOE1 switches its supply (G10: its 3.3 V, and the 1.8 V made
//! from it), resets it (G11, open drain, pulled up) and drives its backlight's boost converter
//! (G9's PWM). Its D-PHY takes its 2.5 V from the chip's internal LDO channel 3, which the DSI
//! driver switches on.
//!
//! Its bring-up: the supply on and a reset pulse; on the DSI bus in command mode a software
//! reset; then the video stream, and the controller's set-up in DCS packets sent between its
//! lines, ending with the display on. The panel scans its picture upside down: the frames are
//! turned half a turn on their way to it.

use defmt::warn;
use embassy_time::Timer;
use esp_hal::{
    clock::ll::{MipiDsiPhyPllRefclkConfig, MipiDsiPhyPllRefclkSclk},
    mipi_dsi::{
        Config, DataLanes,
        dbi::{DsiDbi, Error},
        dpi::{ColorFormat, DpiClockSource, DpiConfig, FrameTiming},
    },
};

use crate::ioe::{self, Ioe};

/// The panel's DSI virtual channel.
pub const VIRTUAL_CHANNEL: u8 = 0;
/// The D-PHY's rate on each of its two data lanes, Mbit/s.
const LANE_MBPS: f32 = 700.0;
const PIXEL_CLOCK_MHZ: f32 = 24.0;
/// The controller's set-up goes once the video stream runs; `false` sends it in command mode
/// before the stream starts.
const INIT_IN_VIDEO_MODE: bool = true;
/// The backlight's PWM: frequency, and the duty when lit, of 4095.
const BACKLIGHT_PWM_HZ: u16 = 50_000;
const BACKLIGHT_DUTY: u16 = 4095;

const SWRESET: u8 = 0x01;
const SLPOUT: u8 = 0x11;
const DISPON: u8 = 0x29;
const TEON: u8 = 0x35;
const MADCTL: u8 = 0x36;
const COLMOD: u8 = 0x3A;

/// The controller's set-up after its software reset: command, parameters, milliseconds to wait
/// after it. Most commands are the panel maker's and undocumented.
const INIT: &[(u8, &[u8], u64)] = &[
    // RGB order, 16 bits a pixel
    (MADCTL, &[0x00], 0),
    (COLMOD, &[0x55], 0),
    (0x99, &[0x71, 0x02, 0xA2], 0),
    (0x99, &[0x71, 0x02, 0xA3], 0),
    (0x99, &[0x71, 0x02, 0xA4], 0),
    (0x78, &[0x21], 0),
    (0x79, &[0xCF], 0),
    (0xB0, &[0x22, 0x43, 0x1E, 0x43, 0x2F, 0x57, 0x57], 0),
    (0xB7, &[0x7D, 0x7D], 0),
    (0xBF, &[0x7A, 0x7A], 0),
    (
        0xC8,
        &[
            0x00, 0x00, 0x13, 0x23, 0x3E, 0x00, 0x6A, 0x03, 0xB0, 0x06, 0x11, 0x0F, 0x07, 0x85,
            0x03, 0x21, 0xD5, 0x01, 0x18, 0x00, 0x22, 0x56, 0x0F, 0x98, 0x0A, 0x32, 0xF8, 0x0D,
            0x48, 0x0F, 0xF3, 0x80, 0x0F, 0xAC, 0xC1, 0x03, 0xC4,
        ],
        0,
    ),
    (
        0xC9,
        &[
            0x00, 0x00, 0x13, 0x23, 0x3E, 0x00, 0x6A, 0x03, 0xB0, 0x06, 0x11, 0x0F, 0x07, 0x85,
            0x03, 0x21, 0xD5, 0x01, 0x18, 0x00, 0x22, 0x56, 0x0F, 0x98, 0x0A, 0x32, 0xF8, 0x0D,
            0x48, 0x0F, 0xF3, 0x80, 0x0F, 0xAC, 0xC1, 0x03, 0xC4,
        ],
        0,
    ),
    (0xD7, &[0x10, 0x0C, 0x02, 0x19, 0x40, 0x40], 0),
    (
        0xA3,
        &[
            0x40, 0x03, 0x80, 0xCF, 0x44, 0x00, 0x00, 0x00, 0x02, 0x05, 0x6F, 0x6F, 0x00, 0x1A,
            0x00, 0x45, 0x05, 0x00, 0x00, 0x00, 0x00, 0x46, 0x00, 0x00, 0x02, 0x20, 0x52, 0x00,
            0x05, 0x00, 0x00, 0xFF,
        ],
        0,
    ),
    (
        0xA6,
        &[
            0x02, 0x00, 0x24, 0x55, 0x35, 0x00, 0x38, 0x00, 0x97, 0x97, 0x00, 0x24, 0x55, 0x36,
            0x00, 0x37, 0x00, 0x97, 0x97, 0x02, 0xAC, 0x51, 0x3A, 0x00, 0x00, 0x00, 0x97, 0x97,
            0x00, 0xAC, 0x21, 0x00, 0x0B, 0x00, 0x00, 0x97, 0x97, 0x00, 0x00, 0x06, 0x00, 0x00,
            0x00, 0x00,
        ],
        0,
    ),
    (
        0xA7,
        &[
            0x19, 0x19, 0x00, 0x64, 0x40, 0x07, 0x16, 0x40, 0x00, 0x04, 0x03, 0x97, 0x97, 0x00,
            0x64, 0x40, 0x25, 0x34, 0x00, 0x00, 0x02, 0x01, 0x97, 0x97, 0x00, 0x64, 0x40, 0x4B,
            0x5A, 0x00, 0x00, 0x02, 0x01, 0x97, 0x97, 0x00, 0x24, 0x40, 0x69, 0x78, 0x00, 0x00,
            0x00, 0x00, 0x97, 0x97, 0x00, 0x44,
        ],
        0,
    ),
    (
        0xAC,
        &[
            0x11, 0x08, 0x13, 0x0A, 0x18, 0x1A, 0x1B, 0x00, 0x06, 0x03, 0x19, 0x1B, 0x1B, 0x1B,
            0x18, 0x1B, 0x10, 0x09, 0x12, 0x0B, 0x18, 0x1A, 0x1B, 0x02, 0x06, 0x01, 0x19, 0x1B,
            0x1B, 0x1B, 0x18, 0x1B, 0xFF, 0x67, 0xFF, 0x67, 0x00,
        ],
        0,
    ),
    (0xAD, &[0xCC, 0x40, 0x46, 0x11, 0x04, 0x6F, 0x6F], 0),
    (
        0xE8,
        &[
            0x30, 0x07, 0x00, 0xB3, 0xB3, 0x9C, 0x00, 0xE2, 0x04, 0x00, 0x00, 0x00, 0x00, 0xEF,
        ],
        0,
    ),
    (0x75, &[0x03, 0x04], 0),
    (
        0xE7,
        &[
            0x8B, 0x3C, 0x00, 0x0C, 0xF0, 0x5D, 0x00, 0x5D, 0x00, 0x5D, 0x00, 0x5D, 0x00, 0xFF,
            0x00, 0x08, 0x7B, 0x00, 0x00, 0xC8, 0x6A, 0x5A, 0x08, 0x1A, 0x3C, 0x00, 0x71, 0x01,
            0x8C, 0x01, 0x7F, 0xF0, 0x22,
        ],
        0,
    ),
    (
        0xE9,
        &[0x3C, 0x7F, 0x08, 0x07, 0x1A, 0x7A, 0x22, 0x1A, 0x33],
        0,
    ),
    // its charge pumps settle for 120 ms after the sleep out
    (SLPOUT, &[], 120),
    (MADCTL, &[0x03], 0),
    (DISPON, &[], 20),
    (TEON, &[0x00], 0),
    (DISPON, &[], 0),
    (DISPON, &[], 20),
];

/// The DSI bus: two lanes, the D-PHY's PLL on the crystal, the clock lane in low power between
/// transmissions.
pub fn dsi_config() -> Config {
    Config::default()
        .with_num_data_lanes(DataLanes::_2)
        .with_lane_bit_rate_mbps(LANE_MBPS)
        .with_phy_pll_refclk(MipiDsiPhyPllRefclkConfig::new(
            MipiDsiPhyPllRefclkSclk::Xtal,
            0,
        ))
        .with_force_clock_lane_hs(false)
}

/// The video stream: 480 x 480 RGB565 at 24 MHz from the 240 MHz PLL, about 62 frames a
/// second.
pub fn dpi_config() -> DpiConfig {
    DpiConfig {
        virtual_channel: VIRTUAL_CHANNEL,
        pixel_clock_mhz: PIXEL_CLOCK_MHZ,
        dpi_clk_src: DpiClockSource::PllF240m,
        in_color_format: ColorFormat::Rgb565,
        out_color_format: ColorFormat::Rgb565,
        timing: FrameTiming {
            h_active: 480,
            hsw: 2,
            hbp: 40,
            hfp: 40,
            v_active: 480,
            vsw: 4,
            vbp: 8,
            vfp: 200,
        },
    }
}

pub struct Panel {
    ioe: Ioe<'static>,
}

impl Panel {
    /// Switches the panel's supply on, then resets it: low 100 ms, released, 120 ms for its
    /// charge pumps and oscillator.
    pub async fn new(mut ioe: Ioe<'static>) -> Self {
        if let Err(e) = ioe.output(ioe::LCD_POWER, true).await {
            warn!(
                "display: M5IOE1: the screen's supply not switched on: {}",
                e
            );
        }
        if let Err(e) = ioe.open_drain(ioe::LCD_RESET, false).await {
            warn!("display: M5IOE1: the screen's reset not driven: {}", e);
        }
        Timer::after_millis(100).await;
        if let Err(e) = ioe.open_drain(ioe::LCD_RESET, true).await {
            warn!("display: M5IOE1: the screen's reset not released: {}", e);
        }
        Timer::after_millis(120).await;
        Self { ioe }
    }

    /// In command mode: the controller's software reset, and its set-up if it goes before the
    /// video stream.
    pub async fn reset(&mut self, dbi: &mut DsiDbi<'_, '_>) -> Result<(), Error> {
        dbi.write_cmd(SWRESET, &[])?;
        Timer::after_millis(120).await;
        if !INIT_IN_VIDEO_MODE {
            for &(command, parameters, wait_ms) in INIT {
                dbi.write_cmd(command, parameters)?;
                Timer::after_millis(wait_ms).await;
            }
        }
        Ok(())
    }

    /// With the video stream running: the controller's set-up, if it goes then.
    pub async fn init(&mut self) {
        if INIT_IN_VIDEO_MODE {
            for &(command, parameters, wait_ms) in INIT {
                dcs_write(command, parameters);
                Timer::after_millis(wait_ms).await;
            }
        }
    }

    /// Lights the backlight, or turns it off.
    pub async fn backlight(&mut self, on: bool) {
        let duty = if on { BACKLIGHT_DUTY } else { 0 };
        if let Err(e) = self
            .ioe
            .pwm(
                ioe::LCD_BACKLIGHT_PWM,
                ioe::LCD_BACKLIGHT,
                BACKLIGHT_PWM_HZ,
                duty,
                on,
            )
            .await
        {
            warn!("display: M5IOE1: the backlight not set: {}", e);
        }
    }
}

/// Queues a DCS write on the DSI host's generic interface, as its command mode set up does: in
/// low power, between the video stream's lines while it runs. A command with no parameter or
/// one goes in a short packet, a longer one in a long packet.
fn dcs_write(command: u8, parameters: &[u8]) {
    const SHORT_WRITE_0: u8 = 0x05;
    const SHORT_WRITE_1: u8 = 0x15;
    const LONG_WRITE: u8 = 0x39;
    // SAFETY: the generic packet interface, which the video stream leaves alone; only this
    // thread writes to it once the stream runs
    let host = unsafe { &*esp32p4::MIPI_DSI_HOST::ptr() };
    let (kind, low, high) = match parameters {
        [] => (SHORT_WRITE_0, command, 0),
        [parameter] => (SHORT_WRITE_1, command, *parameter),
        _ => {
            // the payload, the command first, in little-endian words
            let mut word = 0u32;
            let mut bytes = 0;
            for byte in core::iter::once(command).chain(parameters.iter().copied()) {
                word |= u32::from(byte) << (8 * bytes);
                bytes += 1;
                if bytes == 4 {
                    while host.cmd_pkt_status().read().gen_pld_w_full().bit_is_set() {}
                    host.gen_pld_data().write(|w| unsafe { w.bits(word) });
                    (word, bytes) = (0, 0);
                }
            }
            if bytes > 0 {
                while host.cmd_pkt_status().read().gen_pld_w_full().bit_is_set() {}
                host.gen_pld_data().write(|w| unsafe { w.bits(word) });
            }
            let [low, high] = (parameters.len() as u16 + 1).to_le_bytes();
            (LONG_WRITE, low, high)
        }
    };
    while host.cmd_pkt_status().read().gen_cmd_full().bit_is_set() {}
    host.gen_hdr().write(|w| unsafe {
        w.gen_vc().bits(VIRTUAL_CHANNEL);
        w.gen_dt().bits(kind);
        w.gen_wc_lsbyte().bits(low);
        w.gen_wc_msbyte().bits(high)
    });
}
