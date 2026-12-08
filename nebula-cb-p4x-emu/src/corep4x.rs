//! The M5Stack CoreP4X around its ESP32-P4: the log out of UART0 (TX on
//! GPIO37), plain text and defmt frames between markers, decoded with the
//! table of the firmware's ELF; the 480 × 480 screen; the RESET button.
//!
//! The rest of the board has its place here, not emulated yet: the internal
//! I2C bus (I2C1, SDA GPIO11, SCL GPIO9) with the M5IOE1 I/O expander at 0x4F
//! (its G12 switches the 3.3 V rail the Ethernet PHY is on, its G4 the USB-C
//! host port's 5 V) and the PM1 power manager at 0x6E; the IP101GRI Ethernet
//! PHY at MDIO address 1 (RMII, out of reset by GPIO52) and a router behind
//! it; the USB-C host port (the full-speed OTG) with a hub and the
//! hashboards; the MIPI DSI display.

use std::sync::Arc;

use esp32p4_rax::devices::usb_serial_jtag::{Chunk, Frames};
use esp32p4_rax::{Config, Esp32p4, Event};
use nebula_hb_emberone_emu::logs::Logs;

/// The display's side, pixels.
pub const SCREEN_SIDE: u32 = 480;

/// What the display shows, RGBA row by row, and how many times it changed.
#[derive(Clone)]
pub struct Screen {
    pub rgba: Arc<Vec<u8>>,
    pub generation: u64,
}

impl Screen {
    /// A display that shows nothing: its backlight off.
    fn dark() -> Self {
        let pixels = (SCREEN_SIDE * SCREEN_SIDE) as usize;
        Self {
            rgba: Arc::new([0, 0, 0, 0xFF].repeat(pixels)),
            generation: 0,
        }
    }
}

/// UART0's byte stream, made lines: plain text up to its line feeds, defmt
/// frames decoded.
struct UartLog {
    frames: Frames,
    defmt: Logs,
    text: Vec<u8>,
}

impl UartLog {
    fn new(elf: &[u8]) -> Result<Self, String> {
        Ok(Self {
            frames: Frames::default(),
            defmt: Logs::new(elf)?,
            text: Vec::new(),
        })
    }

    /// Forgets what is left of a line or a frame: the firmware starts again.
    fn restart(&mut self) {
        self.frames = Frames::default();
        self.defmt.restart();
        self.text.clear();
    }

    fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for chunk in self.frames.feed(bytes) {
            match chunk {
                Chunk::Text(text) => {
                    for b in text {
                        if b == b'\n' {
                            let line = String::from_utf8_lossy(&self.text);
                            lines.push(line.trim_end_matches('\r').to_string());
                            self.text.clear();
                        } else {
                            self.text.push(b);
                        }
                    }
                }
                Chunk::Defmt(frame) => lines.extend(self.defmt.decode(&frame)),
            }
        }
        lines
    }
}

pub struct CoreP4x {
    pub chip: Esp32p4,
    log: UartLog,
    pub screen: Screen,
    /// List the first access to each register the SoC does not model.
    pub unmodelled: bool,
    /// The registers outside the SoC's models the firmware accessed.
    pub unmodelled_registers: u64,
    /// The exceptions already reported.
    exceptions: u64,
    // TODO(ethernet): the router behind the PHY (emu-net's `nat::Router`,
    // the host 10.0.2.2), its time in ticks of `emu_net::TICK_HZ`.
    // TODO(usb host): the USB-C port's 5 V, from the M5IOE1's G4, shared with
    // the hub or the board on the port.
}

/// What a run of the board gave.
#[derive(Default)]
pub struct Output {
    pub event: Option<Event>,
    pub lines: Vec<String>,
}

impl CoreP4x {
    /// The board with `elf` flashed, the chip's ROM `rom`.
    pub fn new(rom: Vec<u8>, elf: &[u8]) -> Result<Self, String> {
        let chip = Esp32p4::new(Config::new(rom), elf)?;
        // TODO(i2c): the devices on I2C1, once the SoC has its I2C master:
        // the M5IOE1 at 0x4F (registers in pairs, little endian, a bit for
        // each of its pins G1 to G14: mode 0x03, output 0x05, drive 0x13)
        // and the PM1 at 0x6E.
        // TODO(ethernet): the IP101GRI at MDIO address 1 on the EMAC, its
        // link up while the M5IOE1's G12 powers it and GPIO52 holds it out of
        // reset.
        // TODO(usb host): a hub (or one hashboard) on the full-speed OTG's
        // root port, the USB-C port of the board.
        // TODO(display): the DSI host's frames into `screen`.
        Ok(Self {
            chip,
            log: UartLog::new(elf)?,
            screen: Screen::dark(),
            unmodelled: false,
            unmodelled_registers: 0,
            exceptions: 0,
        })
    }

    /// Virtual time, ps.
    pub fn now(&self) -> u64 {
        self.chip.now()
    }

    /// The RESET button: the chip starts again, the flash keeps the
    /// firmware.
    pub fn reset(&mut self) {
        self.chip.reset();
        self.log.restart();
        self.exceptions = self.chip.exception_count;
    }

    /// Runs `duration` picoseconds of virtual time, then the board.
    pub fn run(&mut self, duration: u64) -> Output {
        let mut out = Output {
            event: self.chip.run_for(duration),
            ..Output::default()
        };
        let (uart, unmodelled) = {
            let mut p = self.chip.periph();
            (p.uart[0].take_output(), p.take_log())
        };
        out.lines.extend(self.log.feed(&uart));
        self.unmodelled_registers += unmodelled.len() as u64;
        if self.unmodelled {
            for a in unmodelled {
                out.lines.push(match a.write {
                    Some(v) => format!(
                        "emu: unmodelled register {:#010x} written {v:#010x} (pc {:#010x})",
                        a.address, a.pc
                    ),
                    None => format!(
                        "emu: unmodelled register {:#010x} read (pc {:#010x})",
                        a.address, a.pc
                    ),
                });
            }
        }
        let taken = self.chip.exception_count - self.exceptions;
        if taken > 0 {
            self.exceptions = self.chip.exception_count;
            let kept = &self.chip.exceptions;
            let shown = (taken as usize).min(kept.len());
            if taken as usize > shown {
                out.lines.push(format!(
                    "emu: {} exceptions not shown",
                    taken as usize - shown
                ));
            }
            for e in &kept[kept.len() - shown..] {
                out.lines.push(format!(
                    "emu: exception {} at pc {:#010x}, mtval {:#010x}",
                    e.cause, e.pc, e.tval
                ));
            }
        }
        // TODO(i2c): the M5IOE1's outputs, the rails they switch (the PHY's
        // 3.3 V, the USB-C port's 5 V), logged when they change.
        // TODO(ethernet): the EMAC's frames to the router, the router's to the
        // EMAC, the router's events as `net:` lines.
        // TODO(usb host): what the bus says, as `emu:` lines.
        // TODO(display): a new frame from the DSI host bumps
        // `screen.generation`.
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dark_screen_is_opaque_black() {
        let s = Screen::dark();
        assert_eq!(s.rgba.len(), 480 * 480 * 4);
        assert!(s.rgba.chunks(4).all(|p| p == [0, 0, 0, 0xFF]));
    }
}
