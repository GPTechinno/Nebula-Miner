fn main() {
    for var in ["POOL_HOST", "POOL_PORT", "POOL_USER", "POOL_PASS"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
}
