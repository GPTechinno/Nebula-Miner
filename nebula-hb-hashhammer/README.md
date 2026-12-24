# nebula-hb-hashhammer

The Nebula hashboard firmware for the HashHammer 4x70 v2 (four BM1370 in parallel), with an RP2040
in place of the 40-pin Linux module the board was made for: the control board drives it over USB
(`nebula-hicd`), the board names itself (`HashHammer 4x70 v2`, 4 × BM1370) and runs its chain at
its own supply and frequency (1.15 V, 600 MHz) unless told otherwise. What it does with the board is
in [`nebula-hashhammer`](../nebula-hashhammer), which the ESP32-S3's firmware
([`nebula-hb-hashhammer-s3`](../nebula-hb-hashhammer-s3)) shares; the RP2040's pins, watchdog and USB
are here.

## Wiring a Pico to the module connector (J200)

The RP2040 is powered by the USB host, not by the board: leave J200's 5 V (pins 2 and 4)
unconnected. The board's 3.3 V shows on the I2C lines (100 kΩ pull-ups), which is how the firmware
knows the board is powered; until then it drives nothing high into it.

| Signal | J200 | Pico | RP2040 |
|---|---|---|---|
| chain TX (to the chips' CI) | 18 | 11 | GPIO8, UART1 TX |
| chain RX (from their RO) | 16 | 12 | GPIO9, UART1 RX |
| chips' reset, active low | 19 | 14 | GPIO10 |
| VLS_OE, the level shifter's enable | 40 | 15 | GPIO11 |
| SEL, the board's bus to the module | 33 | 16 | GPIO12 |
| SR_CLK, the board-select token's clock | 29 | 17 | GPIO13 |
| SR_DAT, the token | 31 | 19 | GPIO14 |
| BUTTON (unused) | 13 | 20 | GPIO15 |
| I2C SDA | 27 | 4 | GPIO2, I2C1 SDA |
| I2C SCL | 28 | 5 | GPIO3, I2C1 SCL |
| GND | 6, 9, 14, 20, 25, 30, 34, 39 | 3, 8, 13, 18 | |

The board alone in its chain: fit J100 (last device).

## What it does

Once the board's 3.3 V is up, the firmware takes the board's bus (SEL), empties the boards' token
ring and clocks a token into this board, then checks it is this revision: an ADS1115 at 0x4B and no
TMP468 at 0x48 (the production revision's die sensor, with another expander pin map); any other
board is left alone. It sets the TCA9535 up, every output at its safe level first: the chips' I/O
supplies (P15) and the regulator's enable (P16) low, its VR_RDY (P17) read, the four LEDs (P03 to
P06, lit low: alive, hashing, overheat, chips powered) and the dies' diode multiplexer (P10 to
P13). Then the TPS53647 at 0x71: VID table, three phases, VOUT_MAX 1.2 V, its over-temperature,
input over-voltage and output over-current limits (1.1 × its IMAX).

A chain start: the fan at full speed, and seen turning (no fan, no supply), the regulator's boot
voltage and output set, the I/O supplies and the regulator enabled, VR_RDY and the output checked,
then VLS_OE high, the chips held 5 s in reset under supply, enumerated (exactly four) and set up
(their diodes routed out), 520 833 baud through `change_baudrate()`, the diodes' references taken,
the frequency ramp, version rolling. It takes about a minute, during which the other requests are
answered; a stop command, or anything that stops the chain, ends it. Stopping: VLS_OE low, the chips
in reset, the supplies off and their enables read back low.

What stops the chain, starting or running: a die or the board too hot, a die's temperature missing
for 10 s, the fan stopped, the board's supply gone, even for a moment. The module's watchdog (5 s)
is fed only while the cooling and chain tasks run, and the first thing the firmware does with a board
is to turn its supplies off: they are enabled by the board's expander, which keeps them on when the
module stops. The EMC2301's own watchdog turns the fan at full speed after 4 s without a word.

The dies' temperatures: the multiplexer puts one chip's diode on the board's constant current, the
ADS1115 reads its voltage (AIN0 − AIN1, ±1.024 V). Each diode's voltage is taken once against the
TMP1075 while the chips idle, once it no longer moves (chips still warm from their work would be
read too cold ever after: up to a minute then), and kept: a colder board later gives new
references, the colder the nearer the dies are to the board's sensor. The slope assumes the lowest band gap a diode's fit
gives, so a die reads a little warmer rather than cooler. The fan (EMC2301 at 0x2F) keeps the
hottest die at 55 °C (or the board at 45 °C before any die is read), at 30 % at least and full speed
from 65 °C on a die, 70 °C on the board or 95 °C on the regulator; above 70 °C on a die or 75 °C on
the board the chain stops until it cools 5 °C.

## Not checked on hardware

Everything here comes from the board's v2 schematic and was run only in
[`nebula-hb-hashhammer-emu`](../nebula-hb-hashhammer-emu): the I2C bus at 50 kHz on the board's
own 100 kΩ pull-ups (the module's pull-ups unknown), the diode current's 2.5 mA and the diodes'
voltages, the regulator's VID table, IMAX and phases as the board's was programmed, the fan's tach
(two poles assumed).
