//! The CoreP4X's USB-C host port on the full-speed OTG's root port: what
//! `nebula-usb-hub` puts there (a hub and the hashboards on its ports, or
//! one hashboard alone), reached while the OTG drives the USB-C port's PHY
//! (the first full-speed PHY, GPIO24 and GPIO25: LP_SYS's USB_CTRL swapping
//! the OTG and the USB Serial/JTAG). The port's 5 V comes from the M5IOE1's
//! G4 (`CoreP4x::usb_c_5v`), which powers the hub, or the board's USB
//! interface alone.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use esp32p4_rax::devices::otg::{Handshake, UsbBus};
use nebula_usb_hub::{Bus, Handshake as HubHandshake};

/// What is plugged into the USB-C port, on the OTG's root port.
pub struct OnUsbC {
    pub bus: Box<dyn Bus>,
    /// The OTG drives the USB-C port's PHY.
    pub routed: Arc<AtomicBool>,
}

fn convert(h: HubHandshake) -> Handshake {
    match h {
        HubHandshake::Ack => Handshake::Ack,
        HubHandshake::Nak => Handshake::Nak,
        HubHandshake::Stall => Handshake::Stall,
        HubHandshake::Data(d, data1) => Handshake::Data(d, data1),
        HubHandshake::Timeout => Handshake::Timeout,
    }
}

impl UsbBus for OnUsbC {
    fn attached(&mut self) -> bool {
        self.routed.load(Ordering::Relaxed) && self.bus.attached()
    }

    fn reset(&mut self) {
        self.bus.reset();
    }

    fn frame(&mut self, frame: u16) {
        self.bus.frame(frame);
    }

    fn setup(&mut self, address: u8, ep: u8, packet: [u8; 8]) -> Handshake {
        convert(self.bus.setup(address, ep, packet))
    }

    fn transact_out(&mut self, address: u8, ep: u8, data: &[u8], data1: bool) -> Handshake {
        convert(self.bus.transact_out(address, ep, data, data1))
    }

    fn transact_in(&mut self, address: u8, ep: u8) -> Handshake {
        convert(self.bus.transact_in(address, ep))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus with a device that answers every transaction.
    struct Always;

    impl Bus for Always {
        fn attached(&mut self) -> bool {
            true
        }
        fn reset(&mut self) {}
        fn setup(&mut self, _: u8, _: u8, _: [u8; 8]) -> HubHandshake {
            HubHandshake::Ack
        }
        fn transact_out(&mut self, _: u8, _: u8, _: &[u8], _: bool) -> HubHandshake {
            HubHandshake::Nak
        }
        fn transact_in(&mut self, _: u8, _: u8) -> HubHandshake {
            HubHandshake::Data(vec![1, 2], true)
        }
    }

    #[test]
    fn the_port_is_reached_only_through_the_usb_c_phy() {
        let routed = Arc::new(AtomicBool::new(false));
        let mut port = OnUsbC {
            bus: Box::new(Always),
            routed: routed.clone(),
        };
        assert!(!port.attached());
        routed.store(true, Ordering::Relaxed);
        assert!(port.attached());
        assert_eq!(port.setup(0, 0, [0; 8]), Handshake::Ack);
        assert_eq!(port.transact_out(0, 1, &[], false), Handshake::Nak);
        assert_eq!(port.transact_in(0, 1), Handshake::Data(vec![1, 2], true));
    }
}
