//! What a control board emulator puts on its USB host port: a full-speed hub
//! and the hashboards' chips on its ports ([`Hub`]), or one alone
//! ([`Direct`]): an RP2040 (rp2040-rax, [`Rp2040Port`]) or an RP2350
//! (rp2350-rax, [`Rp2350Port`]), each a [`Device`]. The boards themselves, an
//! emberOne/00, a Forge Axe, a HashHammer 4x70 v2 or a NerdQAxe++, are
//! [`hashboard::Hashboard`]s.
//!
//! Both are a [`Bus`]: what a host controller's root port reaches, at full
//! speed, transaction by transaction. Each emulator adapts it to its SoC's
//! own USB host model, whose bus trait has the same shape.
//!
//! The hub answers the standard requests (descriptors, address,
//! configuration, status) and the hub class's (hub descriptor, hub and port
//! status, port features), and reports its ports' changes on its interrupt
//! endpoint. A port's reset lasts 10 frames. Transactions to another address
//! go to the device of an enabled port that has it. A device is on its port
//! while it is plugged in ([`Plugs`]) and its pull-up is on. The hub, or the
//! board alone, is on the root port while the host port's VBUS is on.

pub mod hashboard;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

const MPS0: usize = 64;
/// Frames a port reset lasts.
const RESET_FRAMES: u8 = 10;
/// The hub's ports, at most.
pub const MAX_PORTS: usize = 7;

/// A device's answer to a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handshake {
    Ack,
    Nak,
    Stall,
    /// IN data, and whether it came as DATA1.
    Data(Vec<u8>, bool),
    /// No answer: no device at that address, or not listening.
    Timeout,
}

/// What a host's root port reaches, at full speed.
pub trait Bus: Send {
    /// A device pulls the port's D+ up.
    fn attached(&mut self) -> bool;
    /// The port resets the bus.
    fn reset(&mut self);
    /// A start of frame, `frame` its number.
    fn frame(&mut self, frame: u16) {
        let _ = frame;
    }
    /// A SETUP transaction to endpoint `ep` of the device at `address`.
    fn setup(&mut self, address: u8, ep: u8, packet: [u8; 8]) -> Handshake;
    /// An OUT transaction carrying `data` as DATA1 or DATA0.
    fn transact_out(&mut self, address: u8, ep: u8, data: &[u8], data1: bool) -> Handshake;
    /// An IN transaction.
    fn transact_in(&mut self, address: u8, ep: u8) -> Handshake;
}

/// Whether each port's cable is plugged in, set by the board's user.
pub type Plugs = Arc<[AtomicBool]>;

/// Every one of `n` ports plugged in.
pub fn plugs(n: usize) -> Plugs {
    (0..n).map(|_| AtomicBool::new(true)).collect()
}

/// A USB device on a port, as a bus reaches it.
pub trait Device: Send {
    /// It pulls D+ up.
    fn attached(&self) -> bool;
    fn address(&self) -> u8;
    /// The bus resets it.
    fn reset(&self);
    fn setup(&self, packet: [u8; 8]) -> Handshake;
    fn transact_in(&self, ep: u8) -> Handshake;
    fn transact_out(&self, ep: u8, data: &[u8], data1: bool) -> Handshake;
}

/// The USB device of a chip whose emulator shares rp2040-rax's USB model.
macro_rules! rp_port {
    ($(#[$doc:meta])* $name:ident, $soc:ident) => {
        $(#[$doc])*
        pub struct $name(pub Arc<Mutex<$soc::devices::Peripherals>>);

        impl $name {
            fn with<T>(&self, f: impl FnOnce(&mut $soc::devices::usb::Device) -> T) -> T {
                let mut p = self.0.lock().unwrap_or_else(|e| e.into_inner());
                f(&mut p.usb.dev)
            }

            fn convert(h: $soc::devices::usb::Handshake) -> Handshake {
                use $soc::devices::usb::Handshake as H;
                match h {
                    H::Data(d, pid) => Handshake::Data(d, pid),
                    H::Ack => Handshake::Ack,
                    H::Nak => Handshake::Nak,
                    H::Stall => Handshake::Stall,
                    H::Timeout => Handshake::Timeout,
                }
            }
        }

        impl Device for $name {
            fn attached(&self) -> bool {
                self.with(|d| d.pullup())
            }

            fn address(&self) -> u8 {
                self.with(|d| d.address())
            }

            fn reset(&self) {
                self.with(|d| d.bus_reset());
            }

            fn setup(&self, packet: [u8; 8]) -> Handshake {
                self.with(|d| d.setup(packet));
                Handshake::Ack
            }

            fn transact_in(&self, ep: u8) -> Handshake {
                Self::convert(self.with(|d| d.transact_in(ep)))
            }

            fn transact_out(&self, ep: u8, data: &[u8], data1: bool) -> Handshake {
                Self::convert(self.with(|d| d.transact_out(ep, data, data1)))
            }
        }
    };
}

rp_port!(
    /// An RP2040's USB device (rp2040-rax), as a bus reaches it.
    Rp2040Port,
    rp2040_rax
);
rp_port!(
    /// An RP2350's USB device (rp2350-rax), as a bus reaches it.
    Rp2350Port,
    rp2350_rax
);

/// One device on the port, without a hub.
pub struct Direct {
    pub device: Box<dyn Device>,
    /// VBUS is on.
    pub vbus: Arc<AtomicBool>,
    pub plugs: Plugs,
}

impl Bus for Direct {
    fn attached(&mut self) -> bool {
        self.vbus.load(Ordering::Relaxed)
            && self.plugs[0].load(Ordering::Relaxed)
            && self.device.attached()
    }

    fn reset(&mut self) {
        self.device.reset();
    }

    fn setup(&mut self, address: u8, ep: u8, packet: [u8; 8]) -> Handshake {
        if address != self.device.address() || ep != 0 {
            return Handshake::Timeout;
        }
        self.device.setup(packet)
    }

    fn transact_out(&mut self, address: u8, ep: u8, data: &[u8], data1: bool) -> Handshake {
        if address != self.device.address() {
            return Handshake::Timeout;
        }
        self.device.transact_out(ep, data, data1)
    }

    fn transact_in(&mut self, address: u8, ep: u8) -> Handshake {
        if address != self.device.address() {
            return Handshake::Timeout;
        }
        self.device.transact_in(ep)
    }
}

#[derive(Default)]
struct Port {
    device: Option<Box<dyn Device>>,
    power: bool,
    connected: bool,
    enabled: bool,
    /// Frames left of the reset.
    resetting: u8,
    c_connection: bool,
    c_enable: bool,
    c_reset: bool,
}

impl Port {
    fn status(&self) -> [u8; 4] {
        let mut status = 0u16;
        if self.connected {
            status |= 1;
        }
        if self.enabled {
            status |= 1 << 1;
        }
        if self.resetting > 0 {
            status |= 1 << 4;
        }
        if self.power {
            status |= 1 << 8;
        }
        let mut change = 0u16;
        if self.c_connection {
            change |= 1;
        }
        if self.c_enable {
            change |= 1 << 1;
        }
        if self.c_reset {
            change |= 1 << 4;
        }
        let [a, b] = status.to_le_bytes();
        let [c, d] = change.to_le_bytes();
        [a, b, c, d]
    }

    fn changed(&self) -> bool {
        self.c_connection || self.c_enable || self.c_reset
    }
}

/// A control transfer to the hub.
enum Control {
    /// Data for the host, how much went, the next PID.
    In(Vec<u8>, usize, bool),
    /// A request without data, done at its status stage.
    NoData(Option<u8>),
    Stall,
}

/// A full-speed hub of up to seven ports, self powered, power switched per
/// port.
pub struct Hub {
    address: u8,
    configuration: u8,
    ports: Vec<Port>,
    control: Option<Control>,
    /// The interrupt endpoint's next PID.
    interrupt_data1: bool,
    /// VBUS is on.
    pub vbus: Arc<AtomicBool>,
    plugs: Plugs,
    pub notes: Arc<Mutex<Vec<String>>>,
}

impl Hub {
    pub fn new(devices: Vec<Box<dyn Device>>, vbus: Arc<AtomicBool>, plugs: Plugs) -> Self {
        assert!(devices.len() <= MAX_PORTS, "seven ports at most");
        Self {
            address: 0,
            configuration: 0,
            ports: devices
                .into_iter()
                .map(|d| Port {
                    device: Some(d),
                    ..Port::default()
                })
                .collect(),
            control: None,
            interrupt_data1: false,
            vbus,
            plugs,
            notes: Default::default(),
        }
    }

    fn note(&self, s: String) {
        self.notes.lock().unwrap().push(s);
    }

    fn device_descriptor() -> Vec<u8> {
        vec![
            18, 1, 0x00, 0x02, // USB 2.0
            0x09, 0, 0, // hub, full speed
            MPS0 as u8, 0x09, 0x12, 0x01, 0x00, // pid.codes test VID, PID 1
            0x00, 0x01, // release 1.00
            0, 0, 0, // no strings
            1,
        ]
    }

    fn config_descriptor(&self) -> Vec<u8> {
        let mut d = vec![
            9, 2, 25, 0, 1, 1, 0, 0xE0, 0, // self powered
            9, 4, 0, 0, 1, 0x09, 0, 0, 0, // the hub interface
            7, 5, 0x81, 0x03, 1, 0, 255, // its interrupt IN endpoint 1, 255 ms
        ];
        d[2] = d.len() as u8;
        d
    }

    fn hub_descriptor(&self) -> Vec<u8> {
        vec![
            9,
            0x29,
            self.ports.len() as u8,
            0x09, // per-port power switching and over-current protection
            0x00,
            5, // 10 ms from power on to power good
            0,
            0x00, // every device removable
            0xFF, // port power control mask
        ]
    }

    /// Answers a SETUP: the transfer that follows.
    fn request(&mut self, s: [u8; 8]) -> Control {
        let (kind, request) = (s[0], s[1]);
        let value = u16::from_le_bytes([s[2], s[3]]);
        let index = u16::from_le_bytes([s[4], s[5]]) as usize;
        let length = u16::from_le_bytes([s[6], s[7]]) as usize;
        let data_in = |mut d: Vec<u8>| {
            d.truncate(length);
            Control::In(d, 0, true)
        };
        let port = index.checked_sub(1).filter(|&i| i < self.ports.len());
        match (kind, request) {
            // GET_DESCRIPTOR: device, configuration
            (0x80, 6) => match value >> 8 {
                1 => data_in(Self::device_descriptor()),
                2 => data_in(self.config_descriptor()),
                _ => Control::Stall,
            },
            // GET_STATUS of the device: self powered
            (0x80, 0) => data_in(vec![1, 0]),
            (0x80, 8) => data_in(vec![self.configuration]),
            (0x00, 5) => Control::NoData(Some(value as u8)),
            (0x00, 9) => {
                self.configuration = value as u8;
                self.interrupt_data1 = false;
                Control::NoData(None)
            }
            // the hub descriptor
            (0xA0, 6) if value >> 8 == 0x29 => data_in(self.hub_descriptor()),
            // GET_STATUS of the hub, of a port
            (0xA0, 0) => data_in(vec![0, 0, 0, 0]),
            (0xA3, 0) => match port {
                Some(i) => data_in(self.ports[i].status().to_vec()),
                None => Control::Stall,
            },
            // CLEAR_FEATURE of the hub
            (0x20, 1) => Control::NoData(None),
            // SET_FEATURE, CLEAR_FEATURE of a port
            (0x23, 3) | (0x23, 1) => {
                let Some(i) = port else {
                    return Control::Stall;
                };
                self.port_feature(i, request == 3, value);
                Control::NoData(None)
            }
            _ => {
                self.note(format!("hub: request {s:02x?} not supported"));
                Control::Stall
            }
        }
    }

    fn port_feature(&mut self, i: usize, set: bool, feature: u16) {
        let p = &mut self.ports[i];
        match (set, feature) {
            // PORT_RESET
            (true, 4) => {
                if p.connected {
                    p.resetting = RESET_FRAMES;
                    p.enabled = false;
                    if let Some(d) = &p.device {
                        d.reset();
                    }
                }
            }
            // PORT_POWER
            (true, 8) => p.power = true,
            (false, 8) => {
                p.power = false;
                p.enabled = false;
            }
            // PORT_ENABLE
            (false, 1) => p.enabled = false,
            (false, 16) => p.c_connection = false,
            (false, 17) => p.c_enable = false,
            (false, 20) => p.c_reset = false,
            _ => {}
        }
    }

    /// The enabled port's device that has `address`.
    fn device(&self, address: u8) -> Option<&dyn Device> {
        self.ports
            .iter()
            .filter(|p| p.enabled)
            .filter_map(|p| p.device.as_deref())
            .find(|d| d.address() == address)
    }
}

impl Bus for Hub {
    fn attached(&mut self) -> bool {
        self.vbus.load(Ordering::Relaxed)
    }

    fn reset(&mut self) {
        self.address = 0;
        self.configuration = 0;
        self.control = None;
        for p in &mut self.ports {
            p.power = false;
            p.enabled = false;
            p.connected = false;
            p.resetting = 0;
            p.c_connection = false;
            p.c_enable = false;
            p.c_reset = false;
        }
    }

    fn frame(&mut self, _frame: u16) {
        for i in 0..self.ports.len() {
            let plugged = self.plugs.get(i).is_some_and(|p| p.load(Ordering::Relaxed));
            let p = &mut self.ports[i];
            let connected = plugged && p.power && p.device.as_ref().is_some_and(|d| d.attached());
            if connected != p.connected {
                p.connected = connected;
                p.c_connection = true;
                if !connected && p.enabled {
                    p.enabled = false;
                    p.c_enable = true;
                }
            }
            if p.resetting > 0 {
                p.resetting -= 1;
                if p.resetting == 0 {
                    p.enabled = p.connected;
                    p.c_reset = true;
                }
            }
        }
    }

    fn setup(&mut self, address: u8, ep: u8, packet: [u8; 8]) -> Handshake {
        if address == self.address {
            if ep != 0 {
                return Handshake::Stall;
            }
            self.control = Some(self.request(packet));
            return Handshake::Ack;
        }
        match self.device(address) {
            Some(d) => d.setup(packet),
            None => Handshake::Timeout,
        }
    }

    fn transact_in(&mut self, address: u8, ep: u8) -> Handshake {
        if address != self.address {
            return match self.device(address) {
                Some(d) => d.transact_in(ep),
                None => Handshake::Timeout,
            };
        }
        match ep {
            0 => match self.control.as_mut() {
                Some(Control::In(data, sent, data1)) => {
                    let n = (data.len() - *sent).min(MPS0);
                    let chunk = data[*sent..*sent + n].to_vec();
                    *sent += n;
                    let pid = *data1;
                    *data1 = !*data1;
                    Handshake::Data(chunk, pid)
                }
                // the status stage of a request without data
                Some(Control::NoData(address)) => {
                    if let Some(a) = *address {
                        self.address = a;
                    }
                    self.control = None;
                    Handshake::Data(Vec::new(), true)
                }
                Some(Control::Stall) | None => Handshake::Stall,
            },
            1 if self.configuration != 0 => {
                // a bit per port that changed, from bit 1
                let bitmap = self
                    .ports
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.changed())
                    .fold(0u8, |b, (i, _)| b | (1 << (i + 1)));
                if bitmap == 0 {
                    return Handshake::Nak;
                }
                let pid = self.interrupt_data1;
                self.interrupt_data1 = !pid;
                Handshake::Data(vec![bitmap], pid)
            }
            _ => Handshake::Stall,
        }
    }

    fn transact_out(&mut self, address: u8, ep: u8, data: &[u8], data1: bool) -> Handshake {
        if address != self.address {
            return match self.device(address) {
                Some(d) => d.transact_out(ep, data, data1),
                None => Handshake::Timeout,
            };
        }
        match self.control {
            // the status stage of a request with IN data
            Some(Control::In(..)) => {
                self.control = None;
                Handshake::Ack
            }
            Some(Control::Stall) => Handshake::Stall,
            _ => Handshake::Ack,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub(ports: usize) -> Hub {
        Hub::new(Vec::new(), Arc::new(AtomicBool::new(true)), plugs(ports))
    }

    /// A control read of the hub at `address`: its SETUP, its data, its
    /// status stage.
    fn read(hub: &mut Hub, address: u8, setup: [u8; 8]) -> Vec<u8> {
        assert_eq!(hub.setup(address, 0, setup), Handshake::Ack);
        let mut data = Vec::new();
        let mut data1 = true;
        loop {
            match hub.transact_in(address, 0) {
                Handshake::Data(d, pid) => {
                    assert_eq!(pid, data1);
                    data1 = !data1;
                    let short = d.len() < MPS0;
                    data.extend(d);
                    if short {
                        break;
                    }
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(hub.transact_out(address, 0, &[], true), Handshake::Ack);
        data
    }

    /// A request without data to the hub at `address`.
    fn order(hub: &mut Hub, address: u8, setup: [u8; 8]) {
        assert_eq!(hub.setup(address, 0, setup), Handshake::Ack);
        assert_eq!(
            hub.transact_in(address, 0),
            Handshake::Data(Vec::new(), true)
        );
    }

    #[test]
    fn the_hub_takes_its_address_and_describes_itself() {
        let mut hub = hub(0);
        assert!(hub.attached());
        let device = read(&mut hub, 0, [0x80, 6, 0, 1, 0, 0, 18, 0]);
        assert_eq!((device[4], device[7]), (0x09, 64));
        order(&mut hub, 0, [0, 5, 3, 0, 0, 0, 0, 0]);
        assert_eq!(hub.setup(0, 0, [0; 8]), Handshake::Timeout);
        let config = read(&mut hub, 3, [0x80, 6, 0, 2, 0, 0, 255, 0]);
        assert_eq!(config.len(), 25);
        order(&mut hub, 3, [0, 9, 1, 0, 0, 0, 0, 0]);
        let descriptor = read(&mut hub, 3, [0xA0, 6, 0, 0x29, 0, 0, 9, 0]);
        assert_eq!(descriptor[2], 0, "no ports");
        hub.vbus.store(false, Ordering::Relaxed);
        assert!(!hub.attached());
    }

    #[test]
    fn a_port_without_a_device_stays_empty() {
        let mut hub = Hub::new(Vec::new(), Arc::new(AtomicBool::new(true)), plugs(1));
        hub.ports.push(Port::default());
        order(&mut hub, 0, [0, 5, 1, 0, 0, 0, 0, 0]);
        order(&mut hub, 1, [0, 9, 1, 0, 0, 0, 0, 0]);
        // port 1 powered: nothing connects, nothing changes
        order(&mut hub, 1, [0x23, 3, 8, 0, 1, 0, 0, 0]);
        hub.frame(1);
        assert_eq!(hub.transact_in(1, 1), Handshake::Nak);
        let status = read(&mut hub, 1, [0xA3, 0, 0, 0, 1, 0, 4, 0]);
        assert_eq!(status, vec![0, 1, 0, 0], "powered, not connected");
    }
}
