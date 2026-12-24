//! The postcard-rpc server: types, dispatch and handlers.

use embassy_sync_0_7::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Timer};
use esp_hal::{Async, usb::usb_serial_jtag::UsbSerialJtagRx};
use nebula_hashhammer::{Module, chain::SHARES, host, status};
use nebula_hicd::{
    ChainConfig, ENDPOINT_LIST, GetInfoEndpoint, GetStatusEndpoint, GetUniqueIdEndpoint, Info, Job,
    JobTopic, RebootToPicoBoot, ShareTopic, StartChainEndpoint, Status, StopChainEndpoint,
    TOPICS_IN_LIST, TOPICS_OUT_LIST,
};
use postcard_rpc::{
    define_dispatch,
    header::VarHeader,
    server::{
        Sender, Server, SpawnContext,
        impls::embedded_io_async_v0_7::{
            WireStorage,
            dispatch_impl::{WireRxBuf, WireRxImpl, WireSpawnImpl, WireTxImpl, spawn_fn},
        },
    },
};
use static_cell::ConstStaticCell;

use crate::{module::Esp32S3, usb::HostTx};

/// The longest frame, either way.
const FRAME: usize = 1024;

pub struct Context {
    pub unique_id: u64,
}

impl SpawnContext for Context {
    type SpawnCtxt = ();

    fn spawn_ctxt(&mut self) {}
}

type HostRx = UsbSerialJtagRx<'static, Async>;
pub type AppStorage = WireStorage<HostRx, HostTx, CriticalSectionRawMutex, FRAME, FRAME>;
pub type AppTx = WireTxImpl<CriticalSectionRawMutex, HostTx>;
pub type AppRx = WireRxImpl<HostRx>;
pub type AppServer = Server<AppTx, AppRx, WireRxBuf, Hashboard>;

pub static STORAGE: AppStorage = AppStorage::new();
/// The frame being handled.
pub static RX_BUF: ConstStaticCell<[u8; FRAME]> = ConstStaticCell::new([0; FRAME]);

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
        | RebootToPicoBoot      | async     | restart       |
        | GetInfoEndpoint       | blocking  | info          |
        | StartChainEndpoint    | spawn     | start_chain   |
        | StopChainEndpoint     | async     | stop_chain    |
        | GetStatusEndpoint     | blocking  | status        |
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

/// Stops the chain and restarts: the ESP32-S3 is flashed through its USB
/// JTAG, without a boot loader to go to.
async fn restart(_ctx: &mut Context, _header: VarHeader, _arg: ()) {
    if !host::stop().await {
        defmt::error!("the chain does not stop");
    }
    defmt::info!("restarting");
    // the log's last lines read
    Timer::after(Duration::from_millis(100)).await;
    Esp32S3::restart()
}

fn info(_ctx: &mut Context, _header: VarHeader, _arg: ()) -> Info<'static> {
    host::info(env!("CARGO_PKG_VERSION"))
}

/// A task of its own: the other requests are answered during the start.
#[embassy_executor::task]
async fn start_chain(_ctx: (), header: VarHeader, config: ChainConfig, sender: Sender<AppTx>) {
    let result = host::start(config).await;
    let _ = sender
        .reply::<StartChainEndpoint>(header.seq_no, &result)
        .await;
}

async fn stop_chain(_ctx: &mut Context, _header: VarHeader, _arg: ()) {
    if !host::stop().await {
        defmt::error!("the chain does not stop");
    }
}

fn status(_ctx: &mut Context, _header: VarHeader, _arg: ()) -> Status {
    status::get()
}

fn job(_ctx: &mut Context, _header: VarHeader, job: Job, _sender: &Sender<AppTx>) {
    host::job(job);
}

/// Sends the nonces the chips found to the control board.
#[embassy_executor::task]
pub async fn share_task(sender: Sender<AppTx>) {
    let mut seq: u32 = 0;
    loop {
        let share = SHARES.receive().await;
        seq = seq.wrapping_add(1);
        let _ = sender.publish::<ShareTopic>(seq.into(), &share).await;
    }
}
