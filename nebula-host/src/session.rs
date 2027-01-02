//! One hashboard, as the control board drives it, without I/O: it reads the
//! board's info and what its diagnosis found, starts its chain, sends it the
//! jobs it is given and asks for its status now and then. It has the board
//! diagnose itself when told to ([`Session::diagnose`]), and gives it the
//! power it may take ([`Session::set_power`]). The caller moves the frames
//! and the time:
//! [`Session::handle`] takes each frame from the board,
//! [`Session::poll_transmit`] gives the next frame for it, and
//! [`Session::next_event`] what happened.

use heapless::{Deque, String, Vec};
use nebula_hicd::{
    ChainConfig, ChainError, DiagConfig, DiagError, DiagState, DiagStatus, Envelope,
    GetDiagEndpoint, GetEnvelopeEndpoint, GetInfoEndpoint, GetPointEndpoint, GetStatusEndpoint,
    Job, JobTopic, Point, PowerError, SetPowerEndpoint, Share, ShareTopic, StartChainEndpoint,
    StartDiagEndpoint, Status, StopChainEndpoint,
};

use crate::link::{self, Incoming};

/// How long a request waits for its answer, ms.
const TIMEOUT_MS: u64 = 3_000;
/// The chain start: power, enumeration, frequency ramp (about a minute on
/// a chain of BM1370).
const START_TIMEOUT_MS: u64 = 300_000;
/// Between two status requests, ms.
pub const STATUS_PERIOD_MS: u64 = 5_000;
/// Before starting again a chain that failed, ms.
const RETRY_MS: u64 = 10_000;
/// Between two looks at a diagnosis, ms.
const DIAG_PERIOD_MS: u64 = 5_000;
/// The most points kept of a board's diagnosis.
pub const MAX_POINTS: usize = 32;

/// The board's info, owned.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardInfo {
    pub version: String<16>,
    /// The board's name.
    pub board: String<32>,
    /// Its chips' name.
    pub asic: String<16>,
    pub asic_cnt: u8,
}

/// `s`, cut to the characters that fit.
fn fit<const N: usize>(s: &str) -> String<N> {
    let mut out = String::new();
    for c in s.chars() {
        if out.push(c).is_err() {
            break;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Info(BoardInfo),
    /// The chain runs, with that many chips: jobs are taken.
    Started(u8),
    /// The chain did not start; another try comes later.
    StartFailed(ChainError),
    Status(Status),
    /// A nonce the chips found.
    Share(Share),
    /// The chain stopped, as asked or because it failed.
    Stopped,
    /// How the board's diagnosis goes on.
    Diag(DiagStatus),
    /// The diagnosis asked for did not start: the board mines again.
    DiagRefused(DiagError),
    /// What the board knows of itself was read: that many points.
    Points(u8),
    /// The board goes to the setting of this point for the power given, or to
    /// its own setting.
    Power(Option<Point>),
    /// The board does not take the power given, and keeps what it had.
    PowerRefused(PowerError),
    /// A request had no answer in time.
    Timeout,
    Log(String<64>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    Info,
    Envelope,
    Diag,
    Point,
    StartDiag,
    Power,
    Start,
    Status,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Asking for the board's info.
    Probe,
    /// Then for what it is designed for, and for its diagnosis.
    Learn,
    /// Then for the points of it, from this one on.
    Points(u8),
    /// The chain stops before a diagnosis, which then starts.
    BeforeDiag(DiagConfig),
    StartDiag(DiagConfig),
    /// The board diagnoses itself, looked at from then on.
    Diag {
        at_ms: u64,
    },
    /// The chain starts (now, or at that time after a failure).
    Start {
        at_ms: u64,
    },
    Running,
    /// Asked to stop: the chain stops and stays off.
    Stop,
    Off,
}

pub struct Session {
    config: ChainConfig,
    state: State,
    seq: u32,
    /// The request waiting for its answer: its sequence number, what it is,
    /// when it went.
    pending: Option<(u32, Request, u64)>,
    jobs: Deque<Job, 4>,
    next_status_ms: u64,
    events: Deque<Event, 16>,
    /// The power the board may take, and whether it has yet to be told.
    power: Option<u32>,
    tell_power: bool,
    /// The board did not know its chips when it was asked: asked again once
    /// its chain runs.
    ask_info: bool,
    pub info: Option<BoardInfo>,
    pub status: Option<Status>,
    /// What the board is designed for: `None` for a board that does not
    /// diagnose itself.
    pub envelope: Option<Envelope>,
    pub diag: Option<DiagStatus>,
    /// The points of its diagnosis, by increasing frequency.
    pub points: Vec<Point, MAX_POINTS>,
}

impl Session {
    pub fn new(config: ChainConfig) -> Self {
        Self {
            config,
            state: State::Probe,
            seq: 0,
            pending: None,
            jobs: Deque::new(),
            next_status_ms: 0,
            events: Deque::new(),
            power: None,
            tell_power: false,
            ask_info: false,
            info: None,
            status: None,
            envelope: None,
            diag: None,
            points: Vec::new(),
        }
    }

    /// The chain runs: jobs are taken.
    pub fn running(&self) -> bool {
        self.state == State::Running
    }

    /// Queues a job for the board, dropping the oldest one waiting when
    /// full; a clean job drops all of them. False while the chain is not
    /// running.
    pub fn send_job(&mut self, job: Job) -> bool {
        if !self.running() {
            return false;
        }
        if job.clean {
            self.jobs.clear();
        }
        if self.jobs.is_full() {
            self.jobs.pop_front();
        }
        let _ = self.jobs.push_back(job);
        true
    }

    /// Stops the chain and keeps it off.
    pub fn stop(&mut self) {
        self.state = State::Stop;
        self.jobs.clear();
    }

    /// Starts the chain again, with `config`; after the diagnosis if the
    /// board is at one, or once what it knows of itself is read.
    pub fn restart(&mut self, config: ChainConfig) {
        self.config = config;
        if matches!(
            self.state,
            State::Start { .. } | State::Running | State::Stop | State::Off
        ) {
            self.state = State::Start { at_ms: 0 };
        }
        self.jobs.clear();
    }

    /// Has the board diagnose itself, its chain stopped meanwhile and started
    /// again after. False for a board that does not know how.
    pub fn diagnose(&mut self, config: DiagConfig) -> bool {
        if self.envelope.is_none() {
            return false;
        }
        self.state = State::BeforeDiag(config);
        self.jobs.clear();
        true
    }

    pub fn diagnosing(&self) -> bool {
        matches!(
            self.state,
            State::BeforeDiag(_) | State::StartDiag(_) | State::Diag { .. }
        )
    }

    /// Gives the board the electrical power it may take, mW: it picks the
    /// setting that hashes the most for it. `None` for its own setting.
    /// False for a board that does not know how.
    pub fn set_power(&mut self, target_mw: Option<u32>) -> bool {
        if self.envelope.is_none() {
            return false;
        }
        self.power = target_mw;
        self.tell_power = true;
        true
    }

    pub fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn event(&mut self, e: Event) {
        if self.events.is_full() {
            self.events.pop_front();
        }
        let _ = self.events.push_back(e);
    }

    fn failed(&mut self, now_ms: u64) {
        self.state = State::Start {
            at_ms: now_ms + RETRY_MS,
        };
        self.jobs.clear();
    }

    /// A frame from the board.
    pub fn handle(&mut self, frame: &[u8], now_ms: u64) {
        let Some(msg) = Incoming::parse(frame) else {
            return;
        };
        if let Some(share) = msg.topic::<ShareTopic>() {
            self.event(Event::Share(share));
            return;
        }
        if let Some(line) = msg.log() {
            let mut s = String::new();
            for c in line.chars() {
                if s.push(c).is_err() {
                    break;
                }
            }
            self.event(Event::Log(s));
            return;
        }
        let Some((seq, request, _)) = self.pending else {
            return;
        };
        if msg.seq() != seq {
            return;
        }
        if msg.error().is_some() {
            self.pending = None;
            if self.state == State::Learn {
                // a board that does not diagnose itself
                self.envelope = None;
                self.state = State::Start { at_ms: 0 };
                return;
            }
            self.event(Event::Timeout);
            self.failed(now_ms);
            return;
        }
        match request {
            Request::Info => {
                let Some(info) = msg.info() else { return };
                let info = BoardInfo {
                    version: fit(info.version),
                    board: fit(info.board),
                    asic: fit(info.asic),
                    asic_cnt: info.asic_cnt,
                };
                self.info = Some(info.clone());
                self.event(Event::Info(info));
                // asked again once at most, by a chain that starts
                self.ask_info = false;
                if self.state == State::Probe {
                    self.state = State::Learn;
                }
            }
            Request::Envelope => {
                let Some(envelope) = msg.response::<GetEnvelopeEndpoint>() else {
                    return;
                };
                self.envelope = Some(envelope);
            }
            Request::Diag => {
                let Some(diag) = msg.response::<GetDiagEndpoint>() else {
                    return;
                };
                self.diag = Some(diag);
                self.event(Event::Diag(diag));
                if matches!(self.state, State::Learn | State::Diag { .. }) {
                    self.state = if diag.state == DiagState::Running {
                        State::Diag {
                            at_ms: now_ms + DIAG_PERIOD_MS,
                        }
                    } else {
                        self.points.clear();
                        State::Points(0)
                    };
                }
            }
            Request::Point => {
                let Some(point) = msg.response::<GetPointEndpoint>() else {
                    return;
                };
                if let State::Points(n) = self.state {
                    let more = point.is_some_and(|p| self.points.push(p).is_ok());
                    self.state = if more {
                        State::Points(n + 1)
                    } else {
                        self.event(Event::Points(self.points.len() as u8));
                        State::Start { at_ms: 0 }
                    };
                }
            }
            Request::StartDiag => {
                let Some(result) = msg.response::<StartDiagEndpoint>() else {
                    return;
                };
                if let State::StartDiag(_) = self.state {
                    self.state = match result {
                        Ok(()) => State::Diag { at_ms: now_ms },
                        Err(e) => {
                            self.event(Event::DiagRefused(e));
                            State::Start { at_ms: 0 }
                        }
                    };
                }
            }
            Request::Power => {
                let Some(result) = msg.response::<SetPowerEndpoint>() else {
                    return;
                };
                self.event(match result {
                    Ok(point) => Event::Power(point),
                    Err(e) => Event::PowerRefused(e),
                });
            }
            Request::Start => {
                let Some(result) = msg.response::<StartChainEndpoint>() else {
                    return;
                };
                match result {
                    Ok(n) => {
                        if let State::Start { .. } = self.state {
                            self.state = State::Running;
                        }
                        self.next_status_ms = now_ms;
                        self.ask_info = self.info.as_ref().is_some_and(|i| i.asic_cnt == 0);
                        self.event(Event::Started(n));
                    }
                    Err(e) => {
                        self.event(Event::StartFailed(e));
                        if let State::Start { .. } = self.state {
                            self.failed(now_ms);
                        }
                    }
                }
            }
            Request::Status => {
                let Some(status) = msg.response::<GetStatusEndpoint>() else {
                    return;
                };
                self.status = Some(status);
                self.event(Event::Status(status));
                // the chain stopped by itself (error, temperature)
                if self.state == State::Running && !status.hashing {
                    self.event(Event::Stopped);
                    self.failed(now_ms);
                }
            }
            Request::Stop => {
                if msg.response::<StopChainEndpoint>().is_none() {
                    return;
                }
                self.state = match self.state {
                    State::BeforeDiag(config) => State::StartDiag(config),
                    State::Stop => State::Off,
                    other => other,
                };
                self.event(Event::Stopped);
            }
        }
        self.pending = None;
    }

    /// The next frame for the board into `buf`, and its length.
    pub fn poll_transmit(&mut self, now_ms: u64, buf: &mut [u8]) -> Option<usize> {
        if let Some((_, request, at)) = self.pending {
            let timeout = if request == Request::Start {
                START_TIMEOUT_MS
            } else {
                TIMEOUT_MS
            };
            if now_ms >= at + timeout {
                self.pending = None;
                self.event(Event::Timeout);
                match request {
                    Request::Info if self.state != State::Running => self.state = State::Probe,
                    Request::Info => self.ask_info = false,
                    // asked again
                    Request::Stop | Request::Diag | Request::StartDiag => {}
                    Request::Power => self.tell_power = true,
                    _ => self.failed(now_ms),
                }
            }
        }
        // jobs need no answer
        if self.state == State::Running
            && let Some(job) = self.jobs.pop_front()
        {
            self.seq = self.seq.wrapping_add(1);
            return link::topic::<JobTopic>(self.seq, &job, buf);
        }
        if self.pending.is_some() {
            return None;
        }
        let request = match self.state {
            State::Probe => Request::Info,
            State::Learn if self.envelope.is_none() => Request::Envelope,
            State::Learn => Request::Diag,
            State::Points(_) => Request::Point,
            State::BeforeDiag(_) => Request::Stop,
            State::StartDiag(_) => Request::StartDiag,
            State::Diag { at_ms } if now_ms >= at_ms => Request::Diag,
            State::Start { .. } | State::Running | State::Off if self.tell_power => Request::Power,
            State::Start { at_ms } if now_ms >= at_ms => Request::Start,
            State::Running if self.ask_info => Request::Info,
            State::Running if now_ms >= self.next_status_ms => {
                self.next_status_ms = now_ms + STATUS_PERIOD_MS;
                Request::Status
            }
            State::Stop => Request::Stop,
            _ => return None,
        };
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let len = match request {
            Request::Info => link::request::<GetInfoEndpoint>(seq, &(), buf),
            Request::Envelope => link::request::<GetEnvelopeEndpoint>(seq, &(), buf),
            Request::Diag => {
                if let State::Diag { at_ms } = &mut self.state {
                    *at_ms = now_ms + DIAG_PERIOD_MS;
                }
                link::request::<GetDiagEndpoint>(seq, &(), buf)
            }
            Request::Point => {
                let State::Points(n) = self.state else {
                    return None;
                };
                link::request::<GetPointEndpoint>(seq, &n, buf)
            }
            Request::StartDiag => {
                let State::StartDiag(config) = &self.state else {
                    return None;
                };
                link::request::<StartDiagEndpoint>(seq, config, buf)
            }
            Request::Power => {
                self.tell_power = false;
                link::request::<SetPowerEndpoint>(seq, &self.power, buf)
            }
            Request::Start => link::request::<StartChainEndpoint>(seq, &self.config, buf),
            Request::Status => link::request::<GetStatusEndpoint>(seq, &(), buf),
            Request::Stop => link::request::<StopChainEndpoint>(seq, &(), buf),
        }?;
        self.pending = Some((seq, request, now_ms));
        Some(len)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec as Frames;

    use nebula_hicd::{Info, Setting};
    use postcard_rpc::{
        Endpoint,
        header::{VarHeader, VarKey, VarSeq},
        standard_icd::{ERROR_KEY, WireError},
    };
    use serde::Serialize;

    use super::*;

    const ENVELOPE: Envelope = Envelope {
        freq_min_mhz: 50,
        freq_max_mhz: 700,
        vdd_min_mv: 800,
        vdd_max_mv: 1200,
        power_max_mw: 85_000,
        hashrate_max_ghs: 5_712,
    };

    fn point(freq_mhz: u16, power_mw: u32) -> Point {
        Point {
            setting: Setting {
                vdd_mv: 1000,
                freq_mhz,
                die_target: 70_00,
            },
            power_mw,
            hashrate_ghs: u32::from(freq_mhz) * 8,
            die_temp: 70_00,
            fan_pct: 30,
            errors_ppm: 0,
        }
    }

    /// A hashboard at the other end of the frames.
    struct Board {
        diagnoses: bool,
        /// It counts its chips at its first start.
        counts_late: bool,
        hashing: bool,
        diag: DiagStatus,
        points: Frames<Point>,
        power: Option<u32>,
        asked: Frames<&'static str>,
    }

    impl Board {
        fn new(diagnoses: bool) -> Self {
            Board {
                diagnoses,
                counts_late: false,
                hashing: false,
                diag: DiagStatus::default(),
                points: Frames::new(),
                power: None,
                asked: Frames::new(),
            }
        }

        fn frame<T: Serialize>(key: VarKey, seq: VarSeq, body: &T) -> Frames<u8> {
            let mut buf = [0; 256];
            let header = VarHeader { key, seq_no: seq };
            let (used, rest) = header.write_to_slice(&mut buf).unwrap();
            let len = used.len() + postcard::to_slice(body, rest).unwrap().len();
            buf[..len].to_vec()
        }

        fn answer(&mut self, frame: &[u8]) -> Option<Frames<u8>> {
            let (h, body) = VarHeader::take_from_slice(frame).unwrap();
            let seq = h.seq_no;
            macro_rules! serve {
                ($e:ty, $req:ident => $resp:expr) => {
                    if h.key == VarKey::Key8(<$e>::REQ_KEY) {
                        self.asked.push(<$e>::PATH);
                        let $req: <$e as Endpoint>::Request = postcard::from_bytes(body).unwrap();
                        let resp: <$e as Endpoint>::Response = $resp;
                        return Some(Self::frame(VarKey::Key8(<$e>::RESP_KEY), seq, &resp));
                    }
                };
            }
            if h.key == VarKey::Key8(GetInfoEndpoint::REQ_KEY) {
                let info = Info {
                    version: "1",
                    board: "Test",
                    asic: "BM",
                    asic_cnt: if self.counts_late && !self.hashing {
                        0
                    } else {
                        4
                    },
                };
                return Some(Self::frame(
                    VarKey::Key8(GetInfoEndpoint::RESP_KEY),
                    seq,
                    &info,
                ));
            }
            serve!(StartChainEndpoint, _c => { self.hashing = true; Ok(4) });
            serve!(StopChainEndpoint, _u => { self.hashing = false; });
            serve!(GetStatusEndpoint, _u => Status { hashing: self.hashing, ..Default::default() });
            if self.diagnoses {
                serve!(GetEnvelopeEndpoint, _u => ENVELOPE);
                serve!(StartDiagEndpoint, _c => if self.hashing {
                    Err(DiagError::Busy)
                } else {
                    self.diag.state = DiagState::Running;
                    Ok(())
                });
                serve!(GetDiagEndpoint, _u => self.diag);
                serve!(GetPointEndpoint, n => self.points.get(usize::from(n)).copied());
                serve!(SetPowerEndpoint, mw => {
                    self.power = mw;
                    match (mw, self.points.first()) {
                        (None, _) => Ok(None),
                        (Some(_), None) => Err(PowerError::NoDiagnosis),
                        (Some(_), Some(p)) => Ok(Some(*p)),
                    }
                });
            }
            if h.key == VarKey::Key8(JobTopic::TOPIC_KEY) {
                return None;
            }
            Some(Self::frame(
                VarKey::Key8(ERROR_KEY),
                seq,
                &WireError::UnknownKey,
            ))
        }
    }

    use postcard_rpc::Topic;

    fn run(s: &mut Session, b: &mut Board, from_ms: u64, to_ms: u64) -> Frames<Event> {
        let mut events = Frames::new();
        let mut buf = [0; crate::link::MAX_FRAME];
        for ms in from_ms..to_ms {
            while let Some(n) = s.poll_transmit(ms, &mut buf) {
                if let Some(answer) = b.answer(&buf[..n]) {
                    s.handle(&answer, ms);
                }
            }
            while let Some(e) = s.next_event() {
                events.push(e);
            }
        }
        events
    }

    fn config() -> ChainConfig {
        ChainConfig {
            vdd_mv: None,
            freq_mhz: None,
            ticket_difficulty: 256,
            version_mask: 0,
        }
    }

    #[test]
    fn a_board_that_does_not_diagnose_itself_mines() {
        let mut b = Board::new(false);
        let mut s = Session::new(config());
        let events = run(&mut s, &mut b, 0, 100);
        assert!(s.running());
        assert!(events.contains(&Event::Started(4)));
        assert!(!events.contains(&Event::Timeout));
        assert!(!s.diagnose(DiagConfig::default()));
        assert!(!s.set_power(Some(10_000)));
        assert!(s.running());
    }

    #[test]
    fn a_board_that_did_not_know_its_chips_is_asked_again_once_it_runs() {
        for (counts_late, infos) in [(false, 1), (true, 2)] {
            let mut b = Board::new(false);
            b.counts_late = counts_late;
            let mut s = Session::new(config());
            let events = run(&mut s, &mut b, 0, 10_000);
            assert!(s.running());
            assert_eq!(s.info.as_ref().map(|i| i.asic_cnt), Some(4));
            let asked = events.iter().filter(|e| matches!(e, Event::Info(_)));
            assert_eq!(asked.count(), infos);
        }
    }

    #[test]
    fn the_points_of_a_board_are_read_before_it_mines() {
        let mut b = Board::new(true);
        b.diag.state = DiagState::Done;
        b.points = std::vec![point(100, 10_000), point(200, 20_000)];
        let mut s = Session::new(config());
        let events = run(&mut s, &mut b, 0, 100);
        assert!(s.running());
        assert_eq!(s.envelope, Some(ENVELOPE));
        assert_eq!(&s.points[..], &b.points[..]);
        assert!(events.contains(&Event::Points(2)));
        // told at once, the chain running
        assert!(s.set_power(Some(15_000)));
        let events = run(&mut s, &mut b, 100, 200);
        assert_eq!(b.power, Some(15_000));
        assert_eq!(events, [Event::Power(Some(b.points[0]))]);
        assert!(s.running());
    }

    #[test]
    fn a_diagnosis_stops_the_chain_and_starts_it_again() {
        let mut b = Board::new(true);
        let mut s = Session::new(config());
        run(&mut s, &mut b, 0, 100);
        assert!(s.running());
        assert!(s.diagnose(DiagConfig::default()));
        let events = run(&mut s, &mut b, 100, 20_000);
        assert!(s.diagnosing() && !b.hashing);
        assert!(events.contains(&Event::Stopped));
        assert!(!events.iter().any(|e| matches!(e, Event::DiagRefused(_))));
        // it looks at it now and then
        let looks = events.iter().filter(|e| matches!(e, Event::Diag(_)));
        assert_eq!(looks.count(), 4);
        b.diag.state = DiagState::Done;
        b.points.push(point(100, 10_000));
        let events = run(&mut s, &mut b, 20_000, 30_000);
        assert!(events.contains(&Event::Points(1)) && events.contains(&Event::Started(4)));
        assert!(s.running() && b.hashing);
    }

    #[test]
    fn a_diagnosis_under_way_is_not_disturbed() {
        let mut b = Board::new(true);
        b.diag.state = DiagState::Running;
        let mut s = Session::new(config());
        run(&mut s, &mut b, 0, 20_000);
        assert!(s.diagnosing());
        assert!(!b.asked.contains(&StartChainEndpoint::PATH));
        // other version bits wait for its end
        s.restart(config());
        run(&mut s, &mut b, 20_000, 20_100);
        assert!(s.diagnosing() && !b.asked.contains(&StartChainEndpoint::PATH));
        // and it can be stopped
        s.stop();
        run(&mut s, &mut b, 20_100, 20_200);
        assert!(b.asked.contains(&StopChainEndpoint::PATH));
        assert!(!s.diagnosing() && !s.running());
    }

    #[test]
    fn a_power_refused_changes_nothing() {
        let mut b = Board::new(true);
        let mut s = Session::new(config());
        run(&mut s, &mut b, 0, 100);
        s.set_power(Some(5_000));
        let events = run(&mut s, &mut b, 100, 200);
        assert_eq!(events, [Event::PowerRefused(PowerError::NoDiagnosis)]);
        assert!(s.running());
    }
}
