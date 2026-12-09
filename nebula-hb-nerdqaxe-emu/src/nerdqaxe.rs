//! The NerdQAxe++ with a Pico in its display module's place: four BM1370 in
//! a chain on UART1 (GPIO8 to the chain, GPIO9 from it) through a level
//! shifter whose chip side is the chips' 1.2 V, their reset on GPIO10
//! (active low); the board's I2C bus on I2C1 (GPIO2 and 3) with a TPS53647
//! at 0x71, an EMC2302 at 0x2E and its two fans, a TMP1075 at 0x48 by the
//! chips and one at 0x49 by the regulator's power stages. GPIO11 (PWR_EN)
//! is the regulator's ENABLE, GPIO12 reads its VR_RDY, GPIO13 (LDO_EN)
//! enables the chips' 1.2 V and 0.8 V I/O supplies. The Pico's LED on
//! GPIO25.
//!
//! The Pico runs on its USB and feeds the board's 3.3 V: the fan controller
//! and the sensors answer whenever it runs. The board's 12 V comes and goes
//! ([`NerdQAxe::supply`]): the regulator, whose 5 V comes from it, answers
//! only with it, and the fans turn only with it. The chips' power heats the
//! dies, the board and the regulator toward a steady temperature that the
//! fans' airflow lowers; each chip's ADC converts its die's temperature.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use nebula_hb_emberone_emu::{
    bm13xx::{Chain, Model},
    devices::{Shared, Tmp1075},
};
use nebula_hb_forgeaxe_emu::devices::{Emc2302, Shared as Pmbus, Tps53647};
use rp2040_rax::{Config, Event, Rp2040, devices::Peripherals};

use crate::devices::Supplied;

pub const ASIC_CNT: usize = 4;

const PIN_SDA: usize = 2;
const PIN_SCL: usize = 3;
const PIN_RESETN: u32 = 10;
const PIN_PWR_EN: u32 = 11;
const PIN_VR_RDY: usize = 12;
const PIN_LDO_EN: u32 = 13;
const PIN_LED: u32 = 25;
const ASIC_UART: usize = 1;
const BOARD_I2C: usize = 1;

/// The regulator at power-up: IMAX at its default, 120 A, three phases
/// left by its CSP pins (the fourth tied to 3.3 V).
const TPS_IMAX: u8 = 0xda;
const TPS_PHASE_COUNT: u8 = 0xe4;

/// The supply at which the chips work, V.
const MIN_VCORE: f64 = 0.3;
/// Without a write from the host this long after its power-up, the fan
/// controller drives the fans at full speed, ps.
const FAN_WATCHDOG: u64 = 4 * PS_PER_S as u64;
pub const FAN_MAX_RPM: f64 = 5000.0;
/// Below this drive a fan stalls.
const FAN_MIN_DRIVE: f64 = 0.1;

const AMBIENT: f64 = 25.0;
/// °C per W at steady state with no airflow scaling: the board over the
/// ambient, a die over the board, the regulator over the board; and the
/// time constants, s.
const BOARD_K_PER_W: f64 = 0.18;
const DIE_K_PER_W: f64 = 0.5;
const VRM_K_PER_W: f64 = 0.25;
const BOARD_TAU_S: f64 = 30.0;
const DIE_TAU_S: f64 = 5.0;
/// Each die's offset from the others, °C.
const DIE_SPREAD: [f64; ASIC_CNT] = [0.0, 1.5, 3.0, 1.0];
/// The sensor by the power stages sees this part of the regulator's rise
/// over the board.
const VRM_SENSOR_SHARE: f64 = 0.5;
const PS_PER_S: f64 = 1e12;

/// The regulator at power-up.
fn regulator() -> Tps53647 {
    let mut tps = Tps53647::default();
    tps.preset(TPS_IMAX, &[120]);
    tps.preset(TPS_PHASE_COUNT, &[0x02]);
    tps
}

pub struct NerdQAxe {
    pub chip: Rp2040,
    pub chain: Chain,
    pub tps: Pmbus<Tps53647>,
    pub fan: Pmbus<Emc2302>,
    pub tmp1075_board: Shared<Tmp1075>,
    pub tmp1075_vrm: Shared<Tmp1075>,
    /// The board's 12 V is on.
    pub supply: bool,
    /// The regulator has its 5 V, from the 12 V.
    powered: Arc<AtomicBool>,
    /// When the 12 V came on, ps.
    supplied_at: Option<u64>,
    board_temp: f64,
    die_temp: [f64; ASIC_CNT],
    vrm_temp: f64,
    /// When the line from the chain is free for its next byte, ps.
    line_free: u64,
    last: u64,
    /// Keep the traffic of the chain's serial line in [`NerdQAxe::trace`].
    pub trace_uart: bool,
    /// Lines of trace since the last take.
    pub trace: Vec<String>,
    /// What the pins showed at the last run.
    state: Pins,
}

/// The Pico's lines to the board, and its LED, as last seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pins {
    /// The Pico's LED.
    pub module_led: bool,
    /// The chips' I/O supplies (LDO_EN).
    pub io: bool,
    /// The regulator's enable (PWR_EN) and its VR_RDY.
    pub pwr_en: bool,
    pub vr_rdy: bool,
    /// The chips out of reset.
    pub running: bool,
}

impl NerdQAxe {
    /// The board with `elf` in its Pico's flash, booted by the RP2040's boot
    /// ROM `rom`; `unique_id` is the flash's unique ID (the firmware's serial
    /// number). Its 12 V on.
    pub fn new(rom: Vec<u8>, elf: &[u8], unique_id: u64) -> Result<Self, String> {
        let mut config = Config::new(rom);
        config.seed = unique_id;
        let chip = Rp2040::new(config, elf)?;
        let tps = Pmbus::new(regulator());
        let fan = Pmbus::new(Emc2302::default());
        let tmp1075_board = Shared::new(Tmp1075::default());
        let tmp1075_vrm = Shared::new(Tmp1075::default());
        let powered = Arc::new(AtomicBool::new(false));
        {
            let mut p = chip.periph();
            p.xip.flash.unique_id = unique_id.to_be_bytes();
            let bus = &mut p.i2c[BOARD_I2C].bus;
            bus.insert(0x2e, Box::new(fan.clone()));
            bus.insert(0x48, Box::new(tmp1075_board.clone()));
            bus.insert(0x49, Box::new(tmp1075_vrm.clone()));
            bus.insert(0x71, Box::new(Supplied::new(tps.clone(), powered.clone())));
            // the bus's pull-ups, on the Pico's 3.3 V
            p.io.set_input(PIN_SDA, Some(true));
            p.io.set_input(PIN_SCL, Some(true));
        }
        Ok(Self {
            chip,
            chain: Chain::new(Model::BM1370, ASIC_CNT),
            tps,
            fan,
            tmp1075_board,
            tmp1075_vrm,
            supply: true,
            powered,
            supplied_at: None,
            board_temp: AMBIENT,
            die_temp: [AMBIENT; ASIC_CNT],
            vrm_temp: AMBIENT,
            line_free: 0,
            last: 0,
            trace_uart: false,
            trace: Vec::new(),
            state: Pins::default(),
        })
    }

    /// Runs the board for `duration` ps.
    pub fn run_for(&mut self, duration: u64) -> Option<Event> {
        // the 12 V: the regulator starts afresh when it comes back
        let now = self.chip.now();
        match (self.supply, self.supplied_at) {
            (true, None) => {
                self.supplied_at = Some(now);
                *self.tps.lock() = regulator();
            }
            (false, Some(_)) => self.supplied_at = None,
            _ => {}
        }
        self.powered.store(self.supply, Ordering::Relaxed);

        let event = self.chip.run_for(duration);
        let now = self.chip.now();
        let dt = (now - self.last) as f64 / PS_PER_S;
        self.last = now;

        let mut p = self.chip.periph();
        let levels = p.io.pin_levels(&p.sio);
        let high = |pin: u32| levels & (1 << pin) != 0;

        // the supplies: the I/O ones from the Pico's 3.3 V, the core one
        // from the regulator
        let io = high(PIN_LDO_EN);
        let pwr_en = high(PIN_PWR_EN);
        let vdd = {
            let mut tps = self.tps.lock();
            tps.enabled = self.supply && pwr_en;
            tps.allowed = self.supply;
            tps.vout()
        };
        // VR_RDY, pulled up, low until the output is up
        let vr_rdy = vdd > 0.0;
        p.io.set_input(PIN_VR_RDY, Some(vr_rdy));
        // the level shifter's chip side is the chips' 1.2 V
        let serial = io;
        let powered = io && vdd >= MIN_VCORE;
        let running = powered && high(PIN_RESETN);
        self.chain.set_reset(!running);
        for (i, t) in self.die_temp.iter().enumerate() {
            self.chain.set_die_temperature(i, Some(*t));
        }

        let trace = self.trace_uart.then_some(&mut self.trace);
        exchange(
            &mut p,
            &mut self.chain,
            serial,
            now,
            &mut self.line_free,
            trace,
        );
        let module_led = high(PIN_LED);
        drop(p);

        // the fans: their supply and their PWM's level shifter on the 12 V
        let airflow = {
            let mut fan = self.fan.lock();
            let mut rpm = [0.0; 2];
            for (i, r) in rpm.iter_mut().enumerate() {
                let drive = if !self.supply {
                    0.0
                } else if !fan.written && now >= FAN_WATCHDOG {
                    1.0
                } else {
                    fan.drive(i)
                };
                *r = if drive >= FAN_MIN_DRIVE {
                    FAN_MAX_RPM * drive
                } else {
                    0.0
                };
            }
            fan.rpm = rpm;
            0.2 + 0.8 * (rpm[0] + rpm[1]) / (2.0 * FAN_MAX_RPM)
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
        self.vrm_temp += (self.board_temp + VRM_K_PER_W * power - self.vrm_temp) * k_board;
        {
            let mut tps = self.tps.lock();
            tps.iout = if vdd > 0.0 { power / vdd } else { 0.0 };
            tps.temperature = self.vrm_temp;
        }
        self.tmp1075_board.lock().temperature = self.board_temp;
        self.tmp1075_vrm.lock().temperature =
            self.board_temp + VRM_SENSOR_SHARE * (self.vrm_temp - self.board_temp);

        self.state = Pins {
            module_led,
            io,
            pwr_en,
            vr_rdy,
            running,
        };
        event
    }

    /// The input voltage, V.
    pub fn set_vin(&mut self, volts: f64) {
        self.tps.lock().vin = volts;
    }

    /// The board's temperature and its hottest die's, °C.
    pub fn temperatures(&self) -> (f64, f64) {
        let hottest = self.die_temp.iter().copied().fold(f64::MIN, f64::max);
        (self.board_temp, hottest)
    }

    /// Each die's temperature, °C, from the first chip of the chain.
    pub fn die_temperatures(&self) -> [f64; ASIC_CNT] {
        self.die_temp
    }

    /// The regulator's temperature, °C.
    pub fn vrm_temperature(&self) -> f64 {
        self.vrm_temp
    }

    pub fn pins(&self) -> Pins {
        self.state
    }

    /// The regulator's input and output, V, and its output current, A.
    pub fn power(&self) -> (f64, f64, f64) {
        let tps = self.tps.lock();
        let vout = tps.vout();
        (
            if self.supply { tps.vin } else { 0.0 },
            vout,
            if vout > 0.0 { tps.iout } else { 0.0 },
        )
    }

    /// The fans' speeds, RPM.
    pub fn fan_rpm(&self) -> [f64; 2] {
        self.fan.lock().rpm
    }
}

/// The chain takes what UART1 sent while the level shifter passes it,
/// hashes, and its responses go back to UART1 one character time apart.
fn exchange(
    p: &mut Peripherals,
    chain: &mut Chain,
    connected: bool,
    now: u64,
    line_free: &mut u64,
    mut trace: Option<&mut Vec<String>>,
) {
    let freqs = p.freqs();
    let uart = &mut p.uart[ASIC_UART];
    let sent = uart.take_sent();
    let baud = uart.baud(&freqs);
    if !sent.is_empty() && connected {
        let bytes: Vec<u8> = sent.iter().map(|s| s.1).collect();
        if let Some(t) = trace.as_mut() {
            t.push(format!("to chain at {} baud: {}", sent[0].2, hex(&bytes)));
        }
        chain.receive(&bytes);
    }
    chain.update();
    if baud == 0 || !connected {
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
