# nebula-hb-nerdqaxe-emu

The NerdQAxe++ emulated as a Nebula hashboard, a Raspberry Pi Pico in its display module's place:
the Pico's RP2040 on [rp2040-rax](https://github.com/GPTechinno/rp2040-rax), booted by its boot
ROM, running the hashboard firmware (`nebula-hb-nerdqaxe`) unmodified; the board's four BM1370,
their ADCs converting their dies' temperatures, their I/O supplies, its TPS53647 regulator, its
two TMP1075, its EMC2302 and two fans; each board driven as the control board drives it, a
`nebula-host` session over the Pico's USB: its chain started, jobs sent, every share it finds
checked.

![An emulated NerdQAxe++ hashing](docs/window.png)

A board hashing: its top rendered from its KiCad project (revision 5.1.2,
`assets/render-board.sh`, without the display module), its four chips coloured by their dies'
temperature, the regulator's power stages lit while on, the Pico in the module's socket with its
LED, the fans' speed, the lines the Pico drives; what it measures and does, what the control
board's side of it saw, a button for its 12 V; the emulation's pace, its buttons, the logs.

## Running

In the flake's shell of the repository's root (`nix develop`, or direnv):

```sh
just emu nerdqaxe --fast --easy-bits 19
```

which builds the hashboard firmware, then runs

```sh
cargo run --release -- --rom ../../upstream/pico-bootrom-rp2040/release/b2.elf --fast --easy-bits 19 \
    ../nebula-hb-nerdqaxe/target/thumbv6m-none-eabi/release/nebula-hb-nerdqaxe
```

(the RP2040's boot ROM, `b2.elf` of Raspberry Pi's `pico-bootrom-rp2040` release, is not in the
repository). PAUSE, REAL TIME (off by default: the boards run as fast as they can) and RESTART are
in the window, and a 12 V button on each board; `--boards N` runs several; `--headless` prints the
logs and a summary instead, for `--ms` of virtual time, `--supply-off MS` and `--supply-on MS`
switching every board's 12 V.

## What it does

- **Pico**: powered by its USB, its 3.3 V the board's 3.3 V rail, so the fan controller and the
  sensors answer whenever it runs; the bus's pull-ups up.
- **Chain**: four BM1370, `bm13xx-model`'s chain with the `bm1370` crate's model, behind the level shifter whose chip
  side is the chips' 1.2 V: no traffic and the chips in reset without LDO_EN (GPIO13), held in
  reset by RESET (GPIO10) or without their core supply; 115 200 baud, then 520 833 after the
  firmware's `change_baudrate()`. The frequency ramp to 600 MHz takes about 55 s of virtual time.
  Each chip's ADC converts its die's temperature as the firmware's `read_die_temp()` reads it
  (`ADC_VOLTAGE_DATAOUT`, its two series of conversions).
- **Supply**: the TPS53647 at 0x71, the `tps53647` crate's model through `nebula-emu-common`, its
  NVM at its factory values (VR12.0, IMAX 120 A) and three phases fitted (the fourth's CSP pin tied
  to 3.3 V); its soft start to VBOOT once PWR_EN (GPIO11) turns it on (`ON_OFF_CONFIG` at its
  default: the pin alone), VR_RDY (GPIO12) after it, the slew to `VOUT_COMMAND` within `VOUT_MAX`;
  it answers only with the 12 V, and gets a power-on reset when the 12 V comes back.
- **Sensors and fans**: a TMP1075 at 0x48 by the chips, seeing the board's temperature, one at 0x49
  by the power stages, half way from the board's to the regulator's; `nebula-emu-common`'s
  EMC2302 model at 0x2E and two fans (5000 RPM at full, stalled below 10 %, full speed 4 s after
  the Pico's power-up without a write), turning only with the 12 V.
- **Heat**: the chips' power (18.4 W each at 600 MHz and 1.15 V) heats the board, the dies and the
  regulator toward a steady temperature that the fans' airflow lowers, as in the HashHammer's
  emulator; the firmware's fan loop holds the hottest die near 55 °C.
- **12 V**: off, the regulator stops answering and loses its state, the chips lose their core
  supply and the fans stop; back on, the firmware takes the board again and the control board's
  next start runs.

The emulated chips hash on the host, a few thousand hashes per millisecond of virtual time
(`--budget`): at a ticket of 256 a nonce takes hours, so `--easy-bits N` has them report the hashes
with N leading zero bits instead, which real chips would not. At 2000 hashes a millisecond,
`--easy-bits 19` gives about the nonce rate of a real board at a ticket of 256 (4 a second): the
firmware's die reads hold the chain for 2.5 s, and bm13xx-chain drops the nonces beyond 16 meanwhile,
so fewer easy bits, more nonces, lose some at each read. `--trace-uart` logs the chain's serial line,
`--fast` runs rax's fast loop (the same run, faster).

One board, headless, `--fast --easy-bits 19 --supply-off 120000 --supply-on 130000`: 200 s of
virtual time in 21 s; the chain started at 56.7 s, the 12 V cut seen at 122.0 s, the board taken
again at 130.5 s and its chain started again at 193.3 s; 267 shares, every one valid and spread
over the four chips. Over 260 s, 510 shares, every one valid. The dies read 45 to 61 °C while the
fans held the hottest near 55 °C.

## License

GPL-3.0-or-later, as the repository.
