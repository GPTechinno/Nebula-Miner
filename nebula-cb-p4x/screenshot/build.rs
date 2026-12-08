//! The display's glyphs and logo, as the firmware's build makes them.

#[path = "../build/glyphs.rs"]
mod glyphs;
#[path = "../build/logo.rs"]
mod logo;

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../build/glyphs.rs");
    println!("cargo:rerun-if-changed=../build/logo.rs");
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    glyphs::render(Path::new(&out));
    logo::render(Path::new(&out), Path::new("../assets/nebula-logo.png"));
}
