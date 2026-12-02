//! postcard-rpc frames to and from a hashboard: a header (the message's key
//! and a sequence number) then the message in postcard. On USB a frame is one
//! bulk transfer.

use nebula_hicd::Info;
use postcard_rpc::{
    Endpoint, Key, Topic,
    header::{VarHeader, VarKey, VarSeq},
    standard_icd::{ERROR_KEY, LoggingTopic, WireError},
};
use serde::{Deserialize, Serialize};

/// The longest frame either side sends.
pub const MAX_FRAME: usize = 256;

fn encode<B: Serialize + ?Sized>(key: Key, seq: u32, body: &B, buf: &mut [u8]) -> Option<usize> {
    let header = VarHeader {
        key: VarKey::Key8(key),
        seq_no: VarSeq::from(seq),
    };
    let (used, rest) = header.write_to_slice(buf)?;
    let head = used.len();
    let body = postcard::to_slice(body, rest).ok()?;
    Some(head + body.len())
}

/// A request to endpoint `E` into `buf`; its length.
pub fn request<E: Endpoint>(seq: u32, req: &E::Request, buf: &mut [u8]) -> Option<usize>
where
    E::Request: Serialize,
{
    encode(E::REQ_KEY, seq, req, buf)
}

/// A message on topic `T` into `buf`; its length.
pub fn topic<T: Topic>(seq: u32, msg: &T::Message, buf: &mut [u8]) -> Option<usize>
where
    T::Message: Serialize,
{
    encode(T::TOPIC_KEY, seq, msg, buf)
}

/// A frame from the hashboard.
pub struct Incoming<'a> {
    pub header: VarHeader,
    pub body: &'a [u8],
}

impl<'a> Incoming<'a> {
    pub fn parse(frame: &'a [u8]) -> Option<Self> {
        let (header, body) = VarHeader::take_from_slice(frame)?;
        Some(Self { header, body })
    }

    pub fn seq(&self) -> u32 {
        i32::from(self.header.seq_no) as u32
    }

    fn keyed<T: Deserialize<'a>>(&self, key: Key) -> Option<T> {
        if self.header.key != VarKey::Key8(key) {
            return None;
        }
        postcard::from_bytes(self.body).ok()
    }

    /// The response of endpoint `E`, if it is one.
    pub fn response<E: Endpoint>(&self) -> Option<E::Response>
    where
        E::Response: Deserialize<'a>,
    {
        self.keyed(E::RESP_KEY)
    }

    /// The board's [`Info`] (it borrows the frame).
    pub fn info(&self) -> Option<Info<'a>> {
        self.keyed(<nebula_hicd::GetInfoEndpoint as Endpoint>::RESP_KEY)
    }

    /// A message of topic `T`, if it is one.
    pub fn topic<T: Topic>(&self) -> Option<T::Message>
    where
        T::Message: Deserialize<'a> + Sized,
    {
        self.keyed(T::TOPIC_KEY)
    }

    /// The board's answer that it could not handle a request.
    pub fn error(&self) -> Option<WireError> {
        self.keyed(ERROR_KEY)
    }

    /// A line the board logged.
    pub fn log(&self) -> Option<&'a str> {
        self.keyed(LoggingTopic::TOPIC_KEY)
    }
}
