//! The HashHammer ([`Model`]: 4x70 v2, 4x70 v3, 8x70 v3) with an RP2040 in
//! its module's place: four or eight BM1370 in parallel on UART1 (GPIO8 to
//! the chain, GPIO9 from it) behind a level shifter; the board's I2C bus on
//! I2C1 (GPIO2 and 3), which reaches the module once GPIO12 (SEL) hands it
//! over and the board holds the token that GPIO13 (SR_CLK) clocks in from
//! GPIO14 (SR_DAT); on it a TCA9535 at 0x20 (the chips' I/O supplies and the
//! regulator's enable, its VR_RDY, the LEDs lit low), a TPS53647 at 0x71, an
//! EMC2301 at 0x2F and its fan, a TMP1075 at 0x4A, and the dies' sensor. The
//! RP2040's LED on GPIO25.
//!
//! - The v2: GPIO11 (VLS_OE) enables the level shifter, the chips' reset is
//!   on GPIO10; an ADS1115 at 0x4B reads the diode of the chip the expander's
//!   multiplexer selects, once the chip routes it out (register 0x54 = 2), on
//!   a constant current.
//! - The v3: the level shifter is always on, the chips' reset is on GPIO11,
//!   their BI on GPIO16; a TMP468 at 0x48 reads every diode, and its THERM2
//!   lights the red LED, the regulator staying on. The expander's P10 tells eight chips
//!   from four.
//!
//! The board's 12 V comes and goes ([`HashHammer::supply`]); its 3.3 V shows
//! on the I2C lines. The chips' power heats the board and the dies toward a
//! steady temperature that the fan's airflow lowers.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use ads1x1x::model::{Ads1x1x, Variant};
use bm1370::model::Bm1370;
use nebula_emu_common::{
    bm13xx::{self, Chain, Line, Power},
    devices::{Emc2302, Regulator, Shared, Tmp1075},
};
use rp2040_rax::{Config, Event, Rp2040};
use tmp464::{
    Channel,
    model::{DiodeFault, Tmp464},
};

use crate::devices::{Gated, Tca9535};

/// The chips of the largest board.
const ASIC_MAX: usize = 8;

/// The boards emulated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Model {
    #[default]
    X4V2,
    X4V3,
    X8V3,
}

impl Model {
    /// The options that name a board.
    pub const OPTIONS: &'static str = "4x70-v2|4x70-v3|8x70-v3";

    pub fn name(self) -> &'static str {
        match self {
            Self::X4V2 => "HashHammer 4x70 v2",
            Self::X4V3 => "HashHammer 4x70 v3",
            Self::X8V3 => "HashHammer 8x70 v3",
        }
    }

    pub fn is_v3(self) -> bool {
        self != Self::X4V2
    }

    pub fn asic_cnt(self) -> usize {
        match self {
            Self::X4V2 | Self::X4V3 => 4,
            Self::X8V3 => 8,
        }
    }

    /// The regulator's power stages.
    pub fn phases(self) -> u8 {
        match self {
            Self::X4V2 => 3,
            Self::X4V3 => 2,
            Self::X8V3 => 4,
        }
    }

    /// The fan at full speed, RPM.
    pub fn fan_max_rpm(self) -> f64 {
        if self.is_v3() { 1900.0 } else { 5000.0 }
    }
}

impl std::str::FromStr for Model {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "4x70-v2" => Ok(Self::X4V2),
            "4x70-v3" => Ok(Self::X4V3),
            "8x70-v3" => Ok(Self::X8V3),
            _ => Err(format!("a HashHammer is {}, not {s}", Self::OPTIONS)),
        }
    }
}

const PIN_SDA: usize = 2;
const PIN_SCL: usize = 3;
const PIN_TX: u32 = 8;
/// The chips' reset on a v2, active low.
const PIN_RESETN_V2: u32 = 10;
/// VLS_OE on a v2, the chips' reset on a v3, active low.
const PIN_OE_V2_RESETN_V3: u32 = 11;
const PIN_SEL: u32 = 12;
const PIN_SR_CLK: u32 = 13;
const PIN_SR_DAT: u32 = 14;
const PIN_BI_V3: u32 = 16;
/// The module's lines into the board.
const TO_BOARD: u32 = (1 << PIN_TX)
    | (1 << PIN_RESETN_V2)
    | (1 << PIN_OE_V2_RESETN_V3)
    | (1 << PIN_SEL)
    | (1 << PIN_SR_CLK)
    | (1 << PIN_SR_DAT)
    | (1 << PIN_BI_V3);
const PIN_LED: u32 = 25;
const ASIC_UART: usize = 1;
const BOARD_I2C: usize = 1;

/// The expander's pins.
const EXP_FAN_ALERT: u16 = 1 << 7;
const EXP_TEMP_SELS: u16 = 0x0f00;
const EXP_TEMP_ALERT: u16 = 1 << 12;
const EXP_IO_ENABLE: u16 = 1 << 13;
const EXP_LEDS: [u16; 4] = [1 << 3, 1 << 4, 1 << 5, 1 << 6];
/// High with eight chips, on a v3.
const EXP_EIGHT: u16 = 1 << 8;

/// The expander's regulator enable and VR_RDY.
fn exp_buck(model: Model) -> (u16, u16) {
    if model.is_v3() {
        (1 << 15, 1 << 14)
    } else {
        (1 << 14, 1 << 15)
    }
}

/// The pins the module may drive: the others have a driver on the board.
fn exp_outputs(model: Model) -> u16 {
    let selects = if model.is_v3() { 0 } else { EXP_TEMP_SELS };
    EXP_LEDS.iter().fold(0, |a, b| a | b) | EXP_IO_ENABLE | exp_buck(model).0 | selects
}

/// The run's slices while the module selects the board, ps: shorter than
/// a token clock's half period.
const SELECT_STEP: u64 = 25_000_000;
/// The supply at which the chips work, V.
const MIN_VCORE: f64 = 0.3;
/// Without a write from the host this long after power-up, the fan
/// controller drives the fan at full speed, ps.
const FAN_WATCHDOG: u64 = 4 * PS_PER_S as u64;
/// Below this drive the fan stalls.
const FAN_MIN_DRIVE: f64 = 0.1;

const AMBIENT: f64 = 25.0;
/// °C per W at steady state with no airflow scaling, for four chips and
/// their heatsink: the board over the ambient, a die over the board; and the
/// time constants, s.
const BOARD_K_PER_W: f64 = 0.18;
const DIE_K_PER_W: f64 = 0.5;
const VRM_K_PER_W: f64 = 0.25;
const BOARD_TAU_S: f64 = 30.0;
const DIE_TAU_S: f64 = 5.0;
/// Each die's offset from the others, °C.
const DIE_SPREAD: [f64; ASIC_MAX] = [0.0, 1.5, 3.0, 1.0, 0.5, 2.5, 2.0, 1.0];
/// The board's sensor sits by the module, away from the chips: it sees
/// this part of the board's rise over the ambient.
const SENSOR_SHARE: f64 = 0.85;
const PS_PER_S: f64 = 1e12;

/// The chips' analog mux register, and the setting that routes their
/// thermal diode out.
const ANALOG_MUX: u8 = 0x54;
const DIODE_ROUTED: u32 = 2;
/// A die diode on the board's 2.5 mA: its voltage at 25 °C (each chip's
/// own offset added), the band gap it heads toward, the curvature's
/// weight, V and V/K; the multiplexer's on resistance's drop, V.
const DIODE_V25: f64 = 0.630;
/// For the v2's four chips.
const DIODE_OFFSET: [f64; 4] = [0.0, 0.004, -0.003, 0.002];
const DIODE_BAND_GAP: f64 = 1.205;
const DIODE_CURVATURE: f64 = 3.0 * 8.617e-5;
const MUX_DROP: f64 = 0.010;
/// The current source's node with no diode to sink it, V.
const DIODE_OPEN: f64 = 2.4;
const ZERO_C_IN_K: f64 = 273.15;
/// The TMP468's channel on each chip's diode, on a v3.
const DIODES: [Channel; ASIC_MAX] = [
    Channel::Remote8,
    Channel::Remote5,
    Channel::Remote4,
    Channel::Remote1,
    Channel::Remote7,
    Channel::Remote6,
    Channel::Remote3,
    Channel::Remote2,
];
/// What a BM1370's diode reads over its die on a TMP468, °C.
const DIODE_OVER: [f64; ASIC_MAX] = [20.0, 35.5, 12.0, 28.0, 21.0, 24.0, 15.0, 31.0];

/// The voltage of chip `chip`'s diode at `celsius`.
fn diode_volts(chip: usize, celsius: f64) -> f64 {
    let t0 = 25.0 + ZERO_C_IN_K;
    let t = celsius + ZERO_C_IN_K;
    let v0 = DIODE_V25 + DIODE_OFFSET[chip];
    DIODE_BAND_GAP - (DIODE_BAND_GAP - v0) * t / t0 - DIODE_CURVATURE * t * (t / t0).ln()
}

/// The regulator at power-up.
fn regulator(model: Model) -> Regulator {
    Regulator::new(0x71, model.phases())
}

/// The fan controller at power-up.
fn emc2301() -> Emc2302 {
    let mut emc = Emc2302::default();
    emc.product_id = 0x37;
    emc
}

pub struct HashHammer {
    model: Model,
    pub chip: Rp2040,
    pub chain: Chain<Bm1370>,
    pub tps: Shared<Regulator>,
    pub fan: Shared<Emc2302>,
    pub tmp1075: Shared<Tmp1075>,
    pub expander: Shared<Tca9535>,
    /// On a v2.
    pub ads1115: Shared<Ads1x1x>,
    /// On a v3.
    pub tmp468: Shared<Tmp464>,
    /// The chip whose diode is broken off, if any.
    pub open_diode: Option<usize>,
    /// What each chip's diode reads over its die on a v3, °C.
    pub diode_over: [f64; ASIC_MAX],
    /// Added to the first chip's die, °C.
    pub extra_heat: f64,
    /// The board's bus reaches the module.
    open: Arc<AtomicBool>,
    /// The board's 12 V is on.
    pub supply: bool,
    /// When the 12 V came on, ps.
    supplied_at: Option<u64>,
    /// The board-select flip-flop holds the token.
    token: bool,
    sr_clk: bool,
    board_temp: f64,
    die_temp: Vec<f64>,
    vrm_temp: f64,
    /// The chain's serial line.
    pub line: Line,
    last: u64,
    /// Keep the traffic of the chain's serial line in [`HashHammer::trace`].
    pub trace_uart: bool,
    /// Lines of trace since the last take.
    pub trace: Vec<String>,
    /// What the pins showed at the last run.
    state: Pins,
}

/// The module's lines and the board's lights, as last seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pins {
    /// The board's four LEDs.
    pub leds: [bool; 4],
    /// The RP2040's own LED.
    pub module_led: bool,
    /// The board's bus is the module's and the board selected.
    pub linked: bool,
    /// The level shifter drives the chips.
    pub serial: bool,
    /// The chips' I/O supplies.
    pub io: bool,
    /// The red LED of a v3: a die above its sensor's second limit.
    pub alarm: bool,
    /// The module drives a line high into the board without its 12 V.
    pub fed: bool,
    /// The expander drives a pin that the board drives too.
    pub conflict: bool,
}

impl HashHammer {
    /// The board `model` with `elf` in its module's flash, booted by the RP2040's
    /// boot ROM `rom`; `unique_id` is the flash's unique ID (the firmware's
    /// serial number). Its 12 V on.
    pub fn new(model: Model, rom: Vec<u8>, elf: &[u8], unique_id: u64) -> Result<Self, String> {
        let mut config = Config::new(rom);
        config.seed = unique_id;
        let chip = Rp2040::new(config, elf)?;
        let tps = Shared::new(regulator(model));
        let fan = Shared::new(emc2301());
        let tmp1075 = Shared::new(Tmp1075::default());
        let expander = Shared::new(Tca9535::default());
        let ads1115 = Shared::new(Ads1x1x::new(Variant::Ads1115, 0x4b));
        let tmp468 = Shared::new(Tmp464::new(tmp464::Model::Tmp468));
        let open = Arc::new(AtomicBool::new(false));
        {
            let mut p = chip.periph();
            p.xip.flash.unique_id = unique_id.to_be_bytes();
            let bus = &mut p.i2c[BOARD_I2C].bus;
            bus.insert(0x20, Box::new(Gated::new(expander.clone(), open.clone())));
            bus.insert(0x2f, Box::new(Gated::new(fan.clone(), open.clone())));
            bus.insert(0x4a, Box::new(Gated::new(tmp1075.clone(), open.clone())));
            if model.is_v3() {
                bus.insert(0x48, Box::new(Gated::new(tmp468.clone(), open.clone())));
            } else {
                bus.insert(0x4b, Box::new(Gated::new(ads1115.clone(), open.clone())));
            }
            bus.insert(0x71, Box::new(Gated::new(tps.clone(), open.clone())));
            p.io.watch(1 << PIN_SR_CLK);
        }
        Ok(Self {
            model,
            chip,
            chain: bm13xx::chain(Bm1370, model.asic_cnt()),
            tps,
            fan,
            tmp1075,
            expander,
            ads1115,
            tmp468,
            open_diode: None,
            diode_over: DIODE_OVER,
            extra_heat: 0.0,
            open,
            supply: true,
            supplied_at: None,
            token: false,
            sr_clk: false,
            board_temp: AMBIENT,
            die_temp: vec![AMBIENT; model.asic_cnt()],
            vrm_temp: AMBIENT,
            line: Line::default(),
            last: 0,
            trace_uart: false,
            trace: Vec::new(),
            state: Pins::default(),
        })
    }

    pub fn model(&self) -> Model {
        self.model
    }

    /// The board-select flip-flop takes SR_DAT on SR_CLK's rising edges
    /// since the last call; the bus switches follow. Whether SEL is high.
    fn select(&mut self) -> bool {
        let mut p = self.chip.periph();
        for (_, at) in p.io.take_events() {
            let clk = at & (1 << PIN_SR_CLK) != 0;
            if clk && !self.sr_clk && self.supply && at & (1 << PIN_SEL) != 0 {
                self.token = at & (1 << PIN_SR_DAT) != 0;
            }
            self.sr_clk = clk;
        }
        let sel = p.io.pin_levels(&p.sio) & (1 << PIN_SEL) != 0;
        self.open
            .store(self.supply && sel && self.token, Ordering::Relaxed);
        sel
    }

    /// Runs the board for `duration` ps.
    pub fn run_for(&mut self, duration: u64) -> Option<Event> {
        // the 12 V: the board's parts start afresh when it comes back
        let now = self.chip.now();
        match (self.supply, self.supplied_at) {
            (true, None) => {
                self.supplied_at = Some(now);
                self.token = false;
                self.expander.lock().reset();
                self.tps.lock().power_on_reset(now);
                *self.fan.lock() = emc2301();
                self.tmp468.lock().power_on_reset();
            }
            (false, Some(_)) => self.supplied_at = None,
            _ => {}
        }
        {
            let mut p = self.chip.periph();
            p.io.set_input(PIN_SDA, Some(self.supply));
            p.io.set_input(PIN_SCL, Some(self.supply));
        }

        // while the module selects the board, the bus switches follow the
        // token within the run
        let event = if self.supply && self.select() && !self.open.load(Ordering::Relaxed) {
            let mut left = duration;
            loop {
                let step = left.min(SELECT_STEP);
                let event = self.chip.run_for(step);
                self.select();
                left -= step;
                if event.is_some() || left == 0 {
                    break event;
                }
            }
        } else {
            let event = self.chip.run_for(duration);
            self.select();
            event
        };
        let now = self.chip.now();
        let dt = (now - self.last) as f64 / PS_PER_S;
        self.last = now;

        let mut p = self.chip.periph();
        let levels = p.io.pin_levels(&p.sio);
        let high = |pin: u32| levels & (1 << pin) != 0;
        let linked = self.open.load(Ordering::Relaxed);

        // the expander's pins, the supplies they enable
        let (exp, driven) = {
            let e = self.expander.lock();
            (e.levels(), e.driven())
        };
        let io = self.supply && driven & exp & EXP_IO_ENABLE != 0;
        let v3 = self.model.is_v3();
        let alarm = v3 && self.supply && self.tmp468.lock().therm2();
        let (buck_enable, buck_ready) = exp_buck(self.model);
        let (vdd, vr_rdy) = {
            let mut tps = self.tps.lock();
            tps.set_enable(self.supply && driven & exp & buck_enable != 0);
            tps.run_to(now);
            (tps.vout(), tps.vr_ready())
        };
        // the alerts idle high, VR_RDY high while the output is up, the
        // regulator's enable pulled down, the button up
        self.expander.lock().inputs = EXP_FAN_ALERT
            | if v3 { 0 } else { EXP_TEMP_ALERT }
            | if self.model == Model::X8V3 {
                EXP_EIGHT
            } else {
                0
            }
            | if vr_rdy { buck_ready } else { 0 };
        let serial = self.supply && io && (v3 || high(PIN_OE_V2_RESETN_V3));
        let resetn = high(if v3 {
            PIN_OE_V2_RESETN_V3
        } else {
            PIN_RESETN_V2
        });
        let powered = io && vdd >= MIN_VCORE;
        self.chain.set_nrst(powered && serial && resetn);

        let trace = self.trace_uart.then_some(&mut self.trace);
        // the level shifter passes nothing while it is off
        let uart = &mut p.uart[ASIC_UART];
        let sent = uart.take_sent();
        let sent = if serial { sent } else { Vec::new() };
        let responses = self.line.exchange(&mut self.chain, now, &sent, trace);
        if serial {
            for (at, byte, baud) in responses {
                uart.receive(at, byte, baud);
            }
        }
        drop(p);

        // the fan
        let fan_max = self.model.fan_max_rpm();
        let airflow = {
            let mut fan = self.fan.lock();
            let drive = match self.supplied_at {
                None => 0.0,
                Some(at) if !fan.written && now - at >= FAN_WATCHDOG => 1.0,
                Some(_) => fan.drive(0),
            };
            let rpm = if drive >= FAN_MIN_DRIVE {
                fan_max * drive
            } else {
                0.0
            };
            fan.rpm = [rpm, 0.0];
            0.2 + 0.8 * rpm / fan_max
        };

        // power and heat
        let power = Power::BM1370.chain_w(&mut self.chain, vdd);
        let per_chip = power / self.model.asic_cnt() as f64;
        // what four chips would take: the heatsink grows with the chips
        let power4 = 4.0 * per_chip;
        let k_board = 1.0 - (-dt / BOARD_TAU_S).exp();
        let k_die = 1.0 - (-dt / DIE_TAU_S).exp();
        self.board_temp += (AMBIENT + BOARD_K_PER_W * power4 / airflow - self.board_temp) * k_board;
        for (i, t) in self.die_temp.iter_mut().enumerate() {
            let target = self.board_temp
                + DIE_K_PER_W * per_chip / airflow
                + DIE_SPREAD[i]
                + if i == 0 { self.extra_heat } else { 0.0 };
            *t += (target - *t) * k_die;
            self.chain.set_die_temperature(i, *t as f32);
        }
        self.vrm_temp += (self.board_temp + VRM_K_PER_W * power4 - self.vrm_temp) * k_board;
        {
            let mut tps = self.tps.lock();
            tps.set_load_current(if vdd > 0.0 { (power / vdd) as f32 } else { 0.0 });
            tps.set_temperature(self.vrm_temp as f32);
        }
        self.tmp1075.lock().temperature = AMBIENT + SENSOR_SHARE * (self.board_temp - AMBIENT);

        // the diodes the chips route out
        let routed = |i: usize| {
            powered
                && self.open_diode != Some(i)
                && self
                    .chain
                    .read_register(i, ANALOG_MUX)
                    .is_some_and(|v| v & 0xf == DIODE_ROUTED)
        };
        if v3 {
            let mut sensor = self.tmp468.lock();
            sensor.set_temperature(Channel::Local, self.board_temp as f32);
            for (i, &t) in self.die_temp.iter().enumerate() {
                sensor.set_diode_fault(DIODES[i], (!routed(i)).then_some(DiodeFault::Open));
                sensor.set_temperature(DIODES[i], (t + self.diode_over[i]) as f32);
            }
            let elapsed = (now / 1000).saturating_sub(sensor.now());
            sensor.advance(elapsed);
        } else {
            // the one the multiplexer selects, on the current source;
            // several in parallel: the lowest wins
            let input = (0..self.model.asic_cnt())
                .filter(|&i| {
                    let sel = EXP_TEMP_SELS & (1 << (8 + i));
                    driven & exp & sel != 0 && routed(i)
                })
                .map(|i| diode_volts(i, self.die_temp[i]) + MUX_DROP)
                .fold(DIODE_OPEN, f64::min);
            let mut adc = self.ads1115.lock();
            adc.set_input(0, if self.supply { input as f32 } else { 0.0 });
            let elapsed = (now / 1000).saturating_sub(adc.now());
            adc.advance(elapsed);
        }

        let lit = |bit: u16| self.supply && driven & bit != 0 && exp & bit == 0;
        let p = self.chip.periph();
        let levels = p.io.pin_levels(&p.sio);
        let module_led = levels & (1 << PIN_LED) != 0;
        drop(p);
        self.state = Pins {
            leds: EXP_LEDS.map(lit),
            module_led,
            linked,
            serial,
            io,
            alarm,
            fed: !self.supply && levels & TO_BOARD != 0,
            conflict: self.supply && driven & !exp_outputs(self.model) != 0,
        };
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
    pub fn die_temperatures(&self) -> &[f64] {
        &self.die_temp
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
        (
            f64::from(tps.input_voltage()),
            tps.vout(),
            f64::from(tps.output_current()),
        )
    }

    /// The fan's speed, RPM.
    pub fn fan_rpm(&self) -> f64 {
        self.fan.lock().rpm[0]
    }
}
