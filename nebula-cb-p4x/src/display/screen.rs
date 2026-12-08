//! The display under BLIT: its CPU renderer draws each frame into a canvas in RAM, RGB565,
//! redrawing only the tiles that changed since the frame before; an [`Output`] then shows the
//! rectangles that changed.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::time::Duration;

use blit::input::Input;
use blit::{FrameInfo, PhysicalRect, Size, Tree, Widget};
use blit_cpu::{Pixel, PixelBuffer, PremultipliedRgbaColor, Renderer, RendererConfig};
use blit_gui::image::{ImageData, ImageFormat, ImageHandle, ImagePixels};
use blit_gui::text::FontId;
use embassy_time::Instant;

use super::text;

/// The text system's mono font; `FontId(0)`, the default, is the sans one.
pub const MONO: FontId = FontId(1);

include!(concat!(env!("OUT_DIR"), "/logo.rs"));

/// The logo, straight RGBA, `LOGO_SIDE` pixels a side.
static LOGO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo.rgba"));

/// A pixel of the frame buffers: RGB565 in a little-endian 16-bit word.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct Rgb565(pub u16);

impl Rgb565 {
    /// Its colour, 8 bits a channel.
    pub fn rgb(self) -> [u8; 3] {
        let (r, g, b) = (
            (self.0 >> 11) as u8,
            ((self.0 >> 5) & 0x3F) as u8,
            (self.0 & 0x1F) as u8,
        );
        [
            (r << 3) | (r >> 2),
            (g << 2) | (g >> 4),
            (b << 3) | (b >> 2),
        ]
    }
}

impl Pixel for Rgb565 {
    fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self((u16::from(red >> 3) << 11) | (u16::from(green >> 2) << 5) | u16::from(blue >> 3))
    }

    fn to_rgba(self) -> PremultipliedRgbaColor {
        let [red, green, blue] = self.rgb();
        PremultipliedRgbaColor {
            red,
            green,
            blue,
            alpha: 255,
        }
    }

    fn blend_translucent(&mut self, color: PremultipliedRgbaColor) {
        let below = self.to_rgba();
        let inverse = 255 - u16::from(color.alpha);
        let channel = |back: u8, front: u8| (u16::from(back) * inverse / 255) as u8 + front;
        *self = Self::from_rgb(
            channel(below.red, color.red),
            channel(below.green, color.green),
            channel(below.blue, color.blue),
        );
    }
}

/// Where the frames go.
#[allow(async_fn_in_trait)]
pub trait Output {
    /// Shows the frame drawn on `canvas`, `width` pixels a row; `damage` holds the rectangles
    /// that changed since the frame before, clipped to the canvas.
    async fn show(&mut self, canvas: &[Rgb565], width: usize, damage: &[Rect]);
}

/// A rectangle of pixels, `x0..x1` by `y0..y1`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl Rect {
    /// `rect` within `width` x `height`, if anything of it is.
    fn clip(rect: &PhysicalRect, width: usize, height: usize) -> Option<Self> {
        let x0 = rect.x.clamp(0, width as i32) as usize;
        let y0 = rect.y.clamp(0, height as i32) as usize;
        let x1 = (rect.x + rect.width).clamp(0, width as i32) as usize;
        let y1 = (rect.y + rect.height).clamp(0, height as i32) as usize;
        (x0 < x1 && y0 < y1).then_some(Self { x0, y0, x1, y1 })
    }

    fn area(&self) -> usize {
        (self.x1 - self.x0) * (self.y1 - self.y0)
    }
}

/// Copies frames from a canvas into frame buffers shown in turn, turned half a turn: the
/// canvas's top left pixel becomes the buffers' bottom right one. A buffer holds the frame of
/// `buffers` frames before, so each frame copies what changed in that many frames.
pub struct HalfTurn {
    buffers: usize,
    /// The damage of the frames since the oldest buffer was copied, the oldest first.
    history: Vec<Vec<Rect>>,
    /// Frames copied: the first ones fill whole buffers.
    frames: usize,
}

impl HalfTurn {
    pub fn new(buffers: usize) -> Self {
        Self {
            buffers,
            history: Vec::new(),
            frames: 0,
        }
    }

    /// Copies the frame on `canvas` into `buffer`, which holds the frame `buffers` frames before
    /// (or nothing known, for the first ones); `damage` is what changed since the frame before.
    pub fn copy(
        &mut self,
        canvas: &[Rgb565],
        buffer: &mut [Rgb565],
        width: usize,
        damage: &[Rect],
    ) {
        self.history.push(damage.to_vec());
        while self.history.len() > self.buffers {
            self.history.remove(0);
        }
        if self.frames < self.buffers {
            Self::copy_rect(
                canvas,
                buffer,
                width,
                &Rect {
                    x0: 0,
                    y0: 0,
                    x1: width,
                    y1: canvas.len() / width,
                },
            );
        } else {
            for rect in self.history.iter().flatten() {
                Self::copy_rect(canvas, buffer, width, rect);
            }
        }
        self.frames = self.frames.saturating_add(1);
    }

    fn copy_rect(canvas: &[Rgb565], buffer: &mut [Rgb565], width: usize, rect: &Rect) {
        let pixels = canvas.len();
        for y in rect.y0..rect.y1 {
            let from = &canvas[y * width + rect.x0..y * width + rect.x1];
            // pixel `i` goes to `pixels - 1 - i`: rows reversed, and each row
            let (end, start) = (
                pixels - (y * width + rect.x0),
                pixels - (y * width + rect.x1),
            );
            for (to, from) in buffer[start..end].iter_mut().zip(from.iter().rev()) {
                *to = *from;
            }
        }
    }
}

/// The canvas the renderer draws into.
pub struct Frame {
    pixels: &'static mut [Rgb565],
    width: usize,
    height: usize,
}

impl PixelBuffer for Frame {
    type Pixel = Rgb565;

    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.height
    }

    fn line_mut(&mut self, line: usize) -> &mut [Rgb565] {
        &mut self.pixels[line * self.width..(line + 1) * self.width]
    }
}

pub type Context = Renderer<Frame>;
pub type Ui<'a> = blit::Ui<'a, Context>;

pub struct Screen<O> {
    output: O,
    renderer: Context,
    tree: Tree<Context>,
    /// The rectangles the last frame changed.
    damage: Vec<Rect>,
    /// Frames drawn: the first one finds the canvas holding nothing known.
    frames: u32,
    logo: ImageHandle,
}

/// What a frame cost.
#[derive(Clone, Copy, Default)]
pub struct FrameStats {
    /// Building, laying out, painting and rasterizing, microseconds.
    pub render_us: u32,
    /// Showing it, microseconds.
    pub show_us: u32,
    /// Pixels redrawn.
    pub pixels: u32,
}

impl<O: Output> Screen<O> {
    /// A screen of `width` x `height` pixels drawn on `canvas`; `glyph_cache` bytes keep
    /// rasterized glyphs.
    pub fn new(
        output: O,
        canvas: &'static mut [Rgb565],
        width: usize,
        height: usize,
        glyph_cache: usize,
    ) -> Self {
        assert!(canvas.len() >= width * height);
        let frame = Frame {
            pixels: &mut canvas[..width * height],
            width,
            height,
        };
        let mut renderer = Renderer::new(
            frame,
            Box::new(text::Engine::default()),
            RendererConfig {
                damage_tile_size: 16,
                glyph_cache_capacity: glyph_cache,
            },
        );
        let logo = renderer.create_image(ImageData::new(
            ImagePixels::Static(LOGO),
            ImageFormat::Rgba8,
            LOGO_SIDE,
            LOGO_SIDE,
        ));
        Self {
            output,
            renderer,
            logo,
            tree: Tree::default(),
            damage: Vec::new(),
            frames: 0,
        }
    }

    /// Where the frames go (the screenshots drawn on the PC read it, as the canvas).
    #[allow(dead_code)]
    pub fn output(&self) -> &O {
        &self.output
    }

    /// The canvas, the last frame drawn on it.
    #[allow(dead_code)]
    pub fn canvas(&self) -> &[Rgb565] {
        &*self.renderer.buffer().pixels
    }

    /// The logo, for the widgets.
    pub fn logo(&self) -> ImageHandle {
        self.logo.clone()
    }

    /// Draws the frame `widget` builds on the canvas, then shows what changed.
    pub async fn draw<W: Widget<Context>>(&mut self, widget: W) -> FrameStats {
        let start = Instant::now();
        let frame = self.renderer.buffer();
        let (width, height) = (frame.width, frame.height);
        let size = Size::new(width as f32, height as f32);
        self.renderer.reset_frame();
        let time = Duration::from_micros(start.as_micros());
        self.tree.build(
            &mut self.renderer,
            FrameInfo::new(size),
            time,
            Input::None,
            widget,
        );
        self.tree.layout(&mut self.renderer);
        self.tree.paint(
            &mut self.renderer,
            |renderer, area, radius| renderer.push_clip(area, radius),
            |renderer| renderer.pop_clip(),
        );
        // the canvas holds the frame before, once there was one
        let age = if self.frames > 0 { 1 } else { 0 };
        self.renderer.render(age);
        self.frames = self.frames.saturating_add(1);
        self.damage.clear();
        self.damage.extend(
            self.renderer
                .damage()
                .filter_map(|r| Rect::clip(&r, width, height)),
        );
        let pixels = self.damage.iter().map(Rect::area).sum::<usize>() as u32;
        let rendered = Instant::now();
        self.output
            .show(&*self.renderer.buffer().pixels, width, &self.damage)
            .await;
        let shown = Instant::now();
        FrameStats {
            render_us: (rendered - start).as_micros() as u32,
            show_us: (shown - rendered).as_micros() as u32,
            pixels,
        }
    }
}
