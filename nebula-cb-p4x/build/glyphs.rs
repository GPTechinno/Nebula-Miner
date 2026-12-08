//! The display's glyphs: DejaVu Sans (regular and bold) and DejaVu Sans Mono, rendered by fontdue
//! at the sizes the display uses, as coverage bitmaps in `glyphs.rs` and `coverage.bin` in
//! `OUT_DIR`. The fonts come from `NEBULA_EMU_FONT` (DejaVu Sans, its bold face beside it) and
//! `NEBULA_EMU_FONT_MONO` (DejaVu Sans Mono), which the repository's flake sets.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

use fontdue::{Font, FontSettings};

/// The printable ASCII characters and a few signs.
const ASCII: &str = concat!(
    " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    "[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~°·×–"
);
/// What the large figures need, and `?` for anything else.
const FIGURES: &str = " .,-0123456789?";

/// The faces: font (0 sans, 1 sans bold, 2 mono), style (0 regular, 1 bold, 2 mono), pixel
/// sizes, characters.
const FACES: &[(usize, u8, &[u16], &str)] = &[
    (0, 0, &[11, 12, 13], ASCII),
    (1, 1, &[11, 13, 14, 20], ASCII),
    (1, 1, &[46], FIGURES),
    (2, 2, &[12, 13], ASCII),
];

fn font_path(var: &str) -> PathBuf {
    println!("cargo:rerun-if-env-changed={var}");
    PathBuf::from(env::var(var).unwrap_or_else(|_| {
        panic!("{var}: the path of a DejaVu font (set by nebula-miner's flake: `nix develop`)")
    }))
}

/// Renders the faces into `out`: `glyphs.rs` (the faces and glyph metrics) and `coverage.bin`
/// (the glyphs' coverage, row by row, one byte a pixel).
pub fn render(out: &Path) {
    let sans = font_path("NEBULA_EMU_FONT");
    let bold = sans.with_file_name("DejaVuSans-Bold.ttf");
    let mono = font_path("NEBULA_EMU_FONT_MONO");
    let fonts: Vec<Font> = [&sans, &bold, &mono]
        .iter()
        .map(|path| {
            let data = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            Font::from_bytes(data, FontSettings::default())
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        })
        .collect();
    let mut faces = String::new();
    let mut glyphs = String::new();
    let mut coverage = Vec::new();
    let mut count = 0;
    for &(font, style, sizes, chars) in FACES {
        let font = &fonts[font];
        for &size in sizes {
            let px = f32::from(size);
            let line = font
                .horizontal_line_metrics(px)
                .expect("a font without horizontal metrics");
            let first = count;
            let mut chars: Vec<char> = chars.chars().collect();
            chars.sort_unstable();
            for ch in chars {
                let (metrics, bitmap) = font.rasterize(ch, px);
                // fontdue's ymin is the bitmap's bottom above the baseline; `top` points down
                let top = -(metrics.ymin + metrics.height as i32);
                writeln!(
                    glyphs,
                    "    Glyph {{ ch: {}, advance: {:?}, left: {}, top: {top}, width: {}, height: {}, offset: {} }},",
                    ch as u32, metrics.advance_width, metrics.xmin, metrics.width, metrics.height,
                    coverage.len()
                )
                .unwrap();
                coverage.extend_from_slice(&bitmap);
                count += 1;
            }
            writeln!(
                faces,
                "    Face {{ style: {style}, size: {size}, ascent: {:?}, line_height: {:?}, glyphs: {first}..{count} }},",
                line.ascent, line.new_line_size
            )
            .unwrap();
        }
    }
    let source = format!(
        "pub static FACES: [Face; {}] = [\n{faces}];\n\npub static GLYPHS: [Glyph; {count}] = [\n{glyphs}];\n",
        faces.lines().count()
    );
    fs::write(out.join("glyphs.rs"), source).expect("glyphs.rs");
    fs::write(out.join("coverage.bin"), coverage).expect("coverage.bin");
}
