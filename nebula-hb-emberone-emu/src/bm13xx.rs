//! A chain of BM13xx on the board's ASIC UART (BM1362 or BM1370, a
//! [`Model`]): command and job frames from the controller, register and nonce
//! responses back.
//!
//! The chips answer the chip identification read, take their addresses and
//! register writes, and hash the jobs that carry a block header. Each chip
//! searches its own part of the nonce space and, with version rolling on,
//! rolls the version bits of the mask, as the controller reads them back from
//! a nonce. A chip puts its address in bits 17 to 24 of the nonce's
//! byte-swapped word when it rolls versions (14 to 21 otherwise), below the
//! core that found it. The hashing is done on the host, a few thousand hashes per
//! [`Chain::update`]: far below what the chips hash, so a nonce at the usual
//! ticket difficulties is rare; [`Chain::easy_bits`] reports the hashes with
//! that many leading zero bits instead, which a real chip would not.
//!
//! A chip given a die temperature ([`Chain::set_die_temperature`]) answers
//! its ADC's die temperature conversions with it.

use std::collections::{BTreeMap, VecDeque};

use sha2::{Digest, Sha256};

const CHIP_ID: u8 = 0x00;
const PLL0_PARAMETER: u8 = 0x08;
const TICKET_MASK: u8 = 0x14;
/// Version rolling: bit 31 enables it, bits 0-15 are the mask >> 13.
const MIDSTATE_CALC: u8 = 0xa4;
/// The ADC's first control register, its input selector in bits 15:13, and
/// its data: `DATA_RDY` (31), `DV1` (30:16) and `DV0` (14:0).
const ADC_CTRL0: u8 = 0xb8;
const ADC_VOLTAGE_DATAOUT: u8 = 0xbd;
const ADC_DATA_RDY: u32 = 1 << 31;
/// The die temperature's two conversions: `DV0` with the selector at 0,
/// `DV1` with it at 7. The temperature is
/// `(DV0 + 16384 - (DV0 + DV1) / 2) * 0.0309 - 769.25` °C.
const DIE_SELECTOR_DV0: u32 = 0;
const DIE_SELECTOR_DV1: u32 = 7;
const DIE_C_PER_CODE: f64 = 0.0309;
const DIE_C_OFFSET: f64 = 769.25;

const CMD_JOB: u8 = 0x21;
const CMD_SET_ADDR: u8 = 0x00;
const CMD_WRITE_REG: u8 = 0x01;
const CMD_READ_REG: u8 = 0x02;
const CMD_INACTIVE: u8 = 0x03;
const BROADCAST: u8 = 0x10;

/// Versions rolled per nonce, at most.
const MAX_ROLLED: u32 = 16;

/// What tells one chip from another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Model {
    pub chip_id: u16,
    /// The chip identification register's low half at reset.
    pub ident_low: u16,
    /// Hashes per clock cycle of a chip.
    pub small_cores: f64,
    /// Bits of the small core ID in a nonce response's job byte.
    pub small_core_bits: u32,
    /// What a chip draws while hashing at `nominal_mhz` and `nominal_v`,
    /// and powered without work, W.
    pub hashing_w: f64,
    pub idle_w: f64,
    pub nominal_mhz: f64,
    pub nominal_v: f64,
}

impl Model {
    pub const BM1362: Model = Model {
        chip_id: 0x1362,
        ident_low: 0x0300,
        small_cores: 514.0,
        small_core_bits: 3,
        hashing_w: 8.0,
        idle_w: 0.8,
        nominal_mhz: 525.0,
        nominal_v: 0.35,
    };
    /// 18.4 W at 600 MHz and 1.15 V: 15 J/TH.
    pub const BM1370: Model = Model {
        chip_id: 0x1370,
        ident_low: 0x0000,
        small_cores: 2040.0,
        small_core_bits: 4,
        hashing_w: 18.4,
        idle_w: 2.0,
        nominal_mhz: 600.0,
        nominal_v: 1.15,
    };
}

/// CRC-5 of the chips (polynomial 0x05, initial value 0x1f, MSB first).
pub fn crc5(data: &[u8]) -> u8 {
    let mut crc: u8 = 0x1f;
    for &byte in data {
        for bit in (0..8).rev() {
            let inp = (byte >> bit) & 1;
            let top = (crc >> 4) & 1;
            crc = (crc << 1) & 0x1f;
            if inp ^ top != 0 {
                crc ^= 0x05;
            }
        }
    }
    crc
}

/// CRC-16/CCITT-FALSE of the job frames.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Sets the CRC bits of a response's last byte so that the CRC of the frame
/// after the preamble is zero.
fn seal(frame: &mut [u8]) {
    let last = frame.len() - 1;
    let flags = frame[last] & 0xe0;
    for c in 0..0x20 {
        frame[last] = flags | c;
        if crc5(&frame[2..]) == 0 {
            return;
        }
    }
}

/// `bits` spread over the set bits of `mask`, lowest first.
fn deposit(mut bits: u32, mask: u32) -> u32 {
    let mut out = 0;
    let mut m = mask;
    while m != 0 && bits != 0 {
        let low = m.isolate_lowest_one();
        if bits & 1 != 0 {
            out |= low;
        }
        bits >>= 1;
        m &= m - 1;
    }
    out
}

struct Job {
    header: [u8; 80],
    /// The next hash of each chip.
    next: Vec<u64>,
}

struct Chip {
    addr: u8,
    /// The chip took an address since the chain went inactive.
    addressed: bool,
    regs: BTreeMap<u8, u32>,
    /// What its ADC converts as its die's temperature, °C.
    die_temp: Option<f64>,
}

impl Chip {
    fn new(model: &Model) -> Self {
        let mut regs = BTreeMap::new();
        regs.insert(
            CHIP_ID,
            u32::from(model.chip_id) << 16 | u32::from(model.ident_low),
        );
        regs.insert(PLL0_PARAMETER, 0xc054_0165);
        regs.insert(TICKET_MASK, 0);
        regs.insert(MIDSTATE_CALC, 0x0000_ffff);
        Chip {
            addr: 0,
            addressed: false,
            regs,
            die_temp: None,
        }
    }

    /// Register `reg` as read: as last written, but for the ADC's data
    /// while the chip has a die temperature and the ADC converts it.
    fn read(&self, reg: u8) -> u32 {
        if reg == ADC_VOLTAGE_DATAOUT
            && let Some(t) = self.die_temp
        {
            // DV0 + DV1 = 32768: the temperature's code is DV0
            let code = ((t + DIE_C_OFFSET) / DIE_C_PER_CODE)
                .round()
                .clamp(1.0, 32767.0) as u32;
            let selector = self.regs.get(&ADC_CTRL0).map_or(0, |v| (v >> 13) & 7);
            match selector {
                DIE_SELECTOR_DV0 => return ADC_DATA_RDY | code,
                DIE_SELECTOR_DV1 => return ADC_DATA_RDY | (32768 - code) << 16,
                _ => {}
            }
        }
        self.regs.get(&reg).copied().unwrap_or(0)
    }

    /// Hash frequency in MHz, from the 25 MHz reference and PLL0 (the post
    /// dividers are held minus one).
    fn frequency_mhz(&self) -> f64 {
        let v = self.regs[&PLL0_PARAMETER];
        let fbdiv = f64::from((v >> 16) & 0xfff);
        let refdiv = f64::from((v >> 8) & 0x3f).max(1.0);
        let post1 = f64::from(((v >> 4) & 7) + 1);
        let post2 = f64::from((v & 7) + 1);
        25.0 * fbdiv / (refdiv * post1 * post2)
    }
}

pub struct Chain {
    model: Model,
    chips: Vec<Chip>,
    rx: Vec<u8>,
    /// Bytes for the controller.
    pub tx: VecDeque<u8>,
    jobs: BTreeMap<u8, Job>,
    current_job: Option<u8>,
    /// The chips are held in reset (their reset low, or no supply).
    in_reset: bool,
    /// Hashes tried per [`Chain::update`], all chips together.
    pub hash_budget: u64,
    /// Report the hashes with at least that many leading zero bits instead
    /// of those meeting the ticket mask.
    pub easy_bits: Option<u32>,
    pub hashes: u64,
    pub nonces_found: u64,
    pub jobs_received: u64,
}

impl Chain {
    pub fn new(model: Model, count: usize) -> Self {
        Chain {
            chips: (0..count).map(|_| Chip::new(&model)).collect(),
            model,
            rx: Vec::new(),
            tx: VecDeque::new(),
            jobs: BTreeMap::new(),
            current_job: None,
            in_reset: true,
            hash_budget: 2000,
            easy_bits: None,
            hashes: 0,
            nonces_found: 0,
            jobs_received: 0,
        }
    }

    /// Holds the chips in reset, or releases them.
    pub fn set_reset(&mut self, reset: bool) {
        if reset && !self.in_reset {
            let model = self.model;
            self.chips.iter_mut().for_each(|c| *c = Chip::new(&model));
            self.jobs.clear();
            self.current_job = None;
            self.rx.clear();
        }
        self.in_reset = reset;
    }

    /// Register `reg` of chip `chip` (from the first of the chain), as last
    /// written; `None` in reset or before any write.
    pub fn register(&self, chip: usize, reg: u8) -> Option<u32> {
        if self.in_reset {
            return None;
        }
        self.chips.get(chip)?.regs.get(&reg).copied()
    }

    /// Chip `chip`'s die temperature, which its ADC converts (`None`: its
    /// ADC's data reads as last written). Taken again after each reset.
    pub fn set_die_temperature(&mut self, chip: usize, celsius: Option<f64>) {
        if let Some(c) = self.chips.get_mut(chip) {
            c.die_temp = celsius;
        }
    }

    /// The chips in the chain.
    pub fn len(&self) -> usize {
        self.chips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chips.is_empty()
    }

    /// The chips hash: out of reset, with a job.
    pub fn hashing(&self) -> bool {
        !self.in_reset && self.current_job.is_some()
    }

    /// Hash frequency of the first chip, MHz.
    pub fn frequency_mhz(&self) -> f64 {
        self.chips.first().map_or(0.0, Chip::frequency_mhz)
    }

    /// The hashrate of the whole chain while hashing, hashes per second.
    pub fn hashrate(&self) -> f64 {
        self.chips
            .iter()
            .map(|c| c.frequency_mhz() * 1e6 * self.model.small_cores)
            .sum()
    }

    /// What the chips draw with `vcore` per chip, W.
    pub fn power_w(&self, vcore: f64) -> f64 {
        if self.in_reset {
            return 0.0;
        }
        let m = &self.model;
        let v2 = (vcore / m.nominal_v).powi(2);
        if self.hashing() {
            self.chips
                .iter()
                .map(|c| m.hashing_w * v2 * c.frequency_mhz() / m.nominal_mhz)
                .sum()
        } else {
            self.chips.len() as f64 * m.idle_w * v2
        }
    }

    /// The version rolling mask, when rolling.
    fn version_mask(&self) -> Option<u32> {
        let v = self.chips.first()?.regs[&MIDSTATE_CALC];
        (v & 1 << 31 != 0).then_some((v & 0xffff) << 13)
    }

    /// Bytes from the controller.
    pub fn receive(&mut self, bytes: &[u8]) {
        if self.in_reset {
            return;
        }
        self.rx.extend_from_slice(bytes);
        self.parse();
    }

    fn parse(&mut self) {
        loop {
            let Some(start) = self.rx.windows(2).position(|w| w == [0x55, 0xaa]) else {
                let keep = usize::from(self.rx.last() == Some(&0x55));
                self.rx.drain(..self.rx.len() - keep);
                return;
            };
            self.rx.drain(..start);
            if self.rx.len() < 4 {
                return;
            }
            let header = self.rx[2];
            let len = usize::from(self.rx[3]);
            // A header job is 88 bytes. Its length byte counts the bytes after
            // the preamble (86), or leaves out the two hashes as well (54).
            let total = match header {
                CMD_JOB if len >= 86 => len + 2,
                CMD_JOB => len + 34,
                _ => len + 2,
            };
            if total < 7 {
                self.rx.drain(..2);
                continue;
            }
            if self.rx.len() < total {
                return;
            }
            let frame: Vec<u8> = self.rx.drain(..total).collect();
            self.frame(&frame);
        }
    }

    fn frame(&mut self, f: &[u8]) {
        let header = f[2];
        if header == CMD_JOB {
            let n = f.len();
            if f.len() == 88 && crc16(&f[2..n - 2]) == u16::from_be_bytes([f[n - 2], f[n - 1]]) {
                self.job(f);
            }
            return;
        }
        // A command ends with the CRC-5 of the bytes after the preamble.
        if crc5(&f[2..f.len() - 1]) != f[f.len() - 1] & 0x1f {
            return;
        }
        let broadcast = header & BROADCAST != 0;
        let addr = f[4];
        let reg = f[5];
        match header & 0x0f {
            CMD_INACTIVE => self.chips.iter_mut().for_each(|c| c.addressed = false),
            CMD_SET_ADDR => {
                // the first chip of the chain without an address takes it
                if let Some(chip) = self.chips.iter_mut().find(|c| !c.addressed) {
                    chip.addr = addr;
                    chip.addressed = true;
                    let id = chip.regs[&CHIP_ID];
                    chip.regs.insert(CHIP_ID, (id & !0xff) | u32::from(addr));
                }
            }
            CMD_WRITE_REG if f.len() >= 11 => {
                let value = u32::from_be_bytes([f[6], f[7], f[8], f[9]]);
                for chip in self
                    .chips
                    .iter_mut()
                    .filter(|c| broadcast || c.addr == addr)
                {
                    if reg != CHIP_ID {
                        chip.regs.insert(reg, value);
                    }
                }
            }
            CMD_READ_REG => {
                let long = self.version_mask().is_some();
                let replies: Vec<(u8, u32)> = self
                    .chips
                    .iter()
                    .filter(|c| broadcast || c.addr == addr)
                    .map(|c| (c.addr, c.read(reg)))
                    .collect();
                for (chip_addr, value) in replies {
                    let mut r = vec![0xaa, 0x55, 0, 0, 0, 0, chip_addr, reg, 0];
                    if long {
                        r.extend([0, 0]);
                    }
                    r[2..6].copy_from_slice(&value.to_be_bytes());
                    seal(&mut r);
                    self.tx.extend(r);
                }
            }
            _ => {}
        }
    }

    fn job(&mut self, f: &[u8]) {
        let job_id = f[4] >> 3;
        let mut header = [0u8; 80];
        header[0..4].copy_from_slice(&f[82..86]);
        // The frame holds each hash with its eight 32-bit words in reverse
        // order, the bytes of each word unchanged.
        for k in 0..8 {
            let w = (7 - k) * 4;
            header[4 + k * 4..8 + k * 4].copy_from_slice(&f[50 + w..54 + w]);
            header[36 + k * 4..40 + k * 4].copy_from_slice(&f[18 + w..22 + w]);
        }
        header[68..72].copy_from_slice(&f[14..18]);
        header[72..76].copy_from_slice(&f[10..14]);
        let next = vec![0; self.chips.len()];
        self.jobs.insert(job_id, Job { header, next });
        self.current_job = Some(job_id);
        self.jobs_received += 1;
    }

    /// The difficulty the ticket mask asks (it holds the difficulty - 1, the
    /// bytes bit-reversed).
    fn ticket_difficulty(&self) -> u64 {
        let mask = self.chips.first().map_or(0, |c| c.regs[&TICKET_MASK]);
        u64::from(u32::from_be_bytes(mask.to_le_bytes().map(u8::reverse_bits))) + 1
    }

    /// Searches nonces of the current job within the hash budget.
    pub fn update(&mut self) {
        if !self.hashing() || self.chips.is_empty() {
            return;
        }
        let Some(id) = self.current_job else { return };
        let difficulty = self.ticket_difficulty();
        let mask = self.version_mask();
        let rolled = mask.map_or(1, |m| (1u32 << m.count_ones().min(31)).min(MAX_ROLLED));
        let shift = if mask.is_some() { 17 } else { 14 };
        let small_core_bits = self.model.small_core_bits;
        let easy = self.easy_bits;
        let per_chip = (self.hash_budget / self.chips.len() as u64).max(1);
        let addrs: Vec<u8> = self.chips.iter().map(|c| c.addr).collect();
        let Some(job) = self.jobs.get_mut(&id) else {
            return;
        };
        let base = u32::from_le_bytes(job.header[0..4].try_into().unwrap());
        let mut found = Vec::new();
        for (c, &addr) in addrs.iter().enumerate() {
            for _ in 0..per_chip {
                let k = job.next[c];
                job.next[c] += 1;
                let roll = (k % u64::from(rolled)) as u32;
                let n = k / u64::from(rolled);
                // the core above the address, a count below it
                let low = (1u64 << shift) - 1;
                let word = (n & low) | u64::from(addr) << shift | (n >> shift) << (shift + 8);
                let nonce = (word as u32).swap_bytes();
                let bits = mask.map_or(0, |m| deposit(roll, m));
                let mut h = job.header;
                h[0..4].copy_from_slice(&((base & !mask.unwrap_or(0)) | bits).to_le_bytes());
                h[76..80].copy_from_slice(&nonce.to_le_bytes());
                let hash = Sha256::digest(Sha256::digest(h));
                let hit = match easy {
                    Some(zeros) => {
                        let lead =
                            u128::from_le_bytes(hash[16..32].try_into().unwrap()).leading_zeros();
                        lead >= zeros
                    }
                    None => {
                        // the difficulty of the hash: 2^224 / hash
                        let top = u64::from_le_bytes(hash[24..32].try_into().unwrap());
                        top == 0 || (u64::MAX / top) >> 32 >= difficulty
                    }
                };
                if hit {
                    found.push((nonce, bits, (k % (1 << small_core_bits)) as u8));
                }
            }
        }
        self.hashes += per_chip * addrs.len() as u64;
        for (nonce, bits, small_core) in found {
            let mut r = if mask.is_some() {
                vec![0xaa, 0x55, 0, 0, 0, 0, 0, 0, 0, 0, 0x80]
            } else {
                vec![0xaa, 0x55, 0, 0, 0, 0, 0, 0, 0x80]
            };
            r[2..6].copy_from_slice(&nonce.to_le_bytes());
            // the job ID above the small core ID
            r[7] = (id << small_core_bits) | small_core;
            if mask.is_some() {
                r[8..10].copy_from_slice(&((bits >> 13) as u16).to_be_bytes());
            }
            seal(&mut r);
            self.tx.extend(r);
            self.nonces_found += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(header: u8, addr: u8, reg: u8, value: Option<u32>) -> Vec<u8> {
        let mut f = vec![0x55, 0xaa, header, 0, addr, reg];
        if let Some(v) = value {
            f.extend(v.to_be_bytes());
        }
        f[3] = (f.len() - 2 + 1) as u8;
        let crc = crc5(&f[2..]);
        f.push(crc);
        f
    }

    #[test]
    fn crcs_match_the_protocol() {
        assert_eq!(crc5(&[0x53, 0x05, 0x00, 0x00]), 0x03);
        assert_eq!(crc5(&[0x52, 0x05, 0x00, 0x00]), 0x0a);
        assert_eq!(crc16(b"123456789"), 0x29b1);
    }

    #[test]
    fn addresses_every_chip_of_a_chain() {
        let mut chain = Chain::new(Model::BM1362, 12);
        chain.set_reset(false);
        chain.receive(&command(0x52, 0, CHIP_ID, None));
        assert_eq!(chain.tx.len(), 12 * 9);
        assert!(chain.tx.iter().copied().collect::<Vec<_>>()[2..6] == [0x13, 0x62, 0x03, 0x00]);
        chain.tx.clear();
        chain.receive(&command(0x53, 0, 0, None));
        for i in 0..12u8 {
            chain.receive(&command(0x40, i * 16, 0, None));
        }
        chain.receive(&command(0x52, 0, CHIP_ID, None));
        let r: Vec<u8> = chain.tx.drain(..).collect();
        let addrs: Vec<u8> = r.chunks(9).map(|f| f[6]).collect();
        assert_eq!(addrs, (0..12u8).map(|i| i * 16).collect::<Vec<_>>());
    }

    #[test]
    fn a_die_temperature_reads_through_the_adc() {
        let mut chain = Chain::new(Model::BM1370, 4);
        chain.set_reset(false);
        chain.receive(&command(0x53, 0, 0, None));
        for i in 0..4u8 {
            chain.receive(&command(0x40, i * 64, 0, None));
        }
        let read = |chain: &mut Chain, ctrl0: u32| {
            chain.receive(&command(0x41, 64, ADC_CTRL0, Some(ctrl0)));
            chain.receive(&command(0x42, 64, ADC_VOLTAGE_DATAOUT, None));
            let r: Vec<u8> = chain.tx.drain(..).collect();
            assert_eq!(r.len(), 9);
            assert_eq!(r[6], 64, "chip 1 answers");
            u32::from_be_bytes(r[2..6].try_into().unwrap())
        };
        // without a temperature, as written
        assert_eq!(read(&mut chain, 0x23ac_000d), 0);
        chain.set_die_temperature(1, Some(57.3));
        let a = read(&mut chain, 0x23ac_000d);
        let b = read(&mut chain, 0x23ac_e00d);
        assert!(a & b & ADC_DATA_RDY != 0);
        let (dv0, dv1) = (a & 0x7fff, (b >> 16) & 0x7fff);
        let code = dv0 + 16384 - ((dv0 + dv1) >> 1);
        let t = f64::from(code) * DIE_C_PER_CODE - DIE_C_OFFSET;
        assert!((t - 57.3).abs() < DIE_C_PER_CODE, "{t} °C");
    }

    #[test]
    fn deposit_spreads_bits_over_the_mask() {
        assert_eq!(deposit(0b101, 0x1fffe000), 0b101 << 13);
        assert_eq!(deposit(0b11, 0b1010), 0b1010);
    }

    #[test]
    fn found_nonces_carry_the_chip_and_the_rolled_version() {
        let mut chain = Chain::new(Model::BM1362, 12);
        chain.set_reset(false);
        chain.receive(&command(0x53, 0, 0, None));
        for i in 0..12u8 {
            chain.receive(&command(0x40, i * 16, 0, None));
        }
        // BIP 320's mask
        chain.receive(&command(
            0x51,
            0,
            MIDSTATE_CALC,
            Some(0x8000_0000 | 0x1fffe000 >> 13),
        ));
        let mut f = vec![0x55, 0xaa, CMD_JOB, 0x56, 3 << 3, 0x01, 0, 0, 0, 0];
        f.resize(82, 0x11);
        f.extend(0x2000_0000u32.to_le_bytes());
        let crc = crc16(&f[2..]);
        f.extend(crc.to_be_bytes());
        chain.receive(&f);
        chain.easy_bits = Some(4);
        chain.hash_budget = 12 * 64;
        chain.update();
        let r: Vec<u8> = chain.tx.drain(..).collect();
        assert!(!r.is_empty());
        let job = &chain.jobs[&3];
        for resp in r.chunks(11) {
            assert_eq!(crc5(&resp[2..]), 0);
            let nonce = u32::from_le_bytes(resp[2..6].try_into().unwrap());
            assert_eq!(resp[7] >> 3, 3, "job id");
            let chip = (nonce.swap_bytes() >> 17) & 0xff;
            assert_eq!(chip % 16, 0, "a chip's address");
            let bits = u32::from(u16::from_be_bytes([resp[8], resp[9]])) << 13;
            let mut h = job.header;
            h[0..4].copy_from_slice(&(0x2000_0000 | bits).to_le_bytes());
            h[76..80].copy_from_slice(&nonce.to_le_bytes());
            let hash = Sha256::digest(Sha256::digest(h));
            assert!(hash[31] >> 4 == 0, "at least 4 leading zero bits");
        }
    }

    #[test]
    fn bm1370_nonces_carry_the_chip_in_the_swapped_word() {
        let mut chain = Chain::new(Model::BM1370, 4);
        chain.set_reset(false);
        chain.receive(&command(0x52, 0, CHIP_ID, None));
        let r: Vec<u8> = chain.tx.drain(..).collect();
        assert_eq!(r.len(), 4 * 9);
        assert_eq!(r[2..4], [0x13, 0x70]);
        chain.receive(&command(0x53, 0, 0, None));
        for i in 0..4u8 {
            chain.receive(&command(0x40, i * 64, 0, None));
        }
        chain.receive(&command(
            0x51,
            0,
            MIDSTATE_CALC,
            Some(0x9000_0000 | 0x1fffe000 >> 13),
        ));
        // job id 5, below 16
        let mut f = vec![0x55, 0xaa, CMD_JOB, 0x56, 5 << 3, 0x01, 0, 0, 0, 0];
        f.resize(82, 0x22);
        f.extend(0x2000_0000u32.to_le_bytes());
        let crc = crc16(&f[2..]);
        f.extend(crc.to_be_bytes());
        chain.receive(&f);
        chain.easy_bits = Some(4);
        chain.hash_budget = 4 * 256;
        chain.update();
        let r: Vec<u8> = chain.tx.drain(..).collect();
        assert!(!r.is_empty());
        let job = &chain.jobs[&5];
        let mut chips = std::collections::BTreeSet::new();
        for resp in r.chunks(11) {
            assert_eq!(crc5(&resp[2..]), 0);
            assert_eq!(resp[7] >> 4, 5, "job id");
            let nonce = u32::from_le_bytes(resp[2..6].try_into().unwrap());
            let addr = (nonce.swap_bytes() >> 17) & 0xff;
            assert_eq!(addr % 64, 0, "a chip's address");
            chips.insert(addr);
            let bits = u32::from(u16::from_be_bytes([resp[8], resp[9]])) << 13;
            let mut h = job.header;
            h[0..4].copy_from_slice(&(0x2000_0000 | bits).to_le_bytes());
            h[76..80].copy_from_slice(&nonce.to_le_bytes());
            let hash = Sha256::digest(Sha256::digest(h));
            assert!(hash[31] >> 4 == 0, "at least 4 leading zero bits");
        }
        assert_eq!(chips.len(), 4, "every chip finds nonces");
    }
}
