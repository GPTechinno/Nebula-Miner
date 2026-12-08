
# Install requirments
install:
    cargo install poststation-cli

run:
    poststation-cli proxy -s E6616408435A6429 -p picoboot/reset -m {}
    sleep 3
    cd nebula-hb-emberone && cargo run --release
# `cb-p4x`: the CoreP4X control board running nebula-cb-p4x, built for the emulator's test pool
# (10.0.2.2:3333) into target/emu. Extra arguments go to the emulator (`--headless --ms 5000`).
# Runs an emulator in its window, its firmware built first: `just emu cb-p4x`
emu target *args:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{ target }}" in
        cb-p4x)
            (cd nebula-cb-p4x && CARGO_TARGET_DIR=target/emu POOL_HOST=10.0.2.2 POOL_PORT=3333 cargo build --release)
            cd nebula-cb-p4x-emu
            cargo run --release -- {{ args }} ../nebula-cb-p4x/target/emu/riscv32imafc-unknown-none-elf/release/nebula-cb-p4x
            ;;
        *)
            echo "unknown emulator {{ target }}: cb-p4x" >&2
            exit 1
            ;;
    esac
