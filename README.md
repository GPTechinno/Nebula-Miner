# nebula-miner

A miner made of a control board and USB hashboards: the control board (an STM32H7) talks to
the pool over Ethernet and drives its hashboards over USB, through hubs, with
[postcard-rpc](https://github.com/jamesmunns/postcard-rpc) frames on a vendor interface (two bulk
endpoints per board, compatible with poststation).

| Crate | What |
|---|---|
| `nebula-hicd` | The interface: endpoints (`nebula/info`, `nebula/chain/start`, `nebula/chain/stop`, `nebula/status`), topics (`nebula/job` to the board, `nebula/share` from it) and their types |
| `nebula-hb-emberone` | The hashboard firmware, for the [emberOne/00](https://github.com/256-Foundation/emberone00-pcb)'s RP2040 (embassy-rp): its chain of twelve BM1362 through bm13xx-rs, its TPS546D24A over PMBus, its TMP1075 and TMP451, its LED |
| `nebula-host` | The control board's side, `no_std` and without I/O: the frames, a `Session` per hashboard (info, chain start, jobs, status), the shares' header, hash and difficulty |
| `nebula-cb` | The control board firmware, for a NUCLEO-H743ZI2 (embassy `main` for its USB host, from the branch `otg-host-zlp-and-channels` of the fork Georges760/embassy (embassy-rs/embassy#7718 and #7719): the zero-length packet that ends an OUT transfer of whole packets, the H7's 16 host channels): up to seven hashboards on the OTG FS port (CN13), alone or behind a hub; a Stratum V1 pool (`stratum-v1`) over Ethernet; each board gets its own extranonce2, its nonces that meet the pool's difficulty are submitted |
| `nebula-hb-emberone-emu` | The emberOne/00 on `rp2040-rax`: the RP2040 running the hashboard firmware, its chain of BM1362, regulator, sensors and LED; `nebula-hb-emberone-emu` runs boards against `nebula-host` sessions and checks every share, in a window |
| `nebula-cb-emu` | The whole miner emulated, in a window: the NUCLEO-H743ZI2 on `stm32h7-rax` running `nebula-cb` (its OTG FS host, its Ethernet through a router to the host), emberOne/00 boards of `nebula-hb-emberone-emu` on a USB hub on its port, and a test Stratum V1 pool on the host that checks every share |
| `nebula-hm1366` | A hashboard design started from the bitaxeUltra (KiCad, not finished) |

## Building

A devenv (Rust with the `thumbv6m-none-eabi` and `thumbv7em-none-eabihf` targets, probe-rs,
picotool) is kept out of git; each crate builds from its own directory. The two emulators have
their own (nightly Rust from their `rust-toolchain.toml`, which their windows' toolkit,
[BLIT](https://github.com/nicoburniske/blit), needs; the Wayland libraries it opens; the DejaVu
fonts the windows embed at build time, from `NEBULA_EMU_FONT` and `NEBULA_EMU_FONT_MONO`).

```sh
cd nebula-hb-emberone && cargo build --release    # then: cargo run --release (picotool, USB boot)
cd nebula-cb && POOL_USER=<address>.<worker> cargo build --release    # cargo run: probe-rs
```

`nebula-cb` takes its pool from the environment at build time: `POOL_HOST` (default
`public-pool.io`), `POOL_PORT` (21496), `POOL_USER`, `POOL_PASS` (`x`); and the HSE's frequency,
`HSE_HZ`: the ST-LINK's MCO, 8 MHz by default (8000000), but its firmware can set another, and
some give 6.25 MHz (6250000), which leaves the USB host's clock at 37.5 MHz if built for 8: no
device answers then. On a NUCLEO-H743ZI2, CN13's VBUS needs SB77 fitted (PD10 to the power
switch), and its data lines SB21 and SB22.

## The emulator

```sh
cd nebula-hb-emberone-emu
cargo run --release -- --fast --boards 4 --easy-bits 16 \
    ../nebula-hb-emberone/target/thumbv6m-none-eabi/release/nebula-hb-emberone
```

opens a window with each board rendered from its KiCad project (`assets/render-board.sh`), its
SK6812 lit in the colour the firmware sets (blue idle, yellow starting, green hashing, red error),
what it measures (VDD, current, power, temperatures) and does (frequency, jobs, nonces), what the
control board's side of it saw (chain started, jobs sent, shares valid and invalid), the logs, and
PAUSE, REAL TIME (by default the boards run as fast as they can) and RESTART. `--headless` prints
the logs and a summary instead, for `--ms` of virtual time. It boots each board through the RP2040's boot ROM (`b2.elf` of `upstream/pico-bootrom-rp2040`,
`--rom` otherwise), starts its chain as the control board would (4.2 V, 525 MHz, ticket 256, BIP
320's version mask; `--vdd`, `--freq`, `--ticket`), sends it a job every 5 s (`--job-ms`) and
checks the header of each share it sends back. The emulated chips hash on the host, a few thousand
hashes per millisecond of virtual time (`--budget`): at a ticket of 256 a nonce takes hours, so
`--easy-bits N` has them report the hashes with N leading zero bits instead, which real chips would
not. `--trace-uart` logs the chain's serial line. Four boards, headless: 40 s of virtual time in
17 s, every share valid.

## The whole miner emulated

```sh
cd nebula-cb
POOL_HOST=10.0.2.2 POOL_PORT=3333 POOL_USER=bc1qemulated.cb cargo build --release --target-dir target/emu
cd ../nebula-cb-emu
cargo run --release -- --fast --boards 7 --easy-bits 16 \
    ../nebula-cb/target/emu/thumbv7em-none-eabihf/release/nebula-cb \
    ../nebula-hb-emberone/target/thumbv6m-none-eabi/release/nebula-hb-emberone
```

opens a window with the NUCLEO-H743ZI2 drawn, its three LEDs lit as the firmware sets them (green
mining, yellow pool up without a board hashing, red no pool), its Ethernet link and CN13's VBUS;
the control board's state, RESET, PAUSE and REAL TIME (on by default: the pool is real); the test
pool's client and shares; each hashboard's card as in `nebula-hb-emberone-emu`, with its hub port
and USB address and an UNPLUG (PLUG IN) button that takes its cable out of the hub (in again);
the logs, all or by source. `--headless` prints the logs and a summary instead, for `--ms` of
virtual time (`--quiet` hides the hashboards' logs there). It runs the control board firmware on
an emulated NUCLEO-H743ZI2 and the hashboard firmware on up to seven emulated emberOne/00 (`--boards`) on the ports of a full-speed USB hub (`--direct`: one board
on the root port), CN13's VBUS switched by PD10 as the firmware expects (low: on). The NUCLEO's
Ethernet reaches a router on the host (DHCP, DNS, NAT; the host is 10.0.2.2), and a test Stratum V1
pool listens on 127.0.0.1:3333 (`--pool-port`, `--no-pool`): BIP 310 version rolling, a difficulty
of 1e-5 (`--pool-diff`), a new block every 60 s (`--job-s`), each share checked against the header
it rebuilds from the coinbase and the extranonces. The boards run in turn by slices of 100 µs; the
chips take `--easy-bits` and `--budget` (hashes per slice, 200 by default) as in
`nebula-hb-emberone-emu`; `--trace-net` logs the TCP segments. Two boards headless for 60 s: the hub
and both boards enumerated, their chains started after 25 s, about 21,000 shares accepted by the
pool (all but the few of a job made stale by a new block). Seven boards: 32 s of virtual time in
38 s, 1,226 shares accepted, none rejected; while the chips hash, about a third of real time, the
host computing their hashes (fewer with `--budget`).

## License

The crates of this repository are licensed under the GNU General Public License, version 3 or
(at your option) any later version (`GPL-3.0-or-later`); see `LICENSE`.

`nebula-hb-emberone-emu/assets/emberone00-v5.png` is rendered from the KiCad project of the
[emberOne/00](https://github.com/256-Foundation/emberone00-pcb) (its `v5` branch), by the 256
Foundation, under the CERN Open Hardware Licence Version 2 - Strongly Reciprocal.
