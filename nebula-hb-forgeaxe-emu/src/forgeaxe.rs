//! The Forge Axe around its RP2350B: four BM1370 in parallel on UART1
//! (GPIO4 to the chain, GPIO5 from it), their reset on GPIO32 (active low);
//! a TPS53647 at 0x71 supplying them, enabled by GPIO33, its VR_RDY on
//! GPIO30; the SLG46826 at 0x08, which keeps the regulator off without a
//! heartbeat; TMP102s at 0x48 (hashboard) and 0x49 (PSU), a TMP464 at 0x4A
//! reading the four dies once their diode is routed out (register 0x54 = 2);
//! an EMC2302 at 0x2E and its two fans; the boards' EEPROMs at 0x57, 0x0B,
//! 0x50 and 0x51; all on I2C1 (GPIO2 and 3). Status LEDs on GPIO6 to 9, lit
//! low, and a ring of 16 WS2812 on GPIO45.
//!
//! The chips' power heats the board and the dies toward a steady
//! temperature that the fans' airflow lowers.

use nebula_emu_common::{
    bm13xx::{Chain, Model},
    devices::{Emc2302, Regulator, Shared},
    ws2812::Ws2812,
};
use rp2350_rax::{Config, Event, Rp2350, Variant, devices::Peripherals};
use tmp464::{
    Channel,
    model::{DiodeFault, Tmp464},
};

use crate::devices::{Eeprom, Slg46826, Tmp102, forge_record};

/// The TMP464's remote channels, one per chip's diode.
const DIODES: [Channel; ASIC_CNT] = [
    Channel::Remote1,
    Channel::Remote2,
    Channel::Remote3,
    Channel::Remote4,
];

pub const ASIC_CNT: usize = 4;

const PIN_LED_GREEN1: u32 = 6;
const PIN_LED_RED1: u32 = 7;
const PIN_LED_GREEN2: u32 = 8;
const PIN_LED_RED2: u32 = 9;
const PIN_VR_RDY: usize = 30;
const PIN_HB_RST: u32 = 32;
const PIN_PWR_EN: u32 = 33;
const PIN_RING: u32 = 45;
const ASIC_UART: usize = 1;
const BOARD_I2C: usize = 1;

/// The supply at which the chips work, V.
const MIN_VCORE: f64 = 0.3;
/// The supervisor turns the regulator off this long after the last
/// heartbeat, ps.
const HEARTBEAT_TIMEOUT: u64 = 10 * PS_PER_S as u64;
/// Without a write from the host this long after power-up, the fan
/// controller drives the fans at full speed, ps.
const FAN_WATCHDOG: u64 = 4 * PS_PER_S as u64;
pub const FAN_MAX_RPM: f64 = 6000.0;
/// Below this drive the fans stall.
const FAN_MIN_DRIVE: f64 = 0.1;

const AMBIENT: f64 = 25.0;
/// °C per W at steady state with no airflow scaling: the board over the
/// ambient, a die over the board; and the time constants, s.
const BOARD_K_PER_W: f64 = 0.18;
const DIE_K_PER_W: f64 = 0.5;
const PSU_K_PER_W: f64 = 0.1;
const BOARD_TAU_S: f64 = 30.0;
const DIE_TAU_S: f64 = 5.0;
/// Each die's offset from the others, °C.
const DIE_SPREAD: [f64; ASIC_CNT] = [0.0, 1.5, 3.0, 1.0];
const PS_PER_S: f64 = 1e12;

/// The chips' analog mux register, and the setting that routes their
/// thermal diode out.
const ANALOG_MUX: u8 = 0x54;
const DIODE_ROUTED: u32 = 2;

/// The status LEDs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Leds {
    pub green1: bool,
    pub red1: bool,
    pub green2: bool,
    pub red2: bool,
}

pub struct ForgeAxe {
    pub chip: Rp2350,
    pub chain: Chain,
    pub tps: Shared<Regulator>,
    pub tmp_hb: Shared<Tmp102>,
    pub tmp_psu: Shared<Tmp102>,
    pub tmp464: Shared<Tmp464>,
    pub fans: Shared<Emc2302>,
    pub slg: Shared<Slg46826>,
    board_temp: f64,
    die_temp: [f64; ASIC_CNT],
    psu_temp: f64,
    /// When the supervisor last saw a heartbeat, ps.
    last_beat: Option<u64>,
    /// When the line from the chain is free for its next byte, ps.
    line_free: u64,
    last: u64,
    /// The TMP464's time, ns.
    devices_ns: u64,
    /// Keep the traffic of the chain's serial line in [`ForgeAxe::trace`].
    pub trace_uart: bool,
    /// Lines of trace since the last take.
    pub trace: Vec<String>,
    ring: Ws2812,
    leds: Leds,
}

impl ForgeAxe {
    /// The board with `elf` in its flash; `chip_id` is its RP2350's OTP
    /// chip ID (the firmware's serial number).
    pub fn new(elf: &[u8], chip_id: u64) -> Result<Self, String> {
        let mut config = Config::new(Variant::B);
        config.chip_id = chip_id;
        config.seed = chip_id;
        let chip = Rp2350::new(config, elf)?;
        let tps = Shared::new(Regulator::new(0x71, 3));
        let tmp_hb = Shared::new(Tmp102::default());
        let tmp_psu = Shared::new(Tmp102::default());
        let tmp464 = Shared::new(Tmp464::new(tmp464::Model::Tmp464));
        let fans = Shared::new(Emc2302::default());
        let slg = Shared::new(Slg46826::default());
        {
            let mut p = chip.periph();
            let bus = &mut p.i2c[BOARD_I2C].bus;
            bus.insert(0x08, Box::new(slg.clone()));
            bus.insert(0x0b, Box::new(Eeprom::new(forge_record("PSU", "FAPS0001"))));
            bus.insert(0x2e, Box::new(fans.clone()));
            bus.insert(0x48, Box::new(tmp_hb.clone()));
            bus.insert(0x49, Box::new(tmp_psu.clone()));
            bus.insert(0x4a, Box::new(tmp464.clone()));
            bus.insert(0x50, Box::new(Eeprom::new(forge_record("CB", "FACB0001"))));
            bus.insert(0x51, Box::new(Eeprom::new(forge_record("FP", "FAFP0001"))));
            bus.insert(0x57, Box::new(Eeprom::new(forge_record("HB", "FAHB0001"))));
            bus.insert(0x71, Box::new(tps.clone()));
            p.io.watch(1 << PIN_RING);
            p.io.set_input(PIN_VR_RDY, Some(false));
        }
        Ok(ForgeAxe {
            chip,
            chain: Chain::new(Model::BM1370, ASIC_CNT),
            tps,
            tmp_hb,
            tmp_psu,
            tmp464,
            fans,
            slg,
            board_temp: AMBIENT,
            die_temp: [AMBIENT; ASIC_CNT],
            psu_temp: AMBIENT,
            last_beat: None,
            line_free: 0,
            last: 0,
            devices_ns: 0,
            trace_uart: false,
            trace: Vec::new(),
            ring: Ws2812::default(),
            leds: Leds::default(),
        })
    }

    /// Runs the board for `duration` ps.
    pub fn run_for(&mut self, duration: u64) -> Option<Event> {
        let event = self.chip.run_for(duration);
        let now = self.chip.now();
        let dt = (now - self.last) as f64 / PS_PER_S;
        self.last = now;

        // the supervisor
        {
            let mut slg = self.slg.lock();
            if slg.edges > 0 {
                slg.edges = 0;
                self.last_beat = Some(now);
            }
        }
        let alive = self
            .last_beat
            .is_some_and(|t| now.saturating_sub(t) < HEARTBEAT_TIMEOUT);

        let mut p = self.chip.periph();
        for (t, levels) in p.io.take_events() {
            self.ring.edge(t, levels & (1 << PIN_RING) != 0);
        }
        let levels = p.io.pin_levels(&p.sio);
        let high = |pin: u32| levels & (1 << pin) != 0;
        self.leds = Leds {
            green1: !high(PIN_LED_GREEN1),
            red1: !high(PIN_LED_RED1),
            green2: !high(PIN_LED_GREEN2),
            red2: !high(PIN_LED_RED2),
        };

        let (vdd, vr_rdy) = {
            let mut tps = self.tps.lock();
            // the supervisor holds the regulator off without a heartbeat
            tps.set_enable(high(PIN_PWR_EN) && alive);
            tps.run_to(now);
            (tps.vout(), tps.vr_ready())
        };
        p.io.set_input(PIN_VR_RDY, Some(vr_rdy));
        let powered = vdd >= MIN_VCORE;
        self.chain.set_reset(!(powered && high(PIN_HB_RST)));

        let trace = self.trace_uart.then_some(&mut self.trace);
        exchange(&mut p, &mut self.chain, now, &mut self.line_free, trace);
        drop(p);

        // the fans
        let airflow = {
            let mut fans = self.fans.lock();
            let mut flow = 0.0;
            for fan in 0..2 {
                let drive = if !fans.written && now >= FAN_WATCHDOG {
                    1.0
                } else {
                    fans.drive(fan)
                };
                let rpm = if drive >= FAN_MIN_DRIVE {
                    FAN_MAX_RPM * drive
                } else {
                    0.0
                };
                fans.rpm[fan] = rpm;
                flow += rpm / FAN_MAX_RPM / 2.0;
            }
            0.2 + 0.8 * flow
        };

        // power and heat
        let power = self.chain.power_w(vdd);
        let per_chip = power / ASIC_CNT as f64;
        let k_board = 1.0 - (-dt / BOARD_TAU_S).exp();
        let k_die = 1.0 - (-dt / DIE_TAU_S).exp();
        self.board_temp += (AMBIENT + BOARD_K_PER_W * power / airflow - self.board_temp) * k_board;
        for (i, t) in self.die_temp.iter_mut().enumerate() {
            let target = self.board_temp + DIE_K_PER_W * per_chip / airflow + DIE_SPREAD[i];
            *t += (target - *t) * k_die;
        }
        self.psu_temp += (AMBIENT + 5.0 + PSU_K_PER_W * power - self.psu_temp) * k_board;
        {
            let mut tps = self.tps.lock();
            tps.set_load_current(if vdd > 0.0 { (power / vdd) as f32 } else { 0.0 });
            tps.set_temperature((self.psu_temp + 10.0) as f32);
        }
        self.tmp_hb.lock().temperature = self.board_temp;
        self.tmp_psu.lock().temperature = self.psu_temp;
        let mut tmp464 = self.tmp464.lock();
        tmp464.set_temperature(Channel::Local, (self.board_temp + 2.0) as f32);
        for (i, &channel) in DIODES.iter().enumerate() {
            let routed = self
                .chain
                .register(i, ANALOG_MUX)
                .is_some_and(|v| v & 0xf == DIODE_ROUTED);
            tmp464.set_diode_fault(channel, (!routed).then_some(DiodeFault::Open));
            tmp464.set_temperature(channel, self.die_temp[i] as f32);
        }
        let ns = now / 1000;
        tmp464.advance(ns - self.devices_ns);
        self.devices_ns = ns;
        event
    }

    /// The input voltage, V.
    pub fn set_vin(&mut self, volts: f64) {
        self.tps.lock().set_input_voltage(volts as f32);
    }

    /// The board's temperature and its hottest die's, °C.
    pub fn temperatures(&self) -> (f64, f64) {
        let hottest = self.die_temp.iter().copied().fold(f64::MIN, f64::max);
        (self.board_temp, hottest)
    }

    /// Each die's temperature, °C.
    pub fn die_temperatures(&self) -> [f64; ASIC_CNT] {
        self.die_temp
    }

    /// The colour the ring shows, red, green, blue (`None` before the first).
    pub fn ring(&self) -> Option<[u8; 3]> {
        self.ring.rgb
    }

    pub fn leds(&self) -> Leds {
        self.leds
    }

    /// The regulator's input and output, V, and its output current, A.
    pub fn power(&self) -> (f64, f64, f64) {
        let tps = self.tps.lock();
        (
            f64::from(tps.input_voltage()),
            tps.vout(),
            f64::from(tps.output_current()),
        )
    }

    /// The fans' speeds, RPM.
    pub fn fan_rpm(&self) -> [f64; 2] {
        self.fans.lock().rpm
    }

    /// The supervisor has had a heartbeat lately.
    pub fn heartbeat(&self) -> bool {
        let now = self.chip.now();
        self.last_beat
            .is_some_and(|t| now.saturating_sub(t) < HEARTBEAT_TIMEOUT)
    }
}

/// The chain takes what UART1 sent, hashes, and its responses go back to
/// UART1 one character time apart.
fn exchange(
    p: &mut Peripherals,
    chain: &mut Chain,
    now: u64,
    line_free: &mut u64,
    mut trace: Option<&mut Vec<String>>,
) {
    let freqs = p.freqs();
    let uart = &mut p.uart[ASIC_UART];
    let sent = uart.take_sent();
    let baud = uart.baud(&freqs);
    if !sent.is_empty() {
        let bytes: Vec<u8> = sent.iter().map(|s| s.1).collect();
        if let Some(t) = trace.as_mut() {
            t.push(format!("to chain at {} baud: {}", sent[0].2, hex(&bytes)));
        }
        chain.receive(&bytes);
    }
    chain.update();
    if baud == 0 {
        chain.tx.clear();
        return;
    }
    if let Some(t) = trace.as_mut()
        && !chain.tx.is_empty()
    {
        let bytes: Vec<u8> = chain.tx.iter().copied().collect();
        t.push(format!("from chain at {baud} baud: {}", hex(&bytes)));
    }
    // ten bits a character
    let char_time = 10 * 1_000_000_000_000 / u64::from(baud);
    while let Some(b) = chain.tx.pop_front() {
        let at = (*line_free).max(now) + char_time;
        uart.receive(at, b, baud);
        *line_free = at;
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}
