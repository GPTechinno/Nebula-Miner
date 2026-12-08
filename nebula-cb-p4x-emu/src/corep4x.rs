//! The M5Stack CoreP4X around its ESP32-P4: the log out of UART0 (TX on
//! GPIO37), plain text and defmt frames between markers, decoded with the
//! table of the firmware's ELF; the internal I2C bus (I2C1, SDA GPIO11, SCL
//! GPIO9) with the M5IOE1 I/O expander at 0x4F (its G12 switches the 3.3 V
//! rail the Ethernet PHY is on, its G4 the USB-C host port's 5 V) and the
//! PM1 power manager at 0x6E; the IP101GRI Ethernet PHY at MDIO address 1
//! (RMII, out of reset while GPIO52 is high) and a router behind it (DHCP,
//! DNS, NAT to the host's sockets; the host is 10.0.2.2); the 480 × 480
//! screen, an ST7102 panel on the MIPI DSI link (see [`crate::display`]);
//! 32 MB of PSRAM in the chip's package; the RESET button; the USB-C host
//! port on the full-speed OTG, its 5 V from the M5IOE1's G4, with what the
//! board plugs into it (see [`crate::usb`]).

use std::net::Ipv4Addr;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use emu_net::TICK_HZ;
use emu_net::nat::{Router, RouterConfig};
use esp32p4_rax::devices::i2c::Registers;
use esp32p4_rax::devices::usb_serial_jtag::{Chunk, Frames};
use esp32p4_rax::{Config, Esp32p4, Event};
use nebula_hb_emberone_emu::logs::Logs;
use nebula_usb_hub::Bus;

use crate::display::{Display, DisplayState, Screen};
use crate::m5ioe1::{self, M5ioe1, Pins};
use crate::phy::Ip101;
use crate::usb::OnUsbC;

const PS_PER_S: u64 = 1_000_000_000_000;
/// The PSRAM in the ESP32-P4X's package, bytes.
const PSRAM_SIZE: usize = 32 << 20;
/// The internal I2C bus.
const I2C_INTERNAL: usize = 1;
const PM1_ADDRESS: u8 = 0x6E;
/// The M5IOE1's pins that switch the rails.
const RAIL_3V3: u8 = 12;
const USB_C_5V: u8 = 4;
/// The PHY's RESET_N.
const PHY_RESET: u32 = 52;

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

/// The Ethernet's counts: frames the MAC sent, frames it received, frames
/// it dropped (no receive descriptor free).
#[derive(Clone, Copy, Debug, Default)]
pub struct Traffic {
    pub sent: u64,
    pub received: u64,
    pub dropped: u64,
}

/// The USB host's state: the OTG in host mode, its port enabled (a device
/// on it, reset), its frames and transactions.
#[derive(Clone, Copy, Debug, Default)]
pub struct UsbState {
    pub host: bool,
    pub enabled: bool,
    pub frames: u64,
    pub transactions: u64,
    pub naks: u64,
}

pub struct CoreP4x {
    pub chip: Esp32p4,
    log: UartLog,
    /// The screen, its supply, reset and backlight on the M5IOE1.
    display: Display,
    /// The M5IOE1's pins.
    ioe: Pins,
    /// The shared 3.3 V rail is on (the M5IOE1's G12).
    pub rail_3v3: bool,
    /// The USB-C host port's 5 V is on (the M5IOE1's G4).
    pub usb_c_5v: Arc<AtomicBool>,
    /// The PHY runs: powered and out of reset. Its link is up then.
    pub link: Arc<AtomicBool>,
    router: Router,
    /// The address the router leased to the firmware.
    pub ip: Option<Ipv4Addr>,
    /// The network is up: the firmware said so.
    pub network_up: bool,
    /// Print the TCP segments to and from the board.
    pub trace_net: bool,
    /// The MAC's dropped frames already reported.
    dropped: u64,
    /// List the first access to each register the SoC does not model.
    pub unmodelled: bool,
    /// The registers outside the SoC's models the firmware accessed.
    pub unmodelled_registers: u64,
    /// The exceptions already reported.
    exceptions: u64,
    /// The full-speed OTG drives the USB-C port's PHY.
    pub usb_c_routed: Arc<AtomicBool>,
    /// What the hub on the USB-C port says.
    pub hub_notes: Option<Arc<Mutex<Vec<String>>>>,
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
        let mut config = Config::new(rom);
        config.psram_size = PSRAM_SIZE;
        let chip = Esp32p4::new(config, elf)?;
        let ioe = M5ioe1::new();
        let pins = ioe.pins();
        let link = Arc::new(AtomicBool::new(false));
        let (display, panel) = Display::new();
        {
            let mut p = chip.periph();
            p.i2c[I2C_INTERNAL].attach(m5ioe1::ADDRESS, Box::new(ioe));
            p.i2c[I2C_INTERNAL].attach(PM1_ADDRESS, Box::new(Registers::new()));
            p.emac.phy = Some(Box::new(Ip101::new(link.clone())));
            p.dsi.attach(Box::new(panel));
        }
        Ok(Self {
            chip,
            log: UartLog::new(elf)?,
            display,
            ioe: pins,
            rail_3v3: false,
            usb_c_5v: Arc::new(AtomicBool::new(false)),
            link,
            router: Router::new(RouterConfig::default(), 0),
            ip: None,
            network_up: false,
            trace_net: false,
            dropped: 0,
            unmodelled: false,
            unmodelled_registers: 0,
            exceptions: 0,
            usb_c_routed: Arc::new(AtomicBool::new(false)),
            hub_notes: None,
        })
    }

    /// Plugs `bus` into the USB-C host port: a hub and the boards on its
    /// ports, or one board, powered by the port's 5 V (`usb_c_5v`).
    pub fn plug_usb_c(&mut self, bus: Box<dyn Bus>) {
        let port = OnUsbC {
            bus,
            routed: self.usb_c_routed.clone(),
        };
        self.chip.periph().otg_fs.attach(Box::new(port));
    }

    /// The USB host's state.
    pub fn usb(&self) -> UsbState {
        let p = self.chip.periph();
        UsbState {
            host: p.otg_fs.host_mode(),
            enabled: p.otg_fs.port_enabled(),
            frames: p.otg_fs.frames,
            transactions: p.otg_fs.transactions,
            naks: p.otg_fs.naks,
        }
    }

    /// Virtual time, ps.
    pub fn now(&self) -> u64 {
        self.chip.now()
    }

    /// The router's time: ticks of `TICK_HZ`.
    fn ticks(&self) -> u64 {
        (u128::from(self.chip.now()) * u128::from(TICK_HZ) / u128::from(PS_PER_S)) as u64
    }

    /// The screen as the device shows it, made again from the last frame
    /// if it changed.
    pub fn screen(&mut self) -> &Screen {
        self.display.screen()
    }

    /// The screen's state.
    pub fn display(&self) -> DisplayState {
        self.display.state()
    }

    /// The DSI link: the frames it sent, their underruns, its data lanes and
    /// their bit rate.
    pub fn dsi(&self) -> (u64, u64, u32, Option<u64>) {
        let p = self.chip.periph();
        (
            p.dsi.frames,
            p.dsi.underruns,
            p.dsi.lanes(),
            p.dsi.lane_bit_rate(),
        )
    }

    /// The Ethernet's counts.
    pub fn traffic(&self) -> Traffic {
        let p = self.chip.periph();
        Traffic {
            sent: p.emac.sent,
            received: p.emac.received,
            dropped: p.emac.dropped,
        }
    }

    /// The RESET button: the chip starts again, the flash keeps the
    /// firmware; the rest of the board keeps its state. The network forgets
    /// the board's connections, their host sockets closed: the firmware
    /// connects again from the local ports it used before, which a
    /// connection still open there would swallow.
    pub fn reset(&mut self) {
        self.chip.reset();
        self.log.restart();
        self.exceptions = self.chip.exception_count;
        self.network_up = false;
        self.router = Router::new(RouterConfig::default(), self.ticks());
        self.ip = None;
    }

    /// Runs `duration` picoseconds of virtual time, then the board.
    pub fn run(&mut self, duration: u64) -> Output {
        let mut out = Output {
            event: self.chip.run_for(duration),
            ..Output::default()
        };
        let (uart, unmodelled, sent, reset_released, frame, frame_rate) = {
            let mut p = self.chip.periph();
            (
                p.uart[0].take_output(),
                p.take_log(),
                p.emac.take_tx_frames(),
                p.gpio.level(PHY_RESET),
                p.dsi.take_frame(),
                p.dsi.frame_rate(),
            )
        };
        for line in self.log.feed(&uart) {
            if line.contains("network up") {
                self.network_up = true;
            }
            out.lines.push(line);
        }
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
        self.rails(&mut out.lines);
        let link = self.rail_3v3 && reset_released;
        if link != self.link.swap(link, Ordering::Relaxed) {
            out.lines.push(
                if link {
                    "emu: IP101GRI powered and out of reset, its link up"
                } else if self.rail_3v3 {
                    "emu: IP101GRI held in reset, its link down"
                } else {
                    "emu: IP101GRI unpowered, its link down"
                }
                .into(),
            );
        }
        self.network(sent, link, &mut out.lines);
        self.display
            .update(&self.ioe, frame, frame_rate, &mut out.lines);
        self.usb_c(&mut out.lines);
        out
    }

    /// The USB-C host port: its 5 V to the OTG's port, the PHY the OTG
    /// drives, what the OTG and the hub say.
    fn usb_c(&mut self, lines: &mut Vec<String>) {
        let mut p = self.chip.periph();
        p.otg_fs.set_vbus(self.usb_c_5v.load(Ordering::Relaxed));
        let routed = p.otg_fs_on_first_phy();
        if routed != self.usb_c_routed.swap(routed, Ordering::Relaxed) {
            lines.push(
                if routed {
                    "emu: the full-speed OTG on the USB-C port's PHY (GPIO24, GPIO25)"
                } else {
                    "emu: the full-speed OTG off the USB-C port's PHY"
                }
                .into(),
            );
        }
        lines.extend(
            p.otg_fs
                .take_notes()
                .into_iter()
                .map(|n| format!("emu: {n}")),
        );
        drop(p);
        if let Some(notes) = &self.hub_notes {
            lines.extend(notes.lock().unwrap().drain(..).map(|n| format!("emu: {n}")));
        }
    }

    /// The rails the M5IOE1 switches, a line for each change.
    fn rails(&mut self, lines: &mut Vec<String>) {
        let on_off = |on: bool| if on { "on" } else { "off" };
        let rail = self.ioe.driven_high(RAIL_3V3);
        if rail != self.rail_3v3 {
            self.rail_3v3 = rail;
            lines.push(format!("emu: M5IOE1 G12: the 3.3 V rail {}", on_off(rail)));
        }
        let usb = self.ioe.driven_high(USB_C_5V);
        if usb != self.usb_c_5v.swap(usb, Ordering::Relaxed) {
            lines.push(format!(
                "emu: M5IOE1 G4: the USB-C host port's 5 V {}",
                on_off(usb)
            ));
        }
    }

    /// The frames the MAC `sent` to the router, the router's to the MAC,
    /// while the `link` is up; the router's events.
    fn network(&mut self, sent: Vec<Vec<u8>>, link: bool, lines: &mut Vec<String>) {
        let now = self.ticks();
        if link {
            for frame in &sent {
                if self.trace_net
                    && let Some(t) = tcp(frame)
                {
                    lines.push(format!("net: board -> {t}"));
                }
                self.router.input(frame, now);
            }
        }
        self.router.poll(now);
        lines.extend(self.router.events.drain(..).map(|e| format!("net: {e}")));
        if self.ip.is_none() {
            self.ip = self.router.guest_ip();
        }
        let frames: Vec<Vec<u8>> = self.router.out.drain(..).collect();
        if !link {
            return;
        }
        if self.trace_net {
            for t in frames.iter().filter_map(|f| tcp(f)) {
                lines.push(format!("net: board <- {t}"));
            }
            let dropped = self.chip.periph().emac.dropped;
            if dropped > self.dropped {
                lines.push(format!(
                    "net: {} frames dropped by the MAC",
                    dropped - self.dropped
                ));
                self.dropped = dropped;
            }
        }
        if !frames.is_empty() {
            let mut p = self.chip.periph();
            for frame in frames {
                p.emac.receive(frame);
            }
        }
    }
}

/// A TCP segment of an Ethernet frame, in short.
fn tcp(frame: &[u8]) -> Option<String> {
    if frame.len() < 54 || frame[12..14] != [0x08, 0x00] || frame[23] != 6 {
        return None;
    }
    let ihl = usize::from(frame[14] & 0xF) * 4;
    let t = &frame[14 + ihl..];
    let port = |i: usize| u16::from_be_bytes([t[i], t[i + 1]]);
    let flags = t[13];
    let names: Vec<&str> = [
        (0x02, "SYN"),
        (0x10, "ACK"),
        (0x01, "FIN"),
        (0x04, "RST"),
        (0x08, "PSH"),
    ]
    .iter()
    .filter(|(b, _)| flags & b != 0)
    .map(|(_, n)| *n)
    .collect();
    let total = usize::from(u16::from_be_bytes([frame[16], frame[17]]));
    let data = total.saturating_sub(ihl + usize::from(t[12] >> 4) * 4);
    Some(format!(
        "{}.{}.{}.{}:{} > {}.{}.{}.{}:{} {} {} bytes, csum {:02x}{:02x}",
        frame[26],
        frame[27],
        frame[28],
        frame[29],
        port(0),
        frame[30],
        frame[31],
        frame[32],
        frame[33],
        port(2),
        names.join("|"),
        data,
        t[16],
        t[17]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tcp_segment_in_short() {
        let mut frame = vec![0u8; 54];
        frame[12..14].copy_from_slice(&[0x08, 0x00]);
        frame[14] = 0x45;
        frame[16..18].copy_from_slice(&40u16.to_be_bytes());
        frame[23] = 6;
        frame[26..30].copy_from_slice(&[10, 0, 2, 15]);
        frame[30..34].copy_from_slice(&[10, 0, 2, 2]);
        frame[34..36].copy_from_slice(&49152u16.to_be_bytes());
        frame[36..38].copy_from_slice(&3333u16.to_be_bytes());
        frame[46] = 5 << 4;
        frame[47] = 0x02;
        assert_eq!(
            tcp(&frame).as_deref(),
            Some("10.0.2.15:49152 > 10.0.2.2:3333 SYN 0 bytes, csum 0000")
        );
        frame[23] = 17;
        assert_eq!(tcp(&frame), None);
    }
}
