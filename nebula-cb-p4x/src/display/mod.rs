//! The 480 x 480 screen: the miner's dashboard, drawn by BLIT's CPU renderer on a canvas in
//! PSRAM, whose changed rectangles go into the two frame buffers in PSRAM that the MIPI DSI host
//! streams to the panel in turn.
//!
//! It runs on a thread of its own, below the miner's: the network, the pool and the hashboards
//! take the CPU whenever they have work, the screen gets what is left. A failure on its way up
//! (PSRAM, the DSI bus, the panel) is logged and leaves the screen dark, the miner running.

pub mod gui;
mod panel;
pub mod screen;
mod text;
mod ui;

use core::alloc::Layout;

use defmt::{debug, info, warn};
use embassy_futures::select::select;
use embassy_time::{Duration, Instant, Timer};
use esp_alloc::{HeapRegion, MemoryCapability};
use esp_hal::{
    Blocking,
    i2c::master::I2c,
    mipi_dsi::{MipiDsi, dpi::DsiDpi},
    peripherals::{MIPI_DSI, PSRAM, VDMA_CH0},
    psram::{Psram, PsramConfig},
};
use esp_rtos::{
    embassy::Executor,
    thread::{Stack, ThreadSpawner},
};
use static_cell::{ConstStaticCell, StaticCell};

use crate::{ioe::Ioe, status};
use gui::{SIZE, View};
use panel::Panel;
use screen::{HalfTurn, Output, Rect, Rgb565, Screen, Ui};

/// The display thread's stack, bytes: BLIT builds and lays out its tree recursively.
const STACK_SIZE: usize = 32 * 1024;
/// Its priority, below the main thread's.
pub const PRIORITY: usize = 0;
/// A frame: 480 x 480 pixels of RGB565.
const FRAME_BYTES: usize = SIZE * SIZE * 2;
/// Frames at most this often.
const FRAME_INTERVAL: Duration = Duration::from_millis(250);
/// The DMA starts on a committed frame buffer within two frames; longer is a fault.
const COMMIT_TIMEOUT: Duration = Duration::from_millis(100);
/// Rasterized glyphs kept, bytes.
const GLYPH_CACHE: usize = 64 * 1024;

/// What the screen takes from the chip.
pub struct Parts {
    pub psram: PSRAM<'static>,
    pub dsi: MIPI_DSI<'static>,
    pub vdma: VDMA_CH0<'static>,
    /// The bus of the I/O expander, which switches the screen's supply, reset and backlight.
    pub i2c: I2c<'static, Blocking>,
}

/// Starts the screen's thread.
pub fn start(parts: Parts) {
    static STACK: ConstStaticCell<Stack<STACK_SIZE>> = ConstStaticCell::new(Stack::new());
    let thread = ThreadSpawner::from_static(STACK.take())
        .with_name("display")
        .with_priority(PRIORITY)
        .spawn(move || {
            static EXECUTOR: StaticCell<Executor> = StaticCell::new();
            EXECUTOR
                .init(Executor::new())
                .run(move |spawner| match display_task(parts) {
                    Ok(token) => spawner.spawn(token),
                    Err(_) => warn!("display: no task"),
                })
        });
    // detached: it runs for the program's life
    drop(thread);
}

#[derive(defmt::Format)]
enum Error {
    /// PSRAM did not start.
    NoPsram,
    /// No room in PSRAM for the frame buffers.
    NoFrameBuffers,
    Dsi(esp_hal::mipi_dsi::ConfigError),
    Panel(esp_hal::mipi_dsi::dbi::Error),
}

#[embassy_executor::task]
async fn display_task(parts: Parts) {
    match bring_up(parts).await {
        Ok((screen, panel)) => run(screen, panel).await,
        Err(e) => warn!("display: {}; the screen stays dark", e),
    }
}

/// The two frame buffers the DSI host streams in turn.
struct Frames {
    dpi: DsiDpi<'static>,
    turn: HalfTurn,
}

impl Output for Frames {
    async fn show(&mut self, canvas: &[Rgb565], width: usize, damage: &[Rect]) {
        let back = self.dpi.framebuffer_mut();
        // SAFETY: a frame buffer of `FRAME_BYTES` bytes, 64-byte aligned, pixels of two bytes
        let back = unsafe {
            core::slice::from_raw_parts_mut(back.as_mut_ptr().cast::<Rgb565>(), back.len() / 2)
        };
        self.turn.copy(canvas, back, width, damage);
        self.dpi.commit();
        // until the DMA reads the new frame, the old one is not to be drawn into
        if embassy_time::with_timeout(COMMIT_TIMEOUT, self.dpi.wait_for_commit_async())
            .await
            .is_err()
        {
            warn!("display: the DMA did not take the new frame");
        }
    }
}

/// PSRAM for the canvas, the frame buffers and the heap, then the panel and the DSI host.
async fn bring_up(parts: Parts) -> Result<(Screen<Frames>, Panel), Error> {
    // sixteen lines at 250 MHz, half the 500 MHz PLL it runs from (which 200 MHz does not
    // divide); its size read from the chip; the mapping outlives the driver
    let psram = Psram::new(parts.psram, PsramConfig::default());
    let (start, size) = psram.raw_parts();
    if size == 0 {
        return Err(Error::NoPsram);
    }
    info!("display: PSRAM {} MB", size / (1024 * 1024));
    // SAFETY: the PSRAM after the code and the statics, mapped for the program's life, used by
    // nothing else
    unsafe {
        esp_alloc::HEAP.add_region(HeapRegion::new(
            start,
            size,
            MemoryCapability::External.into(),
        ));
    }
    let canvas = frame()?;
    // SAFETY: `FRAME_BYTES` bytes, 64-byte aligned, as pixels of two bytes
    let canvas = unsafe {
        core::slice::from_raw_parts_mut(canvas.as_mut_ptr().cast::<Rgb565>(), SIZE * SIZE)
    };
    let frames = [frame()?, frame()?];

    let mut panel = Panel::new(Ioe::new(parts.i2c.into_async())).await;
    let mut dsi = MipiDsi::new(parts.dsi, parts.vdma, panel::dsi_config()).map_err(Error::Dsi)?;
    panel
        .reset(&mut dsi.dbi(panel::VIRTUAL_CHANNEL))
        .await
        .map_err(Error::Panel)?;
    let dpi = dsi.dpi(panel::dpi_config(), &frames).map_err(Error::Dsi)?;
    panel.init().await;
    info!("display: {} x {} on the DSI bus", SIZE, SIZE);
    let frames = Frames {
        dpi,
        turn: HalfTurn::new(2),
    };
    let screen = Screen::new(frames, canvas, SIZE, SIZE, GLYPH_CACHE);
    Ok((screen, panel))
}

/// A frame's memory in PSRAM, black.
fn frame() -> Result<&'static mut [u8], Error> {
    let layout = Layout::from_size_align(FRAME_BYTES, 64).map_err(|_| Error::NoFrameBuffers)?;
    // SAFETY: a layout of non-zero size; the block is never freed
    let block = unsafe { esp_alloc::HEAP.alloc_caps(MemoryCapability::External.into(), layout) };
    if block.is_null() {
        return Err(Error::NoFrameBuffers);
    }
    // SAFETY: `FRAME_BYTES` bytes, allocated above, owned from here on
    let buffer = unsafe { core::slice::from_raw_parts_mut(block, FRAME_BYTES) };
    buffer.fill(0);
    Ok(buffer)
}

/// Draws the dashboard each time the status changes, at most every `FRAME_INTERVAL`, and each
/// second for the uptime.
async fn run(mut screen: Screen<Frames>, mut panel: Panel) -> ! {
    let mut drawn: Option<(status::Status, u64)> = None;
    loop {
        let now = Instant::now();
        let status = status::snapshot();
        let uptime = now.as_secs();
        let changed = drawn
            .as_ref()
            .is_none_or(|(s, u)| *s != status || gui::uptime_text(*u) != gui::uptime_text(uptime));
        if changed {
            let first = drawn.is_none();
            let logo = screen.logo();
            let view = View {
                status: &status,
                logo: &logo,
                uptime,
            };
            let stats = screen.draw(|ui: Ui<'_>| gui::dashboard(ui, &view)).await;
            if first {
                panel.backlight(true).await;
                info!(
                    "display: first frame in {} us, shown in {} us",
                    stats.render_us, stats.show_us
                );
            }
            debug!(
                "display: frame drawn in {} us, {} pixels changed, shown in {} us",
                stats.render_us, stats.pixels, stats.show_us
            );
            drawn = Some((status, uptime));
        }
        // the next change, or the next second
        let next_second = Instant::from_secs(uptime + 1);
        select(status::CHANGED.wait(), Timer::at(next_second)).await;
        Timer::at(now + FRAME_INTERVAL).await;
    }
}
