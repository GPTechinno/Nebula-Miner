//! The display's logo, decoded at build time.

use std::path::Path;

/// Decodes the square PNG at `png` into straight RGBA bytes, `logo.rgba` in `out`, its side in
/// `logo.rs`.
pub fn render(out: &Path, png: &Path) {
    println!("cargo:rerun-if-changed={}", png.display());
    let name = png.display().to_string();
    let file = std::fs::File::open(png).expect(&name);
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().expect(&name);
    let mut rgba = vec![0; reader.output_buffer_size().expect(&name)];
    let info = reader.next_frame(&mut rgba).expect(&name);
    assert_eq!(
        info.color_type,
        png::ColorType::Rgba,
        "{name}: RGBA expected"
    );
    assert_eq!(info.width, info.height, "{name}: a square expected");
    rgba.truncate(info.buffer_size());
    std::fs::write(out.join("logo.rgba"), &rgba).expect("logo.rgba");
    std::fs::write(
        out.join("logo.rs"),
        format!(
            "/// The logo's side, pixels.\npub const LOGO_SIDE: u32 = {};\n",
            info.width
        ),
    )
    .expect("logo.rs");
}
