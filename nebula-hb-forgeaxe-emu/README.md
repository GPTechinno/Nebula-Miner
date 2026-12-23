# nebula-hb-forgeaxe-emu

The Braiins Forge Axe emulated as a Nebula hashboard: its RP2350B on
[rp2350-rax](https://github.com/GPTechinno/rp2350-rax) running the hashboard firmware
(`nebula-hb-forgeaxe`) unmodified, its four BM1370 in parallel, its TPS53647 regulator, the SLG46826
supervisor, its TMP102s and TMP464, its EMC2302 and two fans, its boards' EEPROMs, its status LEDs
and LED ring; each board driven as the control board drives it, a `nebula-host` session over the
board's USB: its chain started, jobs sent, every share it finds checked.

![An emulated Forge Axe hashing](docs/window.png)

A board hashing: drawn (there is no KiCad project of it), its four chips coloured by their dies'
temperature, its ring lit as the firmware lights it, its fans' speed, its status LEDs; what it
measures and does, what the control board's side of it saw; the emulation's pace, its buttons, the
logs.

## Running

In the flake's shell of the repository's root (`nix develop`, or direnv):

```sh
just emu forgeaxe --fast --easy-bits 14
```

which builds the hashboard firmware, then runs

```sh
cargo run --release -- --fast --easy-bits 14 \
    ../nebula-hb-forgeaxe/target/thumbv8m.main-none-eabihf/release/nebula-hb-forgeaxe
```

PAUSE, REAL TIME (off by default: the boards run as fast as they can) and RESTART are in the
window; `--boards N` runs several; `--headless` prints the logs and a summary instead, for `--ms` of
virtual time.

## What it does

The RP2350B boots its flash image as the boot ROM would. The firmware reads the boards' EEPROMs
(Braiins' records, `HB FAHB0001`, `PSU FAPS0001`, `CB FACB0001`, `FP FAFP0001`), sets the
TPS53647 up and starts the supervisor's heartbeat. The control board's side starts the chain
without a supply or a frequency, so the board uses its own (1.15 V, 600 MHz; `--vdd`, `--freq`),
with a ticket of 256 and BIP 320's version mask (`--ticket`), sends it a job every 5 s (`--job-ms`)
and checks the header of each share it sends back.

- **Chain**: four BM1370, `bm13xx-model`'s chain with the `bm1370` crate's model, at 115 200 baud, then 520 833 after
  the firmware's `change_baudrate` (with the domain's relays and its last chip's clock output);
  each chip searching the part of the nonce space its nonce offset gives it. The chain starts
  after 11 s of virtual time and mines while its frequency rises, 43 s to 600 MHz. The chips get 2 %
  of their hashes wrong at the supply their frequency needs, e times more for each 14 mV under it,
  and a hash domain stops 40 mV under it until the next reset (`nebula-emu-common`'s `Silicon`, a
  model of its own: 865 mV and 0.37 mV per MHz, up to 24 mV more by domain; `--aged MV` asks for
  more). It does not know the width of the cores' clock pulses, which the firmware sets.
- **Supply**: the TPS53647 at 0x71, the `tps53647` crate's model through `nebula-emu-common`, three
  phases fitted: its NVM at its factory values (VR12.0), its soft start to VBOOT once `PWR_EN`
  (GPIO33) turns it on (`ON_OFF_CONFIG` at its default: the pin alone), `VR_RDY` (GPIO30) after
  it, the slew to `VOUT_COMMAND` within `VOUT_MAX`, its telemetry and protections; its input, load
  current and temperature from the board.
- **Supervisor**: the SLG46826 at 0x08 lets the regulator on while the firmware's heartbeat (a
  rising edge on register 0x7A) came in the last 10 s, an assumed timeout.
- **Temperatures**: the TMP102s at 0x48 (hashboard) and 0x49 (PSU); the TMP464 at 0x4A, the
  `tmp464` crate's model, its conversions in turn: its local channel, and each die once the
  chip's register 0x54 routes its diode out (value 2), an open diode before.
- **Fans**: the EMC2302 at 0x2E in direct setting mode, each fan at its drive (6000 RPM at full,
  stalled below 10 %), full speed 4 s after power-up without a write from the host; their tach
  counts.
- **Heat**: the chips' power (16.2 W each at 600 MHz and 1.15 V) heats the board and the dies
  toward a steady temperature that the fans' airflow lowers; the firmware's fan loop holds the
  board near its 47 °C target.
- **Lights**: the four status LEDs (GPIO6 to 9, lit low) and the ring of 16 WS2812 on GPIO45,
  decoded from the PIO's pulses.

The emulated chips hash on the host, a few thousand hashes per millisecond of virtual time
(`--budget`): at a ticket of 256 a nonce takes hours, so `--easy-bits N` has them report the hashes
with N leading zero bits instead, which real chips would not. `--trace-uart` logs the chain's
serial line, `--fast` runs rax's fast loop (the same run, faster).

## The diagnosis

`--diag` has each board diagnose itself first (`--diag-min` and `--diag-max` narrow its
frequencies, MHz), then prints its points; `--power W`, given once or more, then allows it that
power, each for `--power-ms`. `--stop MS` stops the boards then. `--flash FILE` keeps the board's flash from one run to the next, so a
diagnosis is read back by the next run:

```sh
cargo run --release -- --headless --fast --ms 1700000 --budget 20 --flash /tmp/fa.bin --diag $FIRMWARE
cargo run --release -- --headless --fast --ms 400000 --budget 20 --flash /tmp/fa.bin --power 25 --power 60 $FIRMWARE
```

The whole diagnosis takes 24 minutes of virtual time: 13 points, from 11.2 W at 100 MHz to 82.9 W at
700 MHz, the most efficient at 300 MHz (12.1 J/TH of the emulated chips, which make errors when their
clock is slow, as the real ones do).

## A run

One board, headless, `--fast`: 70 s of virtual time in 4 to 5 s with `--easy-bits` 12 to 15, every
share valid, spread over the four chips.

## License

GPL-3.0-or-later, as the repository.
