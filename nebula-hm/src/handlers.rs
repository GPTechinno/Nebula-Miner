use core::sync::atomic::{compiler_fence, Ordering};

use embassy_time::{Instant, Timer};
use nebula_hicd::{Asic, Chain, Info, Job};
use postcard_rpc::{header::VarHeader, server::Sender};

use crate::app::{AppTx, Context, TaskContext};

/// This is an example of a BLOCKING handler.
pub fn unique_id(ctx: &mut Context, _header: VarHeader, _arg: ()) -> u64 {
    ctx.unique_id
}

/// Also a BLOCKING handler
pub fn picoboot_reset(_ctx: &mut Context, _header: VarHeader, _arg: ()) {
    embassy_rp::rom_data::reset_to_usb_boot(0, 0);
    loop {
        // Wait for reset...
        compiler_fence(Ordering::SeqCst);
    }
}

pub fn info<'a>(_ctx: &mut Context, _header: VarHeader, _arg: ()) -> Info<'a> {
    Info {
        version: env!("CARGO_PKG_VERSION"),
        chain: Chain {
            asic: Asic::Bm1370,
            cnt: 1,
        },
    }
}

pub async fn hash_job(ctx: &mut Context, _header: VarHeader, _arg: Job, _sender: &Sender<AppTx>) {
    // show green LED
    ctx.led_green.set_high();
    ctx.led_red.set_low();
    todo!("hash job")
}

pub async fn stop_hashing(
    ctx: &mut Context,
    _header: VarHeader,
    _arg: (),
    _sender: &Sender<AppTx>,
) {
    // show yellow LED (green+red)
    ctx.led_green.set_high();
    ctx.led_red.set_high();
    todo!("stop hashing")
}
