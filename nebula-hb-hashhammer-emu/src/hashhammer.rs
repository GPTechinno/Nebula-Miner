//! The HashHammer 4x70 v2 with an RP2040 in its module's place: four BM1370
//! in parallel on UART1 (GPIO8 to the chain, GPIO9 from it) through a level
//! shifter that GPIO11 (VLS_OE) enables, their reset on GPIO10 (active low);
//! the board's I2C bus on I2C1 (GPIO2 and 3), which reaches the module once
//! GPIO12 (SEL) hands it over and the board holds the token that GPIO13
//! (SR_CLK) clocks in from GPIO14 (SR_DAT); on it a TCA9535 at 0x20 (the
//! chips' I/O supplies and the regulator's enable, its VR_RDY, the diode
//! multiplexer, four LEDs lit low), a TPS53647 at 0x71, an EMC2301 at 0x2F
//! and its fan, a TMP1075 at 0x4A, and an ADS1115 at 0x4B reading the diode
//! of the chip the multiplexer selects, once the chip routes it out
//! (register 0x54 = 2), on a constant current. The RP2040's LED on GPIO25.
//!
//! The board's 12 V comes and goes ([`HashHammer::supply`]); its 3.3 V shows
//! on the I2C lines. The chips' power heats the board and the dies toward a
//! steady temperature that the fan's airflow lowers.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use ads1x1x::model::{Ads1x1x, Variant};
use nebula_hb_emberone_emu::{
    bm13xx::{Chain, Model},
    devices::{Shared, Tmp1075},
};
use nebula_hb_forgeaxe_emu::devices::{Emc2302, Shared as Pmbus, Tps53647};
use rp2040_rax::{Config, Event, Rp2040, devices::Peripherals};

use crate::devices::{Gated, Tca9535};

pub const ASIC_CNT: usize = 4;

const PIN_SDA: usize = 2;
const PIN_SCL: usize = 3;
const PIN_RESETN: u32 = 10;
const PIN_VLS_OE: u32 = 11;
const PIN_SEL: u32 = 12;
const PIN_SR_CLK: u32 = 13;
const PIN_SR_DAT: u32 = 14;
const PIN_LED: u32 = 25;
const ASIC_UART: usize = 1;
const BOARD_I2C: usize = 1;

/// The expander's pins.
const EXP_FAN_ALERT: u16 = 1 << 7;
const EXP_TEMP_SELS: u16 = 0x0f00;
const EXP_TEMP_ALERT: u16 = 1 << 12;
const EXP_IO_ENABLE: u16 = 1 << 13;
const EXP_BUCK_ENABLE: u16 = 1 << 14;
const EXP_VR_RDY: u16 = 1 << 15;
const EXP_LEDS: [u16; 4] = [1 << 3, 1 << 4, 1 << 5, 1 << 6];

/// The regulator as the board's was programmed: IMAX 120 A, three phases.
const TPS_IMAX: u8 = 0xda;
const TPS_PHASE_COUNT: u8 = 0xe4;

/// The run's slices while the module selects the board, ps: shorter than
/// a token clock's half period.
const SELECT_STEP: u64 = 25_000_000;
/// The supply at which the chips work, V.
const MIN_VCORE: f64 = 0.3;
/// Without a write from the host this long after power-up, the fan
/// controller drives the fan at full speed, ps.
const FAN_WATCHDOG: u64 = 4 * PS_PER_S as u64;
pub const FAN_MAX_RPM: f64 = 5000.0;
/// Below this drive the fan stalls.
const FAN_MIN_DRIVE: f64 = 0.1;

const AMBIENT: f64 = 25.0;
/// °C per W at steady state with no airflow scaling: the board over the
/// ambient, a die over the board; and the time constants, s.
const BOARD_K_PER_W: f64 = 0.18;
const DIE_K_PER_W: f64 = 0.5;
const VRM_K_PER_W: f64 = 0.25;
const BOARD_TAU_S: f64 = 30.0;
const DIE_TAU_S: f64 = 5.0;
/// Each die's offset from the others, °C.
const DIE_SPREAD: [f64; ASIC_CNT] = [0.0, 1.5, 3.0, 1.0];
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
const DIODE_OFFSET: [f64; ASIC_CNT] = [0.0, 0.004, -0.003, 0.002];
const DIODE_BAND_GAP: f64 = 1.205;
const DIODE_CURVATURE: f64 = 3.0 * 8.617e-5;
const MUX_DROP: f64 = 0.010;
/// The current source's node with no diode to sink it, V.
const DIODE_OPEN: f64 = 2.4;
const ZERO_C_IN_K: f64 = 273.15;

/// The voltage of chip `chip`'s diode at `celsius`.
fn diode_volts(chip: usize, celsius: f64) -> f64 {
    let t0 = 25.0 + ZERO_C_IN_K;
    let t = celsius + ZERO_C_IN_K;
    let v0 = DIODE_V25 + DIODE_OFFSET[chip];
    DIODE_BAND_GAP - (DIODE_BAND_GAP - v0) * t / t0 - DIODE_CURVATURE * t * (t / t0).ln()
}

/// The regulator at power-up.
fn regulator() -> Tps53647 {
    let mut tps = Tps53647::default();
    tps.preset(TPS_IMAX, &[120]);
    tps.preset(TPS_PHASE_COUNT, &[0x02]);
    tps
}

/// The fan controller at power-up.
fn emc2301() -> Emc2302 {
    let mut emc = Emc2302::default();
    emc.product_id = 0x37;
    emc
}

pub struct HashHammer {
    pub chip: Rp2040,
    pub chain: Chain,
    pub tps: Pmbus<Tps53647>,
    pub fan: Pmbus<Emc2302>,
    pub tmp1075: Shared<Tmp1075>,
    pub expander: Shared<Tca9535>,
    pub ads1115: Shared<Ads1x1x>,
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
    die_temp: [f64; ASIC_CNT],
    vrm_temp: f64,
    /// When the line from the chain is free for its next byte, ps.
    line_free: u64,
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
}

impl HashHammer {
    /// The board with `elf` in its module's flash, booted by the RP2040's
    /// boot ROM `rom`; `unique_id` is the flash's unique ID (the firmware's
    /// serial number). Its 12 V on.
    pub fn new(rom: Vec<u8>, elf: &[u8], unique_id: u64) -> Result<Self, String> {
        let mut config = Config::new(rom);
        config.seed = unique_id;
        let chip = Rp2040::new(config, elf)?;
        let tps = Pmbus::new(regulator());
        let fan = Pmbus::new(emc2301());
        let tmp1075 = Shared::new(Tmp1075::default());
        let expander = Shared::new(Tca9535::default());
        let ads1115 = Shared::new(Ads1x1x::new(Variant::Ads1115, 0x4b));
        let open = Arc::new(AtomicBool::new(false));
        {
            let mut p = chip.periph();
            p.xip.flash.unique_id = unique_id.to_be_bytes();
            let bus = &mut p.i2c[BOARD_I2C].bus;
            bus.insert(0x20, Box::new(Gated::new(expander.clone(), open.clone())));
            bus.insert(0x2f, Box::new(Gated::new(fan.clone(), open.clone())));
            bus.insert(0x4a, Box::new(Gated::new(tmp1075.clone(), open.clone())));
            bus.insert(0x4b, Box::new(Gated::new(ads1115.clone(), open.clone())));
            bus.insert(0x71, Box::new(Gated::new(tps.clone(), open.clone())));
            p.io.watch(1 << PIN_SR_CLK);
        }
        Ok(Self {
            chip,
            chain: Chain::new(Model::BM1370, ASIC_CNT),
            tps,
            fan,
            tmp1075,
            expander,
            ads1115,
            open,
            supply: true,
            supplied_at: None,
            token: false,
            sr_clk: false,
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
                *self.tps.lock() = regulator();
                *self.fan.lock() = emc2301();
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
        let vdd = {
            let mut tps = self.tps.lock();
            tps.enabled = self.supply && driven & exp & EXP_BUCK_ENABLE != 0;
            tps.allowed = self.supply;
            tps.vout()
        };
        // the alerts idle high, VR_RDY high while the output is up, the
        // regulator's enable pulled down, the button up
        self.expander.lock().inputs =
            EXP_FAN_ALERT | EXP_TEMP_ALERT | if vdd > 0.0 { EXP_VR_RDY } else { 0 };
        let serial = self.supply && io && high(PIN_VLS_OE);
        let powered = io && vdd >= MIN_VCORE;
        self.chain
            .set_reset(!(powered && serial && high(PIN_RESETN)));

        let trace = self.trace_uart.then_some(&mut self.trace);
        exchange(
            &mut p,
            &mut self.chain,
            serial,
            now,
            &mut self.line_free,
            trace,
        );
        drop(p);

        // the fan
        let airflow = {
            let mut fan = self.fan.lock();
            let drive = match self.supplied_at {
                None => 0.0,
                Some(at) if !fan.written && now - at >= FAN_WATCHDOG => 1.0,
                Some(_) => fan.drive(0),
            };
            let rpm = if drive >= FAN_MIN_DRIVE {
                FAN_MAX_RPM * drive
            } else {
                0.0
            };
            fan.rpm = [rpm, 0.0];
            0.2 + 0.8 * rpm / FAN_MAX_RPM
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
        self.tmp1075.lock().temperature = AMBIENT + SENSOR_SHARE * (self.board_temp - AMBIENT);

        // the diode the multiplexer selects, on the current source
        let selected = (0..ASIC_CNT).filter(|&i| {
            let sel = EXP_TEMP_SELS & (1 << (8 + i));
            driven & exp & sel != 0
                && powered
                && self
                    .chain
                    .register(i, ANALOG_MUX)
                    .is_some_and(|v| v & 0xf == DIODE_ROUTED)
        });
        // several in parallel: the lowest wins
        let input = selected
            .map(|i| diode_volts(i, self.die_temp[i]) + MUX_DROP)
            .fold(DIODE_OPEN, f64::min);
        {
            let mut adc = self.ads1115.lock();
            adc.set_input(0, if self.supply { input as f32 } else { 0.0 });
            let elapsed = (now / 1000).saturating_sub(adc.now());
            adc.advance(elapsed);
        }

        let lit = |bit: u16| self.supply && driven & bit != 0 && exp & bit == 0;
        let p = self.chip.periph();
        let module_led = p.io.pin_levels(&p.sio) & (1 << PIN_LED) != 0;
        drop(p);
        self.state = Pins {
            leds: EXP_LEDS.map(lit),
            module_led,
            linked,
            serial,
            io,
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

    /// Each die's temperature, °C.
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
        (tps.vin, vout, if vout > 0.0 { tps.iout } else { 0.0 })
    }

    /// The fan's speed, RPM.
    pub fn fan_rpm(&self) -> f64 {
        self.fan.lock().rpm[0]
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
