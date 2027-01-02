# nebula-cb-emu

The whole Nebula miner emulated: the control board (a NUCLEO-H743ZI2 on
[stm32h7-rax](https://github.com/GPTechinno/stm32h7-rax) running `nebula-cb` unmodified), up to
seven emberOne/00 hashboards (`nebula-hb-emberone-emu`'s, running `nebula-hb-emberone`) on a
full-speed USB hub on its OTG FS port, its Ethernet through a router to the host, and a test
Stratum V1 pool on the host that checks every share.

![The miner emulated: the NUCLEO, three hashboards, the test pool](docs/window.png)

The control board mining (its green LED), three hashboards on the hub hashing, the test pool's
shares accepted; the logs of all, or of the control board, the hashboards or the pool.

## Running

In the flake's shell of the repository's root (`nix develop`, or direnv), with the hashboard
firmware built (`cargo build --release` in `../nebula-hb-emberone`) and the control board's built
for the test pool, which it takes at build time:

```sh
cd ../nebula-cb
POOL_HOST=10.0.2.2 POOL_PORT=3333 POOL_USER=bc1qemulated.cb cargo build --release --target-dir target/emu
cd ../nebula-cb-emu
cargo run --release -- --fast --boards 7 --easy-bits 16 \
    ../nebula-cb/target/emu/thumbv7em-none-eabihf/release/nebula-cb \
    ../nebula-hb-emberone/target/thumbv6m-none-eabi/release/nebula-hb-emberone
```

The window shows:

- the NUCLEO-H743ZI2, its three LEDs lit as the firmware sets them (green mining, yellow pool up
  without a board hashing, red no pool), its Ethernet link and CN13's VBUS;
- the control board's state, RESET (a system reset; the firmware's watchdog and software resets
  are handled too), PAUSE and REAL TIME (on by default: the pool is real);
- the test pool's client and shares;
- each hashboard's card as in `nebula-hb-emberone-emu`, with its hub port and USB address and an
  UNPLUG (PLUG IN) button that takes its cable out of the hub (and in again): the firmware drops
  the board and enumerates it again;
- the logs, all or by source.

`--headless` prints the logs and a summary instead, for `--ms` of virtual time (`--quiet` hides
the hashboards' logs there).

## What it does

It runs the control board firmware on an emulated NUCLEO-H743ZI2 and the hashboard firmware on up
to seven emulated emberOne/00 (`--boards`) on the ports of a full-speed USB hub (`--direct`: one
board on the root port), CN13's VBUS switched by PD10 as the firmware expects (low: on). The hub
and the boards' USB devices on it are `nebula-usb-hub`'s, which `nebula-cb-p4x-emu` puts on the
CoreP4X's USB-C port too. With `--forgeaxe ELF`, Forge Axes too (`--forgeaxes N`, 1 by
default, after the emberOne/00s, seven boards in all; `HB_ELF` may then be left out):
`nebula-hb-forgeaxe-emu`'s, their RP2350 on rp2350-rax running `nebula-hb-forgeaxe`, starting
their chain at their own supply and frequency, as every board does. With `--hashhammer ELF`,
HashHammers too (`--hashhammers N`, 1 by default, after the Forge Axes, within the same seven;
`--hashhammer-board` `4x70-v2`, the default, `4x70-v3` or `8x70-v3`): `nebula-hb-hashhammer-emu`'s, an RP2040 in their module's place on rp2040-rax, booted by
the same boot ROM (`--rom`), running `nebula-hb-hashhammer`, their 12 V on; their BM1370s
start after a frequency ramp of about 56 s. With `--nerdqaxe ELF`, NerdQAxe++ too (`--nerdqaxes
N`, 1 by default, after the HashHammers, within the same seven): `nebula-hb-nerdqaxe-emu`'s, a
Pico in their display module's place on rp2040-rax, booted by the same boot ROM, running
`nebula-hb-nerdqaxe`, their 12 V on; their four BM1370 start at 1.2 V, then run at their own
1.15 V and 600 MHz after a frequency ramp of about 56 s. The window draws each board as its own
emulator does.

The NUCLEO's Ethernet reaches a router on the host (DHCP, DNS, NAT; the host is 10.0.2.2), and a
test Stratum V1 pool listens on 127.0.0.1:3333 (`--pool-port`, `--no-pool`): BIP 310 version
rolling, a difficulty of 1e-5 (`--pool-diff`), a new block every 60 s (`--job-s`), each share
checked against the header it rebuilds from the coinbase and the extranonces; a share for a job a
new block made stale is rejected.

The boards run in turn by slices of 100 µs; the chips take `--easy-bits` and `--budget` (hashes
per slice, 200 by default) as in `nebula-hb-emberone-emu`; `--trace-net` logs the TCP segments,
`--fast` runs rax's fast loop.

Two boards headless for 60 s: the hub and both boards enumerated, their chains started after
25 s, about 21,000 shares accepted by the pool (all but the few of a job made stale by a new
block). Seven boards: 32 s of virtual time in 38 s, 1,226 shares accepted, none rejected; while
the chips hash, about a third of real time, the host computing their hashes (fewer with
`--budget`).

## License

GPL-3.0-or-later, as the repository.
