//! The NUCLEO-H743ZI2 around its STM32H743: the ST-LINK's 8 MHz on the HSE,
//! the LAN8742A on the Ethernet's MDIO and a router behind it (DHCP, DNS,
//! NAT to the host's sockets; the host is 10.0.2.2), the USB OTG FS port
//! (CN13) with what the board plugs in, its VBUS switch on PD10 (low: on),
//! the three user LEDs (green PB0, yellow PE1, red PB14), the RESET button.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use esp32s3_rax::machine::TICK_HZ;
use esp32s3_rax::net::nat::{Router, RouterConfig};
use nebula_hb_emberone_emu::logs::Logs;
use stm32h7_rax::devices::otg::UsbBus;
use stm32h7_rax::devices::rcc::{RESET_IWDG1, RESET_SOFTWARE};
use stm32h7_rax::machine::{Config, Event, Stm32h7};

use crate::phy::Lan8742;

const HSE_HZ: u32 = 8_000_000;
const BOOT: u32 = 0x0800_0000;
const PS_PER_S: u64 = 1_000_000_000_000;
const PORT_B: usize = 1;
const PORT_D: usize = 3;
const PORT_E: usize = 4;
/// The LEDs: port, pin.
const LEDS: [(usize, u32); 3] = [(PORT_B, 0), (PORT_E, 1), (PORT_B, 14)];
const VBUS_EN: (usize, u32) = (PORT_D, 10);

pub struct Nucleo {
    pub machine: Stm32h7,
    logs: Logs,
    router: Router,
    /// Lit: green, yellow, red.
    pub leds: [bool; 3],
    /// CN13's VBUS is on.
    pub vbus: Arc<AtomicBool>,
    /// What the USB bus says.
    pub bus_notes: Option<Arc<Mutex<Vec<String>>>>,
    /// The network is up: the firmware said so.
    pub network_up: bool,
    /// Print the TCP segments to and from the board.
    pub trace_net: bool,
}

/// What a run of the board gave.
#[derive(Default)]
pub struct Output {
    pub event: Option<Event>,
    pub lines: Vec<String>,
}

impl Nucleo {
    pub fn new(elf: &[u8], bus: Box<dyn UsbBus>, vbus: Arc<AtomicBool>) -> Result<Self, String> {
        let config = Config {
            hse_hz: HSE_HZ,
            uid: *b"NEBULA-CB-01",
            external_ram: Vec::new(),
            qspi_flash: Vec::new(),
            qspi_dual: false,
            boot_address: BOOT,
            seed: 0x5eed_c0b0,
        };
        let machine = Stm32h7::new(config, elf)?;
        {
            let mut p = machine.periph();
            p.eth.phy = Some(Box::new(Lan8742::new()));
            p.otg_fs.bus = Some(bus);
        }
        Ok(Self {
            machine,
            logs: Logs::new(elf)?,
            router: Router::new(RouterConfig::default(), 0),
            leds: [false; 3],
            vbus,
            bus_notes: None,
            network_up: false,
            trace_net: false,
        })
    }

    /// The router's time: ticks of `TICK_HZ`.
    fn ticks(&self) -> u64 {
        (u128::from(self.machine.now()) * u128::from(TICK_HZ) / u128::from(PS_PER_S)) as u64
    }

    /// A system reset with the reset flags `flags`, as the RESET button
    /// (B2) does with [`RESET_PIN`](stm32h7_rax::devices::rcc::RESET_PIN): the
    /// firmware starts again, the memories keep what they hold.
    pub fn reset(&mut self, flags: u32) {
        self.machine.system_reset(flags);
        self.logs.restart();
        self.network_up = false;
    }

    /// Runs `duration` picoseconds of virtual time, then the board.
    pub fn run(&mut self, duration: u64) -> Output {
        let mut out = Output {
            event: self.machine.run_for(duration),
            ..Output::default()
        };
        if let Some(rtt) = self.logs.rtt() {
            let bytes = self.machine.rtt_read(rtt, 0);
            for line in self.logs.decode(&bytes) {
                if line.contains("network up") {
                    self.network_up = true;
                }
                out.lines.push(line);
            }
        }
        match out.event {
            Some(Event::WatchdogReset { pc }) => {
                out.lines
                    .push(format!("emu: watchdog reset (pc {pc:#010x})"));
                self.reset(RESET_IWDG1);
                out.event = None;
            }
            Some(Event::SystemReset { pc }) => {
                out.lines.push(format!("emu: system reset (pc {pc:#010x})"));
                self.reset(RESET_SOFTWARE);
                out.event = None;
            }
            _ => {}
        }
        let now = self.ticks();
        let sent = {
            let mut p = self.machine.periph();
            out.lines
                .extend(p.log.drain(..).map(|l| format!("emu: {l}")));
            out.lines
                .extend(p.otg_fs.notes.drain(..).map(|l| format!("emu: {l}")));
            for (led, &(port, pin)) in self.leds.iter_mut().zip(LEDS.iter()) {
                let g = &p.gpio[port];
                *led = g.mode(pin) == 1 && g.level(pin);
            }
            let g = &p.gpio[VBUS_EN.0];
            let vbus = g.mode(VBUS_EN.1) == 1 && !g.level(VBUS_EN.1);
            if vbus != self.vbus.swap(vbus, Ordering::Relaxed) {
                out.lines
                    .push(format!("emu: VBUS {}", if vbus { "on" } else { "off" }));
            }
            p.eth.outgoing.drain(..).collect::<Vec<_>>()
        };
        if let Some(notes) = &self.bus_notes {
            out.lines
                .extend(notes.lock().unwrap().drain(..).map(|l| format!("emu: {l}")));
        }
        for frame in &sent {
            if self.trace_net
                && let Some(t) = tcp(frame)
            {
                out.lines.push(format!("net: board -> {t}"));
            }
            self.router.input(frame, now);
        }
        self.router.poll(now);
        out.lines
            .extend(self.router.events.drain(..).map(|e| format!("net: {e}")));
        let frames: Vec<Vec<u8>> = self.router.out.drain(..).collect();
        if self.trace_net {
            for t in frames.iter().filter_map(|f| tcp(f)) {
                out.lines.push(format!("net: board <- {t}"));
            }
            let p = self.machine.periph();
            if p.eth.dropped > 0 {
                out.lines
                    .push(format!("net: {} frames dropped by the MAC", p.eth.dropped));
            }
        }
        if !frames.is_empty() {
            self.machine.periph().eth.incoming.extend(frames);
        }
        out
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
