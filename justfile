
# Install requirments
install:
    cargo install poststation-cli

run:
    poststation-cli proxy -s E6616408435A6429 -p picoboot/reset -m {}
    sleep 3
    cd nebula-hb-emberone && cargo run --release
# `cb-p4x`: the CoreP4X control board running nebula-cb-p4x, built for the emulator's test pool
# (10.0.2.2:3333) into target/emu, and the emberOne/00 hashboards on its USB-C port running
# nebula-hb-emberone on the RP2040's boot ROM. Extra arguments go to the emulator
# (`--headless --ms 5000`, `--boards 3`).
# `forgeaxe`: Forge Axe hashboards running nebula-hb-forgeaxe on the RP2350, each driven as a
# control board drives it, every share checked (`--boards 2`, `--easy-bits 16`, `--headless`).
# `hashhammer`: HashHammer hashboards (`--board 4x70-v2`, `4x70-v3`, `8x70-v3`) running nebula-hb-hashhammer on an RP2040 in their
# module's place, booted by the RP2040's boot ROM, the same (`--supply-off MS --supply-on MS`).
# `nerdqaxe`: NerdQAxe++ hashboards running nebula-hb-nerdqaxe on a Pico in their display module's
# place, booted by the RP2040's boot ROM, the same.
# Runs an emulator in its window, its firmware built first: `just emu cb-p4x`
emu target *args:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{ target }}" in
        cb-p4x)
            (cd nebula-hb-emberone && cargo build --release)
            (cd nebula-cb-p4x && CARGO_TARGET_DIR=target/emu POOL_HOST=10.0.2.2 POOL_PORT=3333 cargo build --release --no-default-features --features log-uart)
            cd nebula-cb-p4x-emu
            cargo run --release -- --hb-rom ../../upstream/pico-bootrom-rp2040/release/b2.elf {{ args }} \
                ../nebula-cb-p4x/target/emu/riscv32imafc-unknown-none-elf/release/nebula-cb-p4x \
                ../nebula-hb-emberone/target/thumbv6m-none-eabi/release/nebula-hb-emberone
            ;;
        forgeaxe)
            (cd nebula-hb-forgeaxe && cargo build --release)
            cd nebula-hb-forgeaxe-emu
            cargo run --release -- {{ args }} \
                ../nebula-hb-forgeaxe/target/thumbv8m.main-none-eabihf/release/nebula-hb-forgeaxe
            ;;
        hashhammer)
            (cd nebula-hb-hashhammer && cargo build --release)
            cd nebula-hb-hashhammer-emu
            cargo run --release -- --rom ../../upstream/pico-bootrom-rp2040/release/b2.elf {{ args }} \
                ../nebula-hb-hashhammer/target/thumbv6m-none-eabi/release/nebula-hb-hashhammer
            ;;
        nerdqaxe)
            (cd nebula-hb-nerdqaxe && cargo build --release)
            cd nebula-hb-nerdqaxe-emu
            cargo run --release -- --rom ../../upstream/pico-bootrom-rp2040/release/b2.elf {{ args }} \
                ../nebula-hb-nerdqaxe/target/thumbv6m-none-eabi/release/nebula-hb-nerdqaxe
            ;;
        *)
            echo "unknown emulator {{ target }}: cb-p4x, forgeaxe, hashhammer, nerdqaxe" >&2
            exit 1
            ;;
    esac
