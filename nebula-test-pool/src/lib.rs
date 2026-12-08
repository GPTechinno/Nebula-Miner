//! The test Stratum V1 pool the control board emulators run on the host, for
//! the emulated control board to mine on: it answers the configuration
//! (BIP 310 version rolling), subscription and authorization, sets a
//! difficulty, sends a new job now and then, and checks each share against
//! the header it rebuilds.

use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const VERSION: u32 = 0x2000_0000;
const MASK: u32 = 0x1fff_e000;
const NBITS: u32 = 0x1703_a30c;
const EXTRANONCE2_SIZE: usize = 4;

#[derive(Clone, Default)]
pub struct Stats {
    pub accepted: u64,
    pub rejected: u64,
    pub best: f64,
    /// The share difficulty the pool sets.
    pub difficulty: f64,
    /// The client connected, and the worker it authorized.
    pub client: Option<String>,
    pub worker: Option<String>,
    /// Jobs sent to the client.
    pub jobs: u64,
    pub lines: Vec<String>,
}

struct Job {
    id: String,
    prev_hash: [u8; 32],
    coinb1: Vec<u8>,
    coinb2: Vec<u8>,
    ntime: u32,
}

fn sha256d(data: &[u8]) -> [u8; 32] {
    Sha256::digest(Sha256::digest(data)).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

fn job(n: u32) -> Job {
    let prev_hash = sha256d(&n.to_le_bytes());
    // a coinbase: version, one input spending nothing, its script (the
    // height, then the extranonces), one output, the lock time
    let mut coinb1 = hex_bytes(
        "01000000010000000000000000000000000000000000000000000000000000000000000000ffffffff",
    );
    let script_len = 4 + 4 + EXTRANONCE2_SIZE + 6;
    coinb1.push(script_len as u8);
    coinb1.extend([0x03, (n & 0xff) as u8, (n >> 8) as u8, 0x0d]);
    let mut coinb2 = b"nebula".to_vec();
    coinb2.extend(hex_bytes("ffffffff0100f2052a01000000016a00000000"));
    Job {
        id: format!("{n:x}"),
        prev_hash,
        coinb1,
        coinb2,
        ntime: 1_764_000_000 + n * 60,
    }
}

fn hex_bytes(s: &str) -> Vec<u8> {
    unhex(s).unwrap()
}

/// The pool's notification of `job`; the previous block hash with each of
/// its 32-bit words byte-swapped, as Stratum has it.
fn notify(job: &Job, clean: bool) -> Value {
    let prev: Vec<u8> = job
        .prev_hash
        .chunks(4)
        .flat_map(|w| w.iter().rev().copied())
        .collect();
    json!({
        "id": null,
        "method": "mining.notify",
        "params": [
            job.id, hex(&prev), hex(&job.coinb1), hex(&job.coinb2), [],
            format!("{VERSION:08x}"), format!("{NBITS:08x}"), format!("{:08x}", job.ntime), clean
        ]
    })
}

/// The difficulty of a header's hash (read as a little-endian number).
fn difficulty(hash: &[u8; 32]) -> f64 {
    let value = hash
        .iter()
        .rev()
        .fold(0.0, |v, &b| v * 256.0 + f64::from(b));
    65535.0 * 2f64.powi(208) / value
}

/// Starts the pool on `127.0.0.1:port` at `pool_difficulty`, a new job every
/// `job_every`.
pub fn start(
    port: u16,
    pool_difficulty: f64,
    job_every: Duration,
) -> std::io::Result<Arc<Mutex<Stats>>> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let stats = Arc::new(Mutex::new(Stats {
        difficulty: pool_difficulty,
        ..Stats::default()
    }));
    let shared = stats.clone();
    thread::spawn(move || {
        for (n, stream) in listener.incoming().flatten().enumerate() {
            let stats = shared.clone();
            thread::spawn(move || {
                let ended = session(stream, n as u32, pool_difficulty, job_every, &stats);
                let mut s = stats.lock().unwrap();
                s.client = None;
                s.worker = None;
                match ended {
                    Ok(()) => s.lines.push("pool: client gone".into()),
                    Err(e) => s.lines.push(format!("pool: session ended: {e}")),
                }
            });
        }
    });
    Ok(stats)
}

fn send(stream: &mut TcpStream, v: &Value) -> std::io::Result<()> {
    let mut line = v.to_string();
    line.push('\n');
    stream.write_all(line.as_bytes())
}

fn session(
    stream: TcpStream,
    n: u32,
    pool_difficulty: f64,
    job_every: Duration,
    stats: &Mutex<Stats>,
) -> std::io::Result<()> {
    let note = |s: String| stats.lock().unwrap().lines.push(s);
    let peer = stream.peer_addr()?.to_string();
    note(format!("pool: client {peer} connected"));
    stats.lock().unwrap().client = Some(peer);
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let extranonce1 = (0x0800_0000 + n).to_be_bytes();
    let mut jobs: Vec<Job> = Vec::new();
    let mut authorized = false;
    let mut next_job = Instant::now();
    let mut line = String::new();
    loop {
        if authorized && Instant::now() >= next_job {
            let j = job(jobs.len() as u32);
            // every job a new block: the jobs before are stale
            send(&mut writer, &notify(&j, true))?;
            note(format!("pool: job {}", j.id));
            stats.lock().unwrap().jobs += 1;
            jobs.push(j);
            next_job = Instant::now() + job_every;
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
        let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
            note(format!("pool: not JSON: {}", line.trim()));
            continue;
        };
        let id = req["id"].clone();
        let params = req["params"].as_array().cloned().unwrap_or_default();
        match req["method"].as_str().unwrap_or("") {
            "mining.configure" => send(
                &mut writer,
                &json!({"id": id, "result": {"version-rolling": true, "version-rolling.mask": format!("{MASK:08x}")}, "error": null}),
            )?,
            "mining.subscribe" => send(
                &mut writer,
                &json!({"id": id, "result": [[["mining.set_difficulty", "1"], ["mining.notify", "1"]], hex(&extranonce1), EXTRANONCE2_SIZE], "error": null}),
            )?,
            "mining.authorize" => {
                send(
                    &mut writer,
                    &json!({"id": id, "result": true, "error": null}),
                )?;
                send(
                    &mut writer,
                    &json!({"id": null, "method": "mining.set_difficulty", "params": [pool_difficulty]}),
                )?;
                let worker = params.first().and_then(Value::as_str).unwrap_or("?");
                note(format!("pool: {worker} authorized"));
                stats.lock().unwrap().worker = Some(worker.to_string());
                authorized = true;
            }
            "mining.submit" => {
                let result = check(&params, &jobs, &extranonce1, pool_difficulty);
                let mut s = stats.lock().unwrap();
                let ok = match result {
                    Ok(d) => {
                        s.accepted += 1;
                        s.best = s.best.max(d);
                        true
                    }
                    Err(why) => {
                        s.rejected += 1;
                        s.lines.push(format!("pool: share rejected: {why}"));
                        false
                    }
                };
                drop(s);
                let error = if ok {
                    Value::Null
                } else {
                    json!([23, "rejected", null])
                };
                send(
                    &mut writer,
                    &json!({"id": id, "result": ok, "error": error}),
                )?;
            }
            _ => send(
                &mut writer,
                &json!({"id": id, "result": true, "error": null}),
            )?,
        }
    }
}

/// A share's difficulty, or why it is not one.
fn check(
    params: &[Value],
    jobs: &[Job],
    extranonce1: &[u8],
    pool_difficulty: f64,
) -> Result<f64, String> {
    let text = |i: usize| {
        params
            .get(i)
            .and_then(Value::as_str)
            .ok_or(format!("parameter {i}"))
    };
    let number = |i: usize| -> Result<u32, String> {
        u32::from_str_radix(text(i)?, 16).map_err(|e| format!("parameter {i}: {e}"))
    };
    let job_id = text(1)?;
    let job = jobs
        .iter()
        .find(|j| j.id == job_id)
        .ok_or(format!("job {job_id} unknown"))?;
    if jobs.last().map(|j| j.id.as_str()) != Some(job_id) {
        return Err(format!("job {job_id} stale"));
    }
    let extranonce2 = unhex(text(2)?).ok_or("extranonce2")?;
    let ntime = number(3)?;
    let nonce = number(4)?;
    let version_bits = if params.len() > 5 { number(5)? } else { 0 };
    let mut coinbase = job.coinb1.clone();
    coinbase.extend(extranonce1);
    coinbase.extend(&extranonce2);
    coinbase.extend(&job.coinb2);
    let merkle_root = sha256d(&coinbase);
    let mut header = Vec::with_capacity(80);
    header.extend(((VERSION & !MASK) | (version_bits & MASK)).to_le_bytes());
    header.extend(job.prev_hash);
    header.extend(merkle_root);
    header.extend(ntime.to_le_bytes());
    header.extend(NBITS.to_le_bytes());
    header.extend(nonce.to_le_bytes());
    let d = difficulty(&sha256d(&header));
    if d < pool_difficulty {
        return Err(format!("difficulty {d:.3e} below {pool_difficulty:.3e}"));
    }
    Ok(d)
}
