//! The emberOne/00 around its RP2040: twelve BM1362 in series on UART1
//! (GPIO8 to the chain, GPIO9 from it), their reset on GPIO11 (active low),
//! the TPS546D24A that supplies them at 0x24 with its enable on GPIO0, the
//! chips' I/O supply enabled by GPIO18, a TMP1075 at 0x4A and a TMP451 at
//! 0x49 (a chip's diode on its remote channel), all on I2C1 (GPIO14 and 15),
//! and an SK6812 on GPIO1.
//!
//! The chips come out of reset with their reset high, their I/O supply on
//! and their core supply within reach of its setting. Their power heats the
//! board toward a steady temperature with a 30 s time constant.

use nebula_emu_common::{
    bm13xx::{Chain, Model},
    devices::{Shared, Tmp1075},
    ws2812::Ws2812,
};
use rp2040_rax::{Config, Event, Rp2040, devices::Peripherals};

use crate::devices::{Tmp451, Tps546};

pub const ASIC_CNT: usize = 12;

const PIN_PWR_EN: u32 = 0;
const PIN_LED: u32 = 1;
const PIN_RESETN: u32 = 11;
const PIN_IO_PWR_EN: u32 = 18;
const ASIC_UART: usize = 1;
const BOARD_I2C: usize = 1;

/// The core supply at which the chips work, per chip, V.
const MIN_VCORE: f64 = 0.25;
const AMBIENT: f64 = 25.0;
/// °C per W at steady state: the board's sensors and the chips' diode.
const BOARD_K_PER_W: f64 = 0.25;
const CHIP_K_PER_W: f64 = 0.4;
const TAU_S: f64 = 30.0;
const PS_PER_S: f64 = 1e12;

pub struct EmberOne {
    pub chip: Rp2040,
    pub chain: Chain,
    pub tps: Shared<Tps546>,
    pub tmp1075: Shared<Tmp1075>,
    pub tmp451: Shared<Tmp451>,
    board_temp: f64,
    chip_temp: f64,
    /// When the line from the chain is free for its next byte, ps.
    line_free: u64,
    last: u64,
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
        let tps = Shared::new(Tps546::default());
        let tmp1075 = Shared::new(Tmp1075::default());
        let tmp451 = Shared::new(Tmp451::default());
        {
            let mut p = chip.periph();
            p.xip.flash.unique_id = unique_id.to_be_bytes();
            let bus = &mut p.i2c[BOARD_I2C].bus;
            bus.insert(0x24, Box::new(tps.clone()));
            bus.insert(0x4a, Box::new(tmp1075.clone()));
            bus.insert(0x49, Box::new(tmp451.clone()));
            p.io.watch(1 << PIN_LED);
        }
        Ok(EmberOne {
            chip,
            chain: Chain::new(Model::BM1362, ASIC_CNT),
            tps,
            tmp1075,
            tmp451,
            board_temp: AMBIENT,
            chip_temp: AMBIENT,
            line_free: 0,
            last: 0,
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
        let mut p = self.chip.periph();
        for (t, levels) in p.io.take_events() {
            self.led.edge(t, levels & (1 << PIN_LED) != 0);
        }
        let levels = p.io.pin_levels(&p.sio);
        let high = |pin: u32| levels & (1 << pin) != 0;

        let vdd = {
            let mut tps = self.tps.lock();
            tps.enabled = high(PIN_PWR_EN);
            tps.vout()
        };
        let vcore = vdd / ASIC_CNT as f64;
        let powered = high(PIN_IO_PWR_EN) && vcore >= MIN_VCORE;
        self.chain.set_reset(!(powered && high(PIN_RESETN)));

        let trace = self.trace_uart.then_some(&mut self.trace);
        exchange(&mut p, &mut self.chain, now, &mut self.line_free, trace);
        drop(p);

        // power and heat
        let power = self.chain.power_w(vcore);
        let k = 1.0 - (-dt / TAU_S).exp();
        self.board_temp += (AMBIENT + BOARD_K_PER_W * power - self.board_temp) * k;
        self.chip_temp += (AMBIENT + CHIP_K_PER_W * power - self.chip_temp) * k;
        {
            let mut tps = self.tps.lock();
            tps.iout = if vdd > 0.0 { power / vdd } else { 0.0 };
            tps.temperature = self.board_temp + 5.0;
        }
        self.tmp1075.lock().temperature = self.board_temp;
        let mut tmp451 = self.tmp451.lock();
        tmp451.local = self.board_temp + 2.0;
        tmp451.remote = Some(self.chip_temp);
        event
    }

    /// The input voltage, V.
    pub fn set_vin(&mut self, volts: f64) {
        self.tps.lock().vin = volts;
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
        let vout = tps.vout();
        (tps.vin, vout, if vout > 0.0 { tps.iout } else { 0.0 })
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
