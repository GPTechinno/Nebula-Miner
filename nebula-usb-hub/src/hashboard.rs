//! The hashboards a control board emulator puts on its port: an emberOne/00
//! (its RP2040 on rp2040-rax), a Forge Axe (its RP2350 on rp2350-rax), a
//! HashHammer (an RP2040 on rp2040-rax in its module's place) or a
//! NerdQAxe++ (a Pico on rp2040-rax in its display module's place), each
//! with its USB driven by the control board's host; and what a window shows
//! of each.

use nebula_emu_common::bm13xx::Stats;
use nebula_hb_emberone_emu::{emberone::EmberOne, view as emberone_view};
use nebula_hb_forgeaxe_emu::{forgeaxe::ForgeAxe, view as forgeaxe_view};
pub use nebula_hb_hashhammer_emu::hashhammer::Model as HashHammerModel;
use nebula_hb_hashhammer_emu::{hashhammer::HashHammer, view as hashhammer_view};
use nebula_hb_nerdqaxe_emu::{nerdqaxe::NerdQAxe, view as nerdqaxe_view};

use crate::{Device, Rp2040Port, Rp2350Port};

pub enum Hashboard {
    EmberOne(Box<EmberOne>),
    ForgeAxe(Box<ForgeAxe>),
    HashHammer(Box<HashHammer>),
    NerdQAxe(Box<NerdQAxe>),
}

impl Hashboard {
    /// An emberOne/00 booted by the RP2040's boot ROM `rom`, with `elf` in its
    /// flash, `unique_id` its flash's unique ID.
    pub fn emberone(rom: Vec<u8>, elf: &[u8], unique_id: u64) -> Result<Self, String> {
        let board = EmberOne::new(rom, elf, unique_id)?;
        board.chip.periph().usb.external_host = true;
        Ok(Self::EmberOne(Box::new(board)))
    }

    /// A Forge Axe with `elf` in its flash, `chip_id` its RP2350's.
    pub fn forgeaxe(elf: &[u8], chip_id: u64) -> Result<Self, String> {
        let board = ForgeAxe::new(elf, chip_id)?;
        board.chip.periph().usb.external_host = true;
        Ok(Self::ForgeAxe(Box::new(board)))
    }

    /// The HashHammer `model` booted by the RP2040's boot ROM `rom`, with `elf`
    /// in its module's flash, `unique_id` its flash's unique ID; its 12 V on.
    pub fn hashhammer(
        model: HashHammerModel,
        rom: Vec<u8>,
        elf: &[u8],
        unique_id: u64,
    ) -> Result<Self, String> {
        let board = HashHammer::new(model, rom, elf, unique_id)?;
        board.chip.periph().usb.external_host = true;
        Ok(Self::HashHammer(Box::new(board)))
    }

    /// A NerdQAxe++ booted by the RP2040's boot ROM `rom`, with `elf` in its
    /// Pico's flash, `unique_id` its flash's unique ID; its 12 V on.
    pub fn nerdqaxe(rom: Vec<u8>, elf: &[u8], unique_id: u64) -> Result<Self, String> {
        let board = NerdQAxe::new(rom, elf, unique_id)?;
        board.chip.periph().usb.external_host = true;
        Ok(Self::NerdQAxe(Box::new(board)))
    }

    /// The board's design.
    pub fn name(&self) -> &'static str {
        match self {
            Self::EmberOne(_) => "emberOne/00",
            Self::ForgeAxe(_) => "Forge Axe",
            Self::HashHammer(b) => b.model().name(),
            Self::NerdQAxe(_) => "NerdQAxe++",
        }
    }

    /// What its chain did since it was made.
    pub fn chain_stats(&self) -> Stats {
        match self {
            Self::EmberOne(b) => b.chain.stats(),
            Self::ForgeAxe(b) => b.chain.stats(),
            Self::HashHammer(b) => b.chain.stats(),
            Self::NerdQAxe(b) => b.chain.stats(),
        }
    }

    /// Its chips return every hash with `bits` leading zero bits or more
    /// (`None`: those their ticket mask asks).
    pub fn set_easy_bits(&mut self, bits: Option<u32>) {
        match self {
            Self::EmberOne(b) => b.chain.set_easy_bits(bits),
            Self::ForgeAxe(b) => b.chain.set_easy_bits(bits),
            Self::HashHammer(b) => b.chain.set_easy_bits(bits),
            Self::NerdQAxe(b) => b.chain.set_easy_bits(bits),
        }
    }

    /// The hashes the host computes for its chips at each exchange.
    pub fn set_hash_budget(&mut self, hashes: u64) {
        match self {
            Self::EmberOne(b) => b.line.hash_budget = hashes,
            Self::ForgeAxe(b) => b.line.hash_budget = hashes,
            Self::HashHammer(b) => b.line.hash_budget = hashes,
            Self::NerdQAxe(b) => b.line.hash_budget = hashes,
        }
    }

    /// Runs rax's fast loop.
    pub fn set_fast(&mut self, on: bool) {
        match self {
            Self::EmberOne(b) => b.chip.set_fast(on),
            Self::ForgeAxe(b) => b.chip.set_fast(on),
            Self::HashHammer(b) => b.chip.set_fast(on),
            Self::NerdQAxe(b) => b.chip.set_fast(on),
        }
    }

    /// Runs the board for `duration` ps; why it stopped, if it did.
    pub fn run_for(&mut self, duration: u64) -> Option<String> {
        match self {
            Self::EmberOne(b) => b.run_for(duration).map(|e| format!("{e:?}")),
            Self::ForgeAxe(b) => b.run_for(duration).map(|e| format!("{e:?}")),
            Self::HashHammer(b) => b.run_for(duration).map(|e| format!("{e:?}")),
            Self::NerdQAxe(b) => b.run_for(duration).map(|e| format!("{e:?}")),
        }
    }

    /// The bytes of RTT up buffer `channel` of the control block at
    /// `control_block`, since the last read.
    pub fn rtt_read(&mut self, control_block: u32, channel: u32) -> Vec<u8> {
        match self {
            Self::EmberOne(b) => b.chip.rtt_read(control_block, channel),
            Self::ForgeAxe(b) => b.chip.rtt_read(control_block, channel),
            Self::HashHammer(b) => b.chip.rtt_read(control_block, channel),
            Self::NerdQAxe(b) => b.chip.rtt_read(control_block, channel),
        }
    }

    /// What the USB device noted since the last take.
    pub fn usb_notes(&self) -> Vec<String> {
        match self {
            Self::EmberOne(b) => b.chip.periph().usb.take_notes(),
            Self::ForgeAxe(b) => b.chip.periph().usb.take_notes(),
            Self::HashHammer(b) => b.chip.periph().usb.take_notes(),
            Self::NerdQAxe(b) => b.chip.periph().usb.take_notes(),
        }
    }

    /// The USB address the host gave it, 0 before.
    pub fn usb_address(&self) -> u8 {
        match self {
            Self::EmberOne(b) => b.chip.periph().usb.dev.address(),
            Self::ForgeAxe(b) => b.chip.periph().usb.dev.address(),
            Self::HashHammer(b) => b.chip.periph().usb.dev.address(),
            Self::NerdQAxe(b) => b.chip.periph().usb.dev.address(),
        }
    }

    /// Its USB device, for a bus.
    pub fn port(&self) -> Box<dyn Device> {
        match self {
            Self::EmberOne(b) => Box::new(Rp2040Port(b.chip.periph_handle())),
            Self::ForgeAxe(b) => Box::new(Rp2350Port(b.chip.periph_handle())),
            Self::HashHammer(b) => Box::new(Rp2040Port(b.chip.periph_handle())),
            Self::NerdQAxe(b) => Box::new(Rp2040Port(b.chip.periph_handle())),
        }
    }
}

/// What a window shows of a hashboard.
#[derive(Clone, Debug)]
pub enum View {
    EmberOne(emberone_view::BoardView),
    ForgeAxe(forgeaxe_view::BoardView),
    HashHammer(hashhammer_view::BoardView),
    NerdQAxe(nerdqaxe_view::BoardView),
}

impl Default for View {
    fn default() -> Self {
        Self::EmberOne(emberone_view::BoardView::default())
    }
}

/// Takes a hashboard's view.
pub enum Viewer {
    EmberOne(emberone_view::Viewer),
    ForgeAxe(forgeaxe_view::Viewer),
    HashHammer(hashhammer_view::Viewer),
    NerdQAxe(nerdqaxe_view::Viewer),
}

impl Viewer {
    pub fn of(board: &Hashboard) -> Self {
        match board {
            Hashboard::EmberOne(_) => Self::EmberOne(Default::default()),
            Hashboard::ForgeAxe(_) => Self::ForgeAxe(Default::default()),
            Hashboard::HashHammer(_) => Self::HashHammer(Default::default()),
            Hashboard::NerdQAxe(_) => Self::NerdQAxe(Default::default()),
        }
    }

    pub fn view(&mut self, board: &Hashboard) -> View {
        match (self, board) {
            (Self::EmberOne(v), Hashboard::EmberOne(b)) => View::EmberOne(v.view(b)),
            (Self::ForgeAxe(v), Hashboard::ForgeAxe(b)) => View::ForgeAxe(v.view(b)),
            (Self::HashHammer(v), Hashboard::HashHammer(b)) => View::HashHammer(v.view(b)),
            (Self::NerdQAxe(v), Hashboard::NerdQAxe(b)) => View::NerdQAxe(v.view(b)),
            (viewer, board) => {
                *viewer = Self::of(board);
                viewer.view(board)
            }
        }
    }
}
