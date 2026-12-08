//! The IP101GRI Ethernet PHY at MDIO address 1: the IEEE 802.3 clause 22
//! registers with its identifier, auto-negotiation settling on 100 Mbit/s
//! full duplex, its link up. It answers only while it runs, powered by the
//! 3.3 V rail and out of reset (RESET_N high); otherwise MDIO reads all ones.
//! It starts from its reset values each time it runs again.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use esp32p4_rax::devices::emac::{GenericPhy, Mdio};

pub const ADDRESS: u8 = 1;
/// PHYID1 and PHYID2.
const ID: u32 = 0x0243_0C54;

pub struct Ip101 {
    phy: GenericPhy,
    running: Arc<AtomicBool>,
    /// It ran at the last access.
    ran: bool,
}

impl Ip101 {
    /// The PHY, running while `running` holds.
    pub fn new(running: Arc<AtomicBool>) -> Self {
        Self {
            phy: GenericPhy::new(ADDRESS, ID),
            running,
            ran: false,
        }
    }

    /// Whether it runs now; a PHY that starts again has its reset values.
    fn runs(&mut self) -> bool {
        let running = self.running.load(Ordering::Relaxed);
        if running && !self.ran {
            self.phy = GenericPhy::new(ADDRESS, ID);
        }
        self.ran = running;
        running
    }
}

impl Mdio for Ip101 {
    fn read(&mut self, phy: u8, reg: u8) -> u16 {
        if !self.runs() {
            return 0xFFFF;
        }
        self.phy.read(phy, reg)
    }

    fn write(&mut self, phy: u8, reg: u8, value: u16) {
        if self.runs() {
            self.phy.write(phy, reg, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_answers_only_while_it_runs() {
        let running = Arc::new(AtomicBool::new(false));
        let mut phy = Ip101::new(running.clone());
        assert_eq!(phy.read(ADDRESS, 2), 0xFFFF);
        running.store(true, Ordering::Relaxed);
        assert_eq!(phy.read(ADDRESS, 2), 0x0243);
        assert_eq!(phy.read(ADDRESS, 3), 0x0C54);
        // BMSR: link up, auto-negotiation complete
        assert_eq!(phy.read(ADDRESS, 1) & 0x24, 0x24);
        assert_eq!(phy.read(0, 2), 0xFFFF);
    }

    #[test]
    fn it_starts_again_from_its_reset_values() {
        let running = Arc::new(AtomicBool::new(true));
        let mut phy = Ip101::new(running.clone());
        phy.write(ADDRESS, 4, 0x0061);
        assert_eq!(phy.read(ADDRESS, 4), 0x0061);
        running.store(false, Ordering::Relaxed);
        phy.write(ADDRESS, 4, 0x0021);
        assert_eq!(phy.read(ADDRESS, 4), 0xFFFF);
        running.store(true, Ordering::Relaxed);
        assert_eq!(phy.read(ADDRESS, 4), 0x01E1);
    }
}
