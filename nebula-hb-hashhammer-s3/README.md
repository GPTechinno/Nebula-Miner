# nebula-hb-hashhammer-s3

The Nebula hashboard firmware for the HashHammer (4x70 v2, 4x70 v3, 8x70 v3), with an
ESP32-S3 (a BPI-Leaf-S3) in place of the 40-pin Linux module the board was made for. What it does
with the board is [`nebula-hashhammer`](../nebula-hashhammer), shared with the RP2040's
[`nebula-hb-hashhammer`](../nebula-hb-hashhammer), whose README describes it; this crate has the
ESP32-S3's pins, its watchdog and its USB.

## Wiring the Leaf-S3 to the module connector (J200)

The Leaf-S3 is powered by its USB-C port: leave J200's 5 V (pins 2 and 4) and 3.3 V unconnected.
The board's 3.3 V shows on the I2C lines (pulled up by the board alone), which is how the firmware knows the
board is powered; until then it drives nothing high into it.

| Signal | J200 | ESP32-S3 |
|---|---|---|
| chain TX (to the chips' CI) | 18 | GPIO37, UART1 TX |
| chain RX (from their RO) | 16 | GPIO38, UART1 RX |
| v2: chips' reset, active low | 19 | GPIO8 |
| v2: VLS_OE, the level shifter's enable | 40 | GPIO21 |
| v3: chips' reset, active low | 12 | GPIO21 |
| v3: BI, the chain's busy input, held low | 11 | GPIO15 |
| SEL, the board's bus to the module | 33 | GPIO13 |
| SR_CLK, the board-select token's clock | 29 | GPIO11 |
| SR_DAT, the token | 31 | GPIO12 |
| BUTTON (unused) | 13 | GPIO16 |
| I2C SDA | 27 | GPIO10 |
| I2C SCL | 28 | GPIO47 |
| GND | 34, 39 | GND |

From a v2 to a v3, one wire moves (GPIO21, from pin 40 to pin 12) and one is added (GPIO15).

The board alone in its chain: fit J100 (last device). GPIO37 is free on modules without octal
PSRAM only.

## The USB port

The ESP32-S3's USB Serial/JTAG carries both the JTAG (flashing, the log over RTT) and a serial port
on which the control board's postcard-rpc frames (`nebula-hicd`) go in COBS, each ended by a 0. The
boot's own messages come out of the same port: a host sends a 0 before its first frame and drops
what does not decode. `nebula-cb` and `nebula-cb-p4x`, which drive hashboards over USB bulk
endpoints, do not speak to it yet: a PC does.

`picoboot/reset` stops the chain and restarts the firmware.

## Building and flashing

From the repository's root:

```sh
nix develop .#esp -c bash -c "cd nebula-hb-hashhammer-s3 && cargo build --release"
nix develop .#esp -c bash -c "cd nebula-hb-hashhammer-s3 && cargo run --release"  # flash, then the log
```

With another probe plugged in, name the Leaf-S3's (`probe-rs list`) in `PROBE_RS_PROBE`.

**Stop the chain before flashing**, and turn the 12 V off before unplugging the USB cable: the
chips' supplies are enabled by the board's own expander, which keeps its outputs when the module
stops, so the chips would stay supplied with nobody watching them. The EMC2301 then turns the fan
at full speed after 4 s, and the firmware turns the supplies off first thing when it starts.

## Checked, and not

On a board (a 4x70 v2, its chips never started, their supply being faulty): the USB link, the
watchdog (a frozen firmware restarts after 5 s), the board recognised as its 12 V comes, the I2C bus
with the expander, the regulator, the TMP1075 and the fan.

On an emulated ESP32-S3 with the emulated board around it: the start, jobs and shares, a stop in the
middle of a start, a restart with warm chips, the 12 V cut and restored.

Not yet on a board: the serial line to the chips, their diodes, a chain start, anything of a v3; see
also the RP2040 firmware's list.
