//! The emberOne/00 around its RP2040: twelve BM1362 in series on UART1
//! (GPIO8 to the chain, GPIO9 from it), their reset on GPIO11 (active low),
//! the TPS546D24A that supplies them at 0x24 with its EN/UVLO on GPIO0, the
//! chips' I/O supply enabled by GPIO18, a TMP1075 at 0x4A and a TMP451 at
//! 0x49 (a chip's diode on its remote channel), all on I2C1 (GPIO14 and 15),
//! and an SK6812 on GPIO1. The TPS546D24A and the TMP451 are their crates'
//! models, on the board's time.
//!
//! The chips come out of reset with their reset high, their I/O supply on
//! and their core supply within reach of its setting. Their power heats the
//! board toward a steady temperature with a 30 s time constant.

use bm1362::model::Bm1362;
use nebula_emu_common::{
    bm13xx::{self, Chain, Line, Power},
    devices::{Shared, Tmp1075},
    ws2812::Ws2812,
};
use rp2040_rax::{Config, Event, Rp2040};
use tmp451::model::{Channel, Tmp451};
use tps546::model::{Straps, Tps546};

pub const ASIC_CNT: usize = 12;

const PIN_PWR_EN: u32 = 0;
const PIN_LED: u32 = 1;
const PIN_RESETN: u32 = 11;
const PIN_IO_PWR_EN: u32 = 18;
const ASIC_UART: usize = 1;
const BOARD_I2C: usize = 1;
const TPS546_ADDR: u8 = 0x24;
const TMP1075_ADDR: u8 = 0x4a;
const TMP451_ADDR: u8 = 0x49;

/// The core supply at which the chips work, per chip, V.
const MIN_VCORE: f64 = 0.25;
const AMBIENT: f64 = 25.0;
/// °C per W at steady state: the board's sensors and the chips' diode.
const BOARD_K_PER_W: f64 = 0.25;
const CHIP_K_PER_W: f64 = 0.4;
const TAU_S: f64 = 30.0;
const PS_PER_S: f64 = 1e12;

/// What the TPS546D24A reads on its strap pins: VSEL open (1.0 V, the
/// divider at 0.5, 0.5 V to 1.5 V), MSEL1 open, MSEL2 shorted to AGND
/// (stand-alone, 52 A and 40 A), ADRSEL open (the address of its user store).
fn tps546_straps() -> Straps {
    let vout = |volts: f32| (volts * 512.0).round() as u16;
    let linear11 = |value: f32, exponent: i32| {
        (((exponent as u16) & 0x1f) << 11)
            | (((value * 2f32.powi(-exponent)).round() as u16) & 0x7ff)
    };
    Straps {
        address: TPS546_ADDR,
        vout_command: vout(1.0),
        vout_scale_loop: linear11(0.5, -7),
        vout_max: vout(1.5),
        vout_min: vout(0.5),
        iout_oc_fault_limit: linear11(52.0, -2),
        iout_oc_warn_limit: linear11(40.0, -2),
        stack_config: 0,
        ..Straps::default()
    }
}

pub struct EmberOne {
    pub chip: Rp2040,
    pub chain: Chain<Bm1362>,
    pub tps: Shared<Tps546>,
    pub tmp1075: Shared<Tmp1075>,
    pub tmp451: Shared<Tmp451>,
    board_temp: f64,
    chip_temp: f64,
    /// The chain's serial line.
    pub line: Line,
    last: u64,
    /// The I2C devices' time, ns.
    devices_ns: u64,
    /// Keep the traffic of the chain's serial line in [`EmberOne::trace`].
    pub trace_uart: bool,
    /// Lines of trace since the last take.
    pub trace: Vec<String>,
    led: Ws2812,
}

impl EmberOne {
    /// The board with `elf` in its flash; `unique_id` is its flash's unique
    /// ID (the firmware's serial number).
    pub fn new(rom: Vec<u8>, elf: &[u8], unique_id: u64) -> Result<Self, String> {
        let mut config = Config::new(rom);
        config.seed = unique_id;
        let chip = Rp2040::new(config, elf)?;
        let mut regulator = Tps546::with_straps(tps546_straps());
        // EN/UVLO pulled down until the firmware drives GPIO0
        regulator.set_control(false);
        let tps = Shared::new(regulator);
        let tmp1075 = Shared::new(Tmp1075::default());
        let tmp451 = Shared::new(Tmp451::with_address(TMP451_ADDR));
        {
            let mut p = chip.periph();
            p.xip.flash.unique_id = unique_id.to_be_bytes();
            let bus = &mut p.i2c[BOARD_I2C].bus;
            bus.insert(TPS546_ADDR, Box::new(tps.clone()));
            bus.insert(TMP1075_ADDR, Box::new(tmp1075.clone()));
            bus.insert(TMP451_ADDR, Box::new(tmp451.clone()));
            p.io.watch(1 << PIN_LED);
        }
        Ok(EmberOne {
            chip,
            chain: bm13xx::chain(Bm1362, ASIC_CNT),
            tps,
            tmp1075,
            tmp451,
            board_temp: AMBIENT,
            chip_temp: AMBIENT,
            line: Line::default(),
            last: 0,
            devices_ns: 0,
            trace_uart: false,
            trace: Vec::new(),
            led: Ws2812::default(),
        })
    }

    /// Runs the board for `duration` ps.
    pub fn run_for(&mut self, duration: u64) -> Option<Event> {
        let event = self.chip.run_for(duration);
        let now = self.chip.now();
        let dt = (now - self.last) as f64 / PS_PER_S;
        self.last = now;
        let elapsed_ns = now / 1000 - self.devices_ns;
        self.devices_ns = now / 1000;
        let mut p = self.chip.periph();
        for (t, levels) in p.io.take_events() {
            self.led.edge(t, levels & (1 << PIN_LED) != 0);
        }
        let levels = p.io.pin_levels(&p.sio);
        let high = |pin: u32| levels & (1 << pin) != 0;

        let vdd = {
            let mut tps = self.tps.lock();
            tps.set_control(high(PIN_PWR_EN));
            tps.advance(elapsed_ns);
            f64::from(tps.output_voltage())
        };
        let vcore = vdd / ASIC_CNT as f64;
        let powered = high(PIN_IO_PWR_EN) && vcore >= MIN_VCORE;
        self.chain.set_nrst(powered && high(PIN_RESETN));

        let trace = self.trace_uart.then_some(&mut self.trace);
        let uart = &mut p.uart[ASIC_UART];
        let sent = uart.take_sent();
        for (at, byte, baud) in self.line.exchange(&mut self.chain, now, &sent, trace) {
            uart.receive(at, byte, baud);
        }
        drop(p);

        // power and heat
        let power = Power::BM1362.chain_w(&mut self.chain, vcore);
        let k = 1.0 - (-dt / TAU_S).exp();
        self.board_temp += (AMBIENT + BOARD_K_PER_W * power - self.board_temp) * k;
        self.chip_temp += (AMBIENT + CHIP_K_PER_W * power - self.chip_temp) * k;
        {
            let mut tps = self.tps.lock();
            tps.set_load_current(if vdd > 0.0 { (power / vdd) as f32 } else { 0.0 });
            tps.set_temperature((self.board_temp + 5.0) as f32);
        }
        self.tmp1075.lock().temperature = self.board_temp;
        let mut tmp451 = self.tmp451.lock();
        tmp451.set_temperature(Channel::Local, (self.board_temp + 2.0) as f32);
        tmp451.set_temperature(Channel::Remote, self.chip_temp as f32);
        tmp451.advance(elapsed_ns);
        event
    }

    /// The input voltage, V.
    pub fn set_vin(&mut self, volts: f64) {
        self.tps.lock().set_input_voltage(volts as f32);
    }

    /// The board's temperature and its hottest chip's, °C.
    pub fn temperatures(&self) -> (f64, f64) {
        (self.board_temp, self.chip_temp)
    }

    /// The colour the LED shows, red, green, blue (`None` before the first).
    pub fn led(&self) -> Option<[u8; 3]> {
        self.led.rgb
    }

    /// The regulator's input and output, V, and its output current, A.
    pub fn power(&self) -> (f64, f64, f64) {
        let tps = self.tps.lock();
        (
            f64::from(tps.input_voltage()),
            f64::from(tps.output_voltage()),
            f64::from(tps.output_current()),
        )
    }
}
