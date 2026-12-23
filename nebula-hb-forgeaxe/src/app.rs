//! The postcard-rpc server: types, dispatch and handlers.

use core::sync::atomic::{Ordering, compiler_fence};

use embassy_rp::{peripherals::USB, usb};
use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_time::{Duration, with_timeout};
use nebula_diag::Plan;
use nebula_hicd::{
    ChainConfig, DiagConfig, DiagError, DiagResult, DiagStatus, ENDPOINT_LIST, Envelope,
    GetDiagEndpoint, GetEnvelopeEndpoint, GetInfoEndpoint, GetPointEndpoint, GetStatusEndpoint,
    GetUniqueIdEndpoint, Info, Job, JobTopic, PointResult, PowerResult, PowerTarget,
    RebootToPicoBoot, SetPowerEndpoint, StartChainEndpoint, StartDiagEndpoint, StartResult, Status,
    StopChainEndpoint, TOPICS_IN_LIST, TOPICS_OUT_LIST,
};
use postcard_rpc::{
    define_dispatch,
    header::VarHeader,
    server::{
        Sender, Server, SpawnContext,
        impls::embassy_usb_v0_6::{
            PacketBuffers,
            dispatch_impl::{WireRxBuf, WireRxImpl, WireSpawnImpl, WireStorage, WireTxImpl},
        },
    },
};
use static_cell::ConstStaticCell;

use crate::{
    board::{ASIC, ASIC_CNT, BOARD, DIAG_STEPS, ENVELOPE},
    chain::{self, Command},
    diag, status,
};

/// How long the chain has to stop before the boot loader takes over.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Context {
    pub unique_id: u64,
}

impl SpawnContext for Context {
    type SpawnCtxt = ();

    fn spawn_ctxt(&mut self) {}
}

pub type AppDriver = usb::Driver<'static, USB>;
pub type AppStorage = WireStorage<ThreadModeRawMutex, AppDriver, 256, 256, 64, 256>;
pub type BufStorage = PacketBuffers<1024, 1024>;
pub type AppTx = WireTxImpl<ThreadModeRawMutex, AppDriver>;
pub type AppRx = WireRxImpl<AppDriver>;
pub type AppServer = Server<AppTx, AppRx, WireRxBuf, Hashboard>;

pub static PBUFS: ConstStaticCell<BufStorage> = ConstStaticCell::new(BufStorage::new());
pub static STORAGE: AppStorage = AppStorage::new();

define_dispatch! {
    app: Hashboard;
    spawn_fn: spawn_fn;
    tx_impl: AppTx;
    spawn_impl: WireSpawnImpl;
    context: Context;

    endpoints: {
        list: ENDPOINT_LIST;

        | EndpointTy            | kind      | handler       |
        | ----------            | ----      | -------       |
        | GetUniqueIdEndpoint   | blocking  | unique_id     |
        | RebootToPicoBoot      | async     | picoboot_reset|
        | GetInfoEndpoint       | blocking  | info          |
        | StartChainEndpoint    | async     | start_chain   |
        | StopChainEndpoint     | async     | stop_chain    |
        | GetStatusEndpoint     | blocking  | status        |
        | GetEnvelopeEndpoint   | blocking  | envelope      |
        | StartDiagEndpoint     | blocking  | start_diag    |
        | GetDiagEndpoint       | blocking  | diag_status   |
        | GetPointEndpoint      | blocking  | point         |
        | SetPowerEndpoint      | blocking  | set_power     |
    };
    topics_in: {
        list: TOPICS_IN_LIST;

        | TopicTy               | kind      | handler       |
        | -------               | ----      | -------       |
        | JobTopic              | blocking  | job           |
    };
    topics_out: {
        list: TOPICS_OUT_LIST;
    };
}

fn unique_id(ctx: &mut Context, _header: VarHeader, _arg: ()) -> u64 {
    ctx.unique_id
}

/// Stops the chain, then restarts in the USB boot loader, which watches neither
/// the chips nor their supply. A chain that does not stop gets a plain restart
/// instead, which turns its supply off.
async fn picoboot_reset(_ctx: &mut Context, _header: VarHeader, _arg: ()) {
    if with_timeout(STOP_TIMEOUT, stop()).await.is_err() {
        defmt::error!("the chain does not stop: restarting without the boot loader");
        cortex_m::peripheral::SCB::sys_reset();
    }
    defmt::info!("restarting in the USB boot loader");
    embassy_rp::rom_data::reset_to_usb_boot(0, 0);
    loop {
        compiler_fence(Ordering::SeqCst);
    }
}

fn info(_ctx: &mut Context, _header: VarHeader, _arg: ()) -> Info<'static> {
    Info {
        version: env!("CARGO_PKG_VERSION"),
        board: BOARD,
        asic: ASIC,
        asic_cnt: ASIC_CNT as u8,
    }
}

async fn start_chain(_ctx: &mut Context, _header: VarHeader, config: ChainConfig) -> StartResult {
    chain::STARTED.reset();
    chain::COMMANDS.send(Command::Start(config)).await;
    chain::STARTED.wait().await
}

/// Stops the chain and waits for its supply to be off.
async fn stop() {
    chain::STOPPED.reset();
    chain::COMMANDS.send(Command::Stop).await;
    chain::STOPPED.wait().await
}

async fn stop_chain(_ctx: &mut Context, _header: VarHeader, _arg: ()) {
    stop().await
}

fn status(_ctx: &mut Context, _header: VarHeader, _arg: ()) -> Status {
    status::get()
}

fn envelope(_ctx: &mut Context, _header: VarHeader, _arg: ()) -> Envelope {
    ENVELOPE
}

fn start_diag(_ctx: &mut Context, _header: VarHeader, config: DiagConfig) -> DiagResult {
    let plan = Plan::new(&ENVELOPE, &DIAG_STEPS, &config)?;
    if chain::busy() || chain::COMMANDS.is_full() {
        return Err(DiagError::Busy);
    }
    diag::asked();
    chain::COMMANDS
        .try_send(Command::Diagnose(plan))
        .map_err(|_| DiagError::Busy)
}

fn diag_status(_ctx: &mut Context, _header: VarHeader, _arg: ()) -> DiagStatus {
    diag::status()
}

fn point(_ctx: &mut Context, _header: VarHeader, n: u8) -> PointResult {
    diag::point(n)
}

fn set_power(_ctx: &mut Context, _header: VarHeader, target: PowerTarget) -> PowerResult {
    diag::set_power(target)
}

fn job(_ctx: &mut Context, _header: VarHeader, job: Job, _sender: &Sender<AppTx>) {
    // a clean job goes first, dropping the ones waiting
    if job.clean {
        chain::JOBS.clear();
    }
    if chain::JOBS.try_send(job).is_err() {
        defmt::warn!("job {=u32} dropped", job.id);
    }
}
