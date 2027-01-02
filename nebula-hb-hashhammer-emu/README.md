# nebula-hb-hashhammer-emu

The HashHammer (4x70 v2, 4x70 v3 or 8x70 v3) emulated as a Nebula hashboard, an RP2040 in its 40-pin module's place: the
RP2040 on [rp2040-rax](https://github.com/GPTechinno/rp2040-rax), booted by its boot ROM, running
the hashboard firmware (`nebula-hb-hashhammer`) unmodified; the board's four or eight BM1370 in
parallel, its TPS53647 regulator, its bus switches and token ring, its TCA9535 expander, its ADS1115
(v2) or TMP468 (v3) on the dies' diodes, its TMP1075, its EMC2301 and fan; each board driven as the control board drives it, a
`nebula-host` session over the RP2040's USB: its chain started, jobs sent, every share it finds
checked.

![An emulated HashHammer hashing](docs/window.png)

A board hashing: drawn (from its schematic), a 4x70 v2, its chips coloured by their dies' temperature,
the RP2040 module and its LED, the board's LEDs, the regulator's stages, the fan's speed; what it
measures and does, what the control board's side of it saw, a button for its 12 V; the emulation's
pace, its buttons, the logs.

## Running

In the flake's shell of the repository's root (`nix develop`, or direnv):

```sh
just emu hashhammer --fast --easy-bits 14
```

which builds the hashboard firmware, then runs

```sh
cargo run --release -- --rom ../../upstream/pico-bootrom-rp2040/release/b2.elf --fast --easy-bits 14 \
    ../nebula-hb-hashhammer/target/thumbv6m-none-eabi/release/nebula-hb-hashhammer
```

(the RP2040's boot ROM, `b2.elf` of Raspberry Pi's `pico-bootrom-rp2040` release, is not in the
repository). PAUSE, REAL TIME (off by default: the boards run as fast as they can) and RESTART are
in the window, and a 12 V button on each board; `--board 4x70-v2` (the default), `4x70-v3` or
`8x70-v3` chooses the board; `--boards N` runs several; `--headless` prints the
logs and a summary instead, for `--ms` of virtual time, `--supply-off MS` and `--supply-on MS`
switching every board's 12 V, `--open-diode CHIP` breaking a chip's diode off,
`--diode-over DEGREES` having the first chip's read that much over its die (v3), `--hot-die MS` having
the first chip's die run away. The log says when the module drives a line high into a board without
its 12 V, when the expander drives a pin the board drives, and when a die is above its sensor's second limit.

## What it does

- **Module connector**: the RP2040 powered by its USB, the board's 3.3 V on the I2C lines' pull-ups
  while its 12 V is on. SEL (GPIO12) hands the board's bus to the module and lets SR_CLK (GPIO13)
  clock SR_DAT (GPIO14) into the board-select flip-flop; the board's I2C devices answer while both
  hold. The emulation runs in 25 µs slices while the module selects the board, so the switches
  follow the token as the firmware clocks it.
- **Chain**: four or eight BM1370, `bm13xx-model`'s chain with the `bm1370` crate's model, behind a
  level shifter powered by the chips' I/O supplies: on a v2, VLS_OE (GPIO11) enables it and the
  chips' reset is on GPIO10; on a v3 it is always on and the reset is on GPIO11; 115 200 baud, then
  520 833 after the firmware's `change_baudrate()`. The frequency ramp to 600 MHz takes about 55 s
  of virtual time.
- **Expander**: the TCA9535 at 0x20, its pins as the schematics have them: the I/O supplies (P15), the
  regulator's enable (pulled down) and its VR_RDY (P16 and P17 on a v2, the other way round on a v3),
  the alerts (idle high), the LEDs lit low, the diode multiplexer of a v2 (P10 to P13), the strap of
  a v3 (P10, high with eight chips).
- **Supply**: the TPS53647 at 0x71, the `tps53647` crate's model through `nebula-emu-common`, its
  NVM at its factory values (VR12.0, IMAX 120 A) and three phases fitted, two or four on a v3; its soft start to VBOOT
  once its enable turns it on (`ON_OFF_CONFIG` at its default: the pin alone), VR_RDY after
  it, the slew to `VOUT_COMMAND` within `VOUT_MAX`; a power-on reset when the 12 V comes back.
- **Dies, v3**: the TMP468 at 0x48, the `tmp464` crate's model, each channel open until its chip
  routes its diode out, then 12 to 35.5 °C over its die; its THERM2 lights the red LED
  and leaves the regulator on.
- **Dies, v2**: the ADS1115 at 0x4B converts the voltage of the diode the multiplexer selects, on 2.5 mA,
  once the chip routes it out (register 0x54 = 2): a diode with its own offset, the silicon's band
  gap at 1.205 V and its curvature, so that the firmware's references and slope meet a diode that
  is not quite the one they assume; with none selected the current source's node sits at 2.4 V.
- **Sensors and fan**: the TMP1075 at 0x4A, by the module, seeing 85 % of the board's rise over the
  ambient; `nebula-emu-common`'s EMC2302 model as an EMC2301 (product 0x37) at 0x2F and one fan
  (5000 RPM at full, 1900 on a v3, stalled below 10 %, full speed 4 s after power-up without a write).
- **Heat**: the chips' power (18.4 W each at 600 MHz and 1.15 V) heats the board, the dies and the
  regulator toward a steady temperature that the fan's airflow lowers; the firmware's fan loop
  holds the hottest die near 55 °C.
- **12 V**: off, every part of the board loses its state, the I2C lines fall and the chain stops;
  back on, the firmware connects to the board again and the control board's next start runs.

The emulated chips hash on the host, a few thousand hashes per millisecond of virtual time
(`--budget`): at a ticket of 256 a nonce takes hours, so `--easy-bits N` has them report the hashes
with N leading zero bits instead, which real chips would not. `--trace-uart` logs the chain's
serial line, `--fast` runs rax's fast loop (the same run, faster).

One board, headless, `--fast --easy-bits 14`: 260 s of virtual time in 40 s, the 12 V cut at 120 s
and back at 130 s, 16 146 shares, every one valid and spread over the four chips; the firmware's
dies 1.5 to 2.5 °C above the emulated ones.

## License

GPL-3.0-or-later, as the repository.
