fn main() {
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    println!("cargo:rustc-link-arg-bins=-Tdefmt.x");
    for var in ["POOL_HOST", "POOL_PORT", "POOL_USER", "POOL_PASS", "HSE_HZ"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
}
