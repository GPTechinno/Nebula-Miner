//! The postcard-rpc server: types, dispatch and handlers.

use core::sync::atomic::{Ordering, compiler_fence};

use embassy_rp::{peripherals::USB, usb};
use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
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
        impls::embassy_usb_v0_6::{
            PacketBuffers,
            dispatch_impl::{
                WireRxBuf, WireRxImpl, WireSpawnImpl, WireStorage, WireTxImpl, spawn_fn,
            },
        },
    },
};
use static_cell::ConstStaticCell;

use crate::module::Rp2040;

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

/// Stops the chain, then restarts in the USB boot loader, which watches neither
/// the chips nor their supply. A chain that does not stop gets a plain restart
/// instead, which turns its supply off.
async fn picoboot_reset(_ctx: &mut Context, _header: VarHeader, _arg: ()) {
    if !host::stop().await {
        defmt::error!("the chain does not stop: restarting without the boot loader");
        Rp2040::restart();
    }
    defmt::info!("restarting in the USB boot loader");
    // it would end the boot loader too
    embassy_rp::pac::WATCHDOG
        .ctrl()
        .modify(|w| w.set_enable(false));
    embassy_rp::rom_data::reset_to_usb_boot(0, 0);
    loop {
        compiler_fence(Ordering::SeqCst);
    }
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
