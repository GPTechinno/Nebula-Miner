//! The Stratum V1 session with the pool: it keeps [`JOBS`] full of jobs
//! rolled from the pool's work and submits the [`SHARES`].

use core::net::Ipv4Addr;
use core::sync::atomic::Ordering;

use defmt::{info, warn};
use embassy_futures::select::select;
use embassy_net::{IpAddress, Stack, dns::DnsQueryType, tcp::TcpSocket};
use embassy_time::{Duration, Timer};
use heapless::String;
use stratum_v1::{Client, Extensions, Message, VersionRolling};

use crate::{
    config::{POOL_HOST, POOL_PASS, POOL_PORT, POOL_USER, VERSION_MASK},
    status::{self, PoolError, PoolState},
    work::{DIFFICULTY, EPOCH, JOBS, MASK, MiningJob, POOL_UP, SHARES, epoch},
};

const CLIENT_NAME: &str = concat!("nebula-cb-p4x/", env!("CARGO_PKG_VERSION"));
const IDLE_POLL: Duration = Duration::from_millis(20);
const RETRY: Duration = Duration::from_secs(5);

#[embassy_executor::task]
pub async fn pool_task(stack: Stack<'static>) -> ! {
    let mut rx = [0u8; 2048];
    let mut tx = [0u8; 1024];
    loop {
        POOL_UP.store(false, Ordering::Relaxed);
        if let Err(e) = session(stack, &mut rx, &mut tx).await {
            warn!("pool: {}", e);
            status::set_pool(PoolState::Failed(match e {
                Error::Dns => PoolError::Dns,
                Error::Connect => PoolError::Connect,
                Error::Stratum(_) => PoolError::Session,
            }));
        }
        Timer::after(RETRY).await;
    }
}

#[derive(defmt::Format)]
enum Error {
    Dns,
    Connect,
    Stratum(stratum_v1::Error),
}

impl From<stratum_v1::Error> for Error {
    fn from(e: stratum_v1::Error) -> Self {
        Error::Stratum(e)
    }
}

/// The Stratum client: a pool paying many addresses in its coinbase sends job
/// notifications of several KiB, so its line buffer is large and the client
/// lives on the heap.
type StratumClient<'a> = Client<TcpSocket<'a>, { 16 * 1024 }, 512>;

/// A client on the heap, built in a frame of its own.
#[inline(never)]
fn new_client(socket: TcpSocket<'_>) -> alloc::boxed::Box<StratumClient<'_>> {
    alloc::boxed::Box::new(Client::new(socket))
}

fn text<const N: usize>(s: &str) -> String<N> {
    let mut out = String::new();
    let _ = out.push_str(&s[..s.len().min(N)]);
    out
}

async fn session(stack: Stack<'static>, rx: &mut [u8], tx: &mut [u8]) -> Result<(), Error> {
    let addr = match POOL_HOST.parse::<Ipv4Addr>() {
        Ok(ip) => IpAddress::Ipv4(ip),
        Err(_) => {
            status::set_pool(PoolState::Resolving);
            let addrs = stack
                .dns_query(POOL_HOST, DnsQueryType::A)
                .await
                .map_err(|_| Error::Dns)?;
            *addrs.first().ok_or(Error::Dns)?
        }
    };
    let mut socket = TcpSocket::new(stack, rx, tx);
    socket.set_timeout(Some(Duration::from_secs(60)));
    socket.set_keep_alive(Some(Duration::from_secs(20)));
    info!("pool: {}:{} ({})", POOL_HOST, POOL_PORT, addr);
    status::set_pool(PoolState::Connecting);
    socket
        .connect((addr, POOL_PORT))
        .await
        .map_err(|_| Error::Connect)?;
    status::set_pool(PoolState::Subscribing);

    let mut client = new_client(socket);
    // the boards roll the versions, the extranonce2 is rolled here
    client.enable_software_rolling(false, true, false);
    client
        .send_configure(Extensions {
            version_rolling: Some(VersionRolling {
                mask: Some(VERSION_MASK),
                min_bit_count: Some(16),
            }),
            minimum_difficulty: None,
            subscribe_extranonce: None,
            info: None,
        })
        .await?;
    let mut authorized = false;
    let mut last_rejected = 0;
    // the pool's difficulty when its current work came
    let mut work_difficulty = DIFFICULTY.lock(|d| d.get());
    loop {
        let mut busy = false;
        match client.poll_message().await {
            Ok(Some(msg)) => {
                busy = true;
                match msg {
                    Message::Configured => {
                        client.send_connect(Some(CLIENT_NAME.into())).await?;
                    }
                    Message::Connected => {
                        client
                            .send_authorize(POOL_USER.into(), POOL_PASS.into())
                            .await?;
                    }
                    Message::Authorized => {
                        info!("pool: authorized as {}", POOL_USER);
                        authorized = true;
                        POOL_UP.store(true, Ordering::Relaxed);
                        status::set_pool(PoolState::Authorized);
                    }
                    Message::Share { accepted, rejected } => {
                        // each rejection, and the counts every 100 shares
                        if rejected != last_rejected || accepted.is_multiple_of(100) {
                            info!("pool: {} accepted, {} rejected", accepted, rejected);
                        }
                        last_rejected = rejected;
                        status::set_shares(accepted, rejected);
                    }
                    Message::VersionMask(mask) => {
                        info!("pool: version mask {:08x}", mask);
                        MASK.store(mask & VERSION_MASK, Ordering::Relaxed);
                    }
                    Message::Difficulty(d) => {
                        info!("pool: difficulty {}", d);
                        DIFFICULTY.lock(|c| c.set(d));
                        status::set_difficulty(d);
                    }
                    // never sent: no difficulty is suggested
                    Message::DifficultySuggestion { .. } => {}
                    Message::Work { clean_jobs } => {
                        status::job_received();
                        work_difficulty = DIFFICULTY.lock(|d| d.get());
                        if clean_jobs {
                            JOBS.clear();
                            EPOCH.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(stratum_v1::Error::Network) => return Err(stratum_v1::Error::Network.into()),
            Err(e) => {
                busy = true;
                warn!("pool: message dropped: {}", e);
            }
        }
        if authorized {
            while let Ok(share) = SHARES.try_receive() {
                busy = true;
                client
                    .send_submit(stratum_v1::Share {
                        job_id: share.job_id.as_str().into(),
                        extranonce2: share.extranonce2.to_vec(),
                        ntime: share.ntime,
                        nonce: share.nonce,
                        version_bits: Some(share.version_bits),
                    })
                    .await?;
            }
            while !JOBS.is_full() {
                match client.roll_job().await {
                    Ok(job) => {
                        busy = true;
                        let h = job.header;
                        // stratum-v1 gives the previous block hash in display order
                        let mut prev_hash = h.prev_blockhash;
                        prev_hash.reverse();
                        let _ = JOBS.try_send(MiningJob {
                            job_id: text(&job.job_id),
                            extranonce2: heapless::Vec::from_slice(&job.extranonce2)
                                .unwrap_or_default(),
                            version: h.version as u32,
                            prev_hash,
                            merkle_root: h.merkle_root,
                            ntime: h.ntime,
                            nbits: h.nbits,
                            difficulty: work_difficulty,
                            epoch: epoch(),
                        });
                    }
                    Err(stratum_v1::Error::NoWork) => break,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if !busy {
            select(Timer::after(IDLE_POLL), SHARES.ready_to_receive()).await;
        }
    }
}
