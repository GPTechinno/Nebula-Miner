//! One hashboard, as the control board drives it, without I/O: it reads the
//! board's info, starts its chain, sends it the jobs it is given and asks
//! for its status now and then. The caller moves the frames and the time:
//! [`Session::handle`] takes each frame from the board,
//! [`Session::poll_transmit`] gives the next frame for it, and
//! [`Session::next_event`] what happened.

use heapless::{Deque, String};
use nebula_hicd::{
    ChainConfig, ChainError, GetInfoEndpoint, GetStatusEndpoint, Job, JobTopic, Share, ShareTopic,
    StartChainEndpoint, Status, StopChainEndpoint,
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
    /// A request had no answer in time.
    Timeout,
    Log(String<64>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    Info,
    Start,
    Status,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Asking for the board's info.
    Probe,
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
    pub info: Option<BoardInfo>,
    pub status: Option<Status>,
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
            info: None,
            status: None,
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

    /// Starts the chain again, with `config`.
    pub fn restart(&mut self, config: ChainConfig) {
        self.config = config;
        self.state = State::Start { at_ms: 0 };
        self.jobs.clear();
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
                if self.state == State::Probe {
                    self.state = State::Start { at_ms: 0 };
                }
            }
            Request::Start => {
                let Some(result) = msg.response::<StartChainEndpoint>() else {
                    return;
                };
                match result {
                    Ok(n) => {
                        if self.state != State::Stop {
                            self.state = State::Running;
                        }
                        self.next_status_ms = now_ms;
                        self.event(Event::Started(n));
                    }
                    Err(e) => {
                        self.event(Event::StartFailed(e));
                        self.failed(now_ms);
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
                self.state = State::Off;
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
                if request == Request::Info {
                    self.state = State::Probe;
                } else if request != Request::Stop {
                    self.failed(now_ms);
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
            State::Start { at_ms } if now_ms >= at_ms => Request::Start,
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
            Request::Start => link::request::<StartChainEndpoint>(seq, &self.config, buf),
            Request::Status => link::request::<GetStatusEndpoint>(seq, &(), buf),
            Request::Stop => link::request::<StopChainEndpoint>(seq, &(), buf),
        }?;
        self.pending = Some((seq, request, now_ms));
        Some(len)
    }
}
