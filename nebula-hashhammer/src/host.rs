//! The control board's requests of `nebula-hicd`, for a firmware's handlers.

use embassy_time::{Duration, with_timeout};
use nebula_hicd::{ChainConfig, Info, Job, StartResult};

use crate::{
    board::{ASIC, BOARD, Model},
    chain::{COMMANDS, Command, JOBS, STARTED, STOPPED},
    status,
};

/// How long the chain has to stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// The board, run by the firmware `version`; no chip counted until its
/// supply has come up once and told which board it is.
pub fn info(version: &'static str) -> Info<'static> {
    let model = status::model();
    Info {
        version,
        board: model.map_or(BOARD, Model::name),
        asic: ASIC,
        asic_cnt: model.map_or(0, Model::asic_cnt) as u8,
    }
}

/// Starts the chain, and waits for it to hash: about a minute, meant for a
/// task of its own so that the other requests are answered meanwhile.
pub async fn start(config: ChainConfig) -> StartResult {
    STARTED.reset();
    COMMANDS.send(Command::Start(config)).await;
    STARTED.wait().await
}

/// Stops the chain, a starting one too, and waits for its supply to be off;
/// whether it is.
pub async fn stop() -> bool {
    let stopped = async {
        STOPPED.reset();
        COMMANDS.send(Command::Stop).await;
        STOPPED.wait().await
    };
    with_timeout(STOP_TIMEOUT, stopped).await.is_ok()
}

/// Queues a job; a clean one goes first, dropping the ones waiting.
pub fn job(job: Job) {
    if job.clean {
        JOBS.clear();
    }
    if JOBS.try_send(job).is_err() {
        defmt::warn!("job {=u32} dropped", job.id);
    }
}
