# nebula-hb-emberone-emu

The emberOne/00 hashboard emulated: its RP2040 on [rp2040-rax](https://github.com/GPTechinno/rp2040-rax)
running the hashboard firmware (`nebula-hb-emberone`) unmodified, its chain of twelve BM1362, its
TPS546D24A regulator, its TMP1075 and TMP451 sensors and its SK6812 LED; each board driven as the
control board drives it, a `nebula-host` session over the board's USB: its chain started, jobs
sent, every share it finds checked.

![Four emulated emberOne/00 hashing](docs/window.png)

Four boards hashing: each board rendered from its KiCad project, its LED lit as the firmware sets
it, what it measures and does, what the control board's side of it saw; the emulation's pace, its
buttons, the logs.

## Running

In the flake's shell of the repository's root (`nix develop`, or direnv), with the hashboard
firmware built (`cargo build --release` in `../nebula-hb-emberone`):

```sh
cargo run --release -- --fast --boards 4 --easy-bits 16 \
    ../nebula-hb-emberone/target/thumbv6m-none-eabi/release/nebula-hb-emberone
```

The window shows, for each board:

- the board rendered from the KiCad project of the emberOne/00 (`assets/render-board.sh`), its
  SK6812 lit in the colour the firmware sets: blue idle, yellow starting, green hashing, red error;
- what it measures (VDD, current, power, the board's and the chips' temperatures) and does
  (frequency, hashrate, jobs, nonces, the hashes the host computed for its chips);
- what the control board's side of it saw: chain started, jobs sent, shares valid and invalid, the
  best share;

and PAUSE, REAL TIME (off by default: the boards run as fast as they can) and RESTART, with the
logs. `--headless` prints the logs and a summary instead, for `--ms` of virtual time.

## What it does

It boots each board through the RP2040's boot ROM (`b2.elf` of `upstream/pico-bootrom-rp2040` in
the workspace, `--rom` otherwise), starts its chain as the control board would (4.2 V, 525 MHz,
ticket 256, BIP 320's version mask; `--vdd`, `--freq`, `--ticket`), sends it a job every 5 s
(`--job-ms`) and checks the header of each share it sends back.

Its chain is `bm13xx-model`'s with the `bm1362` crate's model. Its TPS546D24A at 0x24 is the `tps546` crate's model with the board's strap pins (VSEL, MSEL1
and ADRSEL open, MSEL2 shorted to AGND: 1.0 V with its divider at 0.5, until the firmware sets
it), EN/UVLO on GPIO0 (pulled down); its TMP451 at 0x49 the `tmp451` crate's model, a chip's
diode on its remote channel; its TMP1075 at 0x4A the common crate's.

The emulated chips hash on the host, a few thousand hashes per millisecond of virtual time
(`--budget`): at a ticket of 256 a nonce takes hours, so `--easy-bits N` has them report the hashes
with N leading zero bits instead, which real chips would not. `--trace-uart` logs the chain's
serial line, `--fast` runs rax's fast loop (the same run, faster).

Four boards, headless: 40 s of virtual time in 17 s, every share valid.

## License

GPL-3.0-or-later, as the repository. `assets/emberone00-v5.png` is rendered from the KiCad project
of the [emberOne/00](https://github.com/256-Foundation/emberone00-pcb) (its `v5` branch), by the
256 Foundation, under the CERN Open Hardware Licence Version 2 - Strongly Reciprocal.
