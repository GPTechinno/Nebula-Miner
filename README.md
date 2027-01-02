# nebula-miner

A miner made of a control board and USB hashboards: the control board (an STM32H7) talks to
the pool over Ethernet and drives its hashboards over USB, through hubs, with
[postcard-rpc](https://github.com/jamesmunns/postcard-rpc) frames on a vendor interface (two bulk
endpoints per board, compatible with poststation).

| Crate | What |
|---|---|
| `nebula-hicd` | The interface: endpoints (`nebula/info`, `nebula/chain/start`, `nebula/chain/stop`, `nebula/status`; `nebula/envelope`, `nebula/diag/start`, `nebula/diag`, `nebula/diag/point` and `nebula/power/set` for a board that diagnoses itself, below), topics (`nebula/job` to the board, `nebula/share` from it) and their types |
| `nebula-diag` | A hashboard's diagnosis of itself, `no_std` and without I/O: the search of the best supply for each frequency, the judgement of a setting by the chips' hash counters, the board's curve of settings by power, its records in flash |
| `nebula-hb-emberone` | The hashboard firmware, for the [emberOne/00](https://github.com/256-Foundation/emberone00-pcb)'s RP2040 (embassy-rp): its chain of twelve BM1362 through bm13xx-rs, its TPS546D24A over PMBus, its TMP1075 and TMP451, its LED |
| `nebula-hb-forgeaxe` | The hashboard firmware for the Braiins Forge Axe's RP2350B (embassy-rp), on its own USB port: its four BM1370 in parallel through bm13xx-rs, its three-phase TPS53647 over PMBus, its TMP102s and TMP464 (the four dies), its two fans on an EMC2302, the SLG46826 supervisor's heartbeat, its LED ring and status LEDs; the boards' EEPROMs logged |
| `nebula-hb-hashhammer` | The hashboard firmware for the HashHammer (4x70 v2, 4x70 v3, 8x70 v3, told apart by itself), an RP2040 (a Pico) in place of its 40-pin Linux module, on its own USB port: its four or eight BM1370 in parallel through bm13xx-rs, its TPS53647 over PMBus, the board's bus and token ring, its I/O expander (supplies, LEDs), the dies' diodes on its ADS1115 (v2) or TMP468 (v3), its TMP1075, its fan on an EMC2301 |
| `nebula-host` | The control board's side, `no_std` and without I/O: the frames, a `Session` per hashboard (info, chain start, jobs, status), the shares' header, hash and difficulty |
| `nebula-cb` | The control board firmware, for a NUCLEO-H743ZI2 (embassy `main` for its USB host, which ends an OUT transfer of whole packets with a zero-length packet and gives the H7 its 16 host channels since embassy-rs/embassy#7718 and #7726): up to seven hashboards on the OTG FS port (CN13), alone or behind a hub; a Stratum V1 pool (`stratum-v1`) over Ethernet; each board gets its own extranonce2, its nonces that meet the pool's difficulty are submitted |
| `nebula-emu-common` | What the emulators share: the BM13xx chains on `bm13xx-model` (each chip's model from its crate), the I2C devices several hashboards carry (the TPS53647, through the `tps53647` crate's model, the TMP1075, the EMC2302) and what the boards' own devices are built on, the SK6812 read from its pin, the firmwares' defmt logs, real-time pacing, the windows' toolkit |
| `nebula-hb-emberone-emu` | The emberOne/00 on `rp2040-rax`: the RP2040 running the hashboard firmware, its chain of BM1362, regulator, sensors and LED; `nebula-hb-emberone-emu` runs boards against `nebula-host` sessions and checks every share, in a window |
| `nebula-hb-forgeaxe-emu` | The Braiins Forge Axe on `rp2350-rax`: the RP2350B running its hashboard firmware, its four BM1370, regulator, supervisor, sensors, fans and lights; boards run against `nebula-host` sessions, every share checked, in a window |
| `nebula-hb-hashhammer-s3` | The same board with an ESP32-S3 (a BPI-Leaf-S3) in its module's place, its frames in COBS on the ESP32-S3's USB serial port; built in the flake's `esp` shell |
| `nebula-hashhammer` | What both HashHammer firmwares do with the board: its bus and expander, regulator, diodes, fan, chain and safety stops, generic over the module's peripherals |
| `nebula-hb-hashhammer-emu` | The HashHammer (4x70 v2, 4x70 v3, 8x70 v3) on `rp2040-rax`: the RP2040 in its module's place running its hashboard firmware, its BM1370s, regulator, expander, sensors and fan, its 12 V switchable; boards run against `nebula-host` sessions, every share checked, in a window |
| `nebula-cb-emu` | The whole miner emulated, in a window: the NUCLEO-H743ZI2 on `stm32h7-rax` running `nebula-cb` (its OTG FS host, its Ethernet through a router to the host), emberOne/00 boards of `nebula-hb-emberone-emu` on a USB hub on its port, and a test Stratum V1 pool on the host that checks every share |
| `nebula-cb-p4x` | The control board firmware for an M5Stack CoreP4X (ESP32-P4, esp-hal 1.3): up to three hashboards on its USB-C host port (the full-speed OTG), alone or behind a hub; the pool over Ethernet; a dashboard on its 480 × 480 screen |
| `nebula-cb-p4x-emu` | The miner on the CoreP4X emulated, in a window: the ESP32-P4 on `esp32p4-rax` running `nebula-cb-p4x` (its I2C devices, its Ethernet through a router to the host, its screen, its USB-C host port), emberOne/00 boards of `nebula-hb-emberone-emu` on a USB hub on that port, and the test pool |
| `nebula-usb-hub` | What the control board emulators put on their USB host port: a full-speed hub of up to seven ports with the hashboards' emulated RP2040s on them, or one RP2040 alone, transaction by transaction |
| `nebula-test-pool` | The test Stratum V1 pool the control board emulators run on the host: BIP 310 version rolling, a set difficulty, a new block now and then, each share rebuilt from its job and extranonces and checked |
| `nebula-hm1366` | A hashboard design started from the bitaxeUltra (KiCad, not finished) |

## The power, not the frequency

A control board does not know its hashboards' chips: it can give each an electrical power, and the
board picks the setting that makes the most hashes with it. For that a board diagnoses itself, on
the control board's command (`nebula/diag/start`), where it is, with its own chips, heatsink, fan
and supply: from a frequency its chips hold well, up to its first limit then down from there, it
finds the supply that makes the most right hashes for a joule, by the chips' own hash counters (a
lower one takes less power until too many hashes are wrong), and measures each setting (power,
hashrate, errors, temperature, fan). The points stay in its flash, for the control board to read
(`nebula/diag/point`); `nebula/power/set` then takes a power within them. While it mines, the board
keeps to that power by its own measurements, and raises its supply when its chips start to make
more errors than when it was diagnosed. `nebula-hb-forgeaxe` does it so far.

## Building

The flake's shell (`nix develop`, or direnv's `use flake`) has all of it: stable Rust from
`rust-toolchain.toml` with the `thumbv6m-none-eabi`, `thumbv8m.main-none-eabihf`, `thumbv7em-none-eabihf` and
`riscv32imafc-unknown-none-elf` targets, probe-rs
and just for the firmware; for the emulators' windows
([BLIT](https://github.com/nicoburniske/blit) 0.1 from crates.io), the Wayland and fontconfig
libraries they open and the DejaVu fonts they embed at build time (`NEBULA_EMU_FONT`,
`NEBULA_EMU_FONT_MONO`). Each crate builds from its own directory.

```sh
cd nebula-hb-emberone && cargo build --release    # then: cargo run --release (probe-rs, an SWD probe)
cd nebula-hb-forgeaxe && cargo build --release    # the same, on the RP2350's SWD
cd nebula-hb-hashhammer && cargo build --release  # the same, on a Pico
nix develop .#esp -c bash -c "cd nebula-hb-hashhammer-s3 && cargo run --release"  # on a BPI-Leaf-S3
cd nebula-hb-nerdqaxe && cargo build --release    # the same, on a Pico
cd nebula-cb && POOL_USER=<address>.<worker> cargo build --release    # cargo run: probe-rs, the ST-LINK
cd nebula-cb-p4x && POOL_USER=<address>.<worker> cargo build --release    # cargo run: probe-rs, the ESP32-P4's USB JTAG
```

`nebula-cb` takes its pool from the environment at build time: `POOL_HOST` (default
`public-pool.io`), `POOL_PORT` (21496), `POOL_USER`, `POOL_PASS` (`x`); and the HSE's frequency,
`HSE_HZ`: the ST-LINK's MCO, 8 MHz by default (8000000), but its firmware can set another, and
some give 6.25 MHz (6250000), which leaves the USB host's clock at 37.5 MHz if built for 8: no
device answers then. On a NUCLEO-H743ZI2, CN13's VBUS needs SB77 fitted (PD10 to the power
switch), and its data lines SB21 and SB22.

## The emulators

- [`nebula-hb-emberone-emu`](nebula-hb-emberone-emu): emberOne/00 hashboards on `rp2040-rax`
  running the hashboard firmware, each driven as the control board drives it, every share
  checked.
- [`nebula-hb-forgeaxe-emu`](nebula-hb-forgeaxe-emu): Forge Axe hashboards on `rp2350-rax` running their
  hashboard firmware, each driven as the control board drives it, every share checked
  (`just emu forgeaxe`).
- [`nebula-hb-hashhammer-emu`](nebula-hb-hashhammer-emu): HashHammer hashboards (v2, v3), an RP2040
  on `rp2040-rax` in each one's module place running their hashboard firmware, each driven as the
  control board drives it, every share checked (`just emu hashhammer`).
- [`nebula-cb-emu`](nebula-cb-emu): the whole miner, the NUCLEO-H743ZI2 on `stm32h7-rax` running
  the control board firmware, up to seven of those hashboards on a USB hub, a router to the host
  and a test Stratum V1 pool.
- [`nebula-cb-p4x-emu`](nebula-cb-p4x-emu): the miner on the CoreP4X, its ESP32-P4 on
  `esp32p4-rax` running the CoreP4X's control board firmware, its screen, up to three of those
  hashboards on the same USB hub on its USB-C port, a router to the host and the test pool
  (`just emu cb-p4x` builds both firmware and opens it).

All open a window (BLIT) showing the boards and what they do; `--headless` prints the logs and a
summary instead. Their READMEs show the windows and how to run them.

## License

The crates of this repository are licensed under the GNU General Public License, version 3 or
(at your option) any later version (`GPL-3.0-or-later`); see `LICENSE`.

`nebula-hb-emberone-emu/assets/emberone00-v5.png` is rendered from the KiCad project of the
[emberOne/00](https://github.com/256-Foundation/emberone00-pcb) (its `v5` branch), by the 256
Foundation, under the CERN Open Hardware Licence Version 2 - Strongly Reciprocal.
