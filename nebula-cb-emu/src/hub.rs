//! What the NUCLEO's USB port reaches: `nebula-usb-hub`'s full-speed hub and
//! the hashboards' RP2040s on its ports, or one RP2040 alone, on the OTG
//! FS's root port.

use nebula_usb_hub::{Bus, Handshake as HubHandshake};
use stm32h7_rax::devices::otg::{Handshake, UsbBus};

pub use nebula_usb_hub::{Direct, Hub, Plugs, Rp2040Port, plugs};

/// A hub's bus, or a board's, on the OTG FS's root port.
pub struct OnOtg(pub Box<dyn Bus>);

fn convert(h: HubHandshake) -> Handshake {
    match h {
        HubHandshake::Ack => Handshake::Ack,
        HubHandshake::Nak => Handshake::Nak,
        HubHandshake::Stall => Handshake::Stall,
        HubHandshake::Data(d, data1) => Handshake::Data(d, data1),
        HubHandshake::Timeout => Handshake::Timeout,
    }
}

impl UsbBus for OnOtg {
    fn attached(&mut self) -> bool {
        self.0.attached()
    }

    fn reset(&mut self) {
        self.0.reset();
    }

    fn frame(&mut self, frame: u16) {
        self.0.frame(frame);
    }

    fn setup(&mut self, address: u8, ep: u8, packet: [u8; 8]) -> Handshake {
        convert(self.0.setup(address, ep, packet))
    }

    fn transact_out(&mut self, address: u8, ep: u8, data: &[u8], data1: bool) -> Handshake {
        convert(self.0.transact_out(address, ep, data, data1))
    }

    fn transact_in(&mut self, address: u8, ep: u8) -> Handshake {
        convert(self.0.transact_in(address, ep))
    }
}
