# nebula-hb-nerdqaxe

The Nebula hashboard firmware for the NerdQAxe++ (four BM1370 on one supply, a three-phase
TPS53647), with a Raspberry Pi Pico (RP2040) in place of the display module the board was made
for: the control board drives it over USB (`nebula-hicd`), the board names itself (`NerdQAxe++`,
4 × BM1370) and runs its chain at its own supply and frequency (1.15 V, 600 MHz) unless told
otherwise.

## Wiring a Pico to the module socket (U30)

The Pico is powered by the USB host, and the board's 5 V reaches its VSYS too (behind the
board's 1N5819 and the Pico's own diode). The Pico's 3.3 V output feeds the board's whole 3.3 V
rail: the board has no 3.3 V regulator of its own.

| Signal | U30 | Pico | RP2040 |
|---|---|---|---|
| TXD, to the chips' CI (through the level shifter) | 19 | 11 | GPIO8, UART1 TX |
| RXD, from their RO | 20 | 12 | GPIO9, UART1 RX |
| SDA | 21 | 4 | GPIO2, I2C1 SDA |
| SCL | 22 | 5 | GPIO3, I2C1 SCL |
| RESET, the chips' reset, low resets (pulled down) | 2 | 14 | GPIO10 |
| PWR_EN, the regulator's ENABLE (pulled down) | 5 | 15 | GPIO11 |
| VR_RDY, the regulator's output ready (pulled up) | 6 | 16 | GPIO12 |
| LDO_EN, the chips' 1.2 V and 0.8 V (pulled down) | 8 | 17 | GPIO13 |
| 3.3 V, the board's rail | 1, 13 | 36 (3V3 OUT) | |
| 5 V, the board's | 12 | 39 (VSYS) | |
| GND | 11, 14, 15, 23, 24 | 3, 8, 13, 18, 38 | |

**The 3.3 V**: the Pico's 3V3 OUT is rated for about 300 mA, and the board's 3.3 V feeds the
chips' 1.2 V and 0.8 V LDOs besides the fan controller, the sensors and the pull-ups. Measure
what a running board draws on its 3.3 V pins before relying on the Pico for it; otherwise add a
3.3 V regulator on the board's 5 V.

The board's solder jumpers: JP2 closed (PWR_EN to the regulator's ENABLE), JP1 closed (the
board's 5 V buck to its 5 V rail, which feeds the regulator, its power stages and the fans' PWM
level shifter), JP3 open (three phases).

## What it does

The fan controller (EMC2302 at 0x2E) and the sensors (TMP1075 at 0x48 by the chips and 0x49 by the
regulator) answer whenever the Pico runs. The regulator (TPS53647 at 0x71) takes its 5 V from the
board's 12 V, so it answers only with the 12 V in: the firmware takes the board when it answers
and sets it up (IMAX 90 A, three phases, VOUT_MAX 1.4 V, its over-temperature, input
over-voltage and output over-current limits), and lets go of the board when it stops answering.
A TPS546 at 0x24 in its place is revision 7, which this firmware does not drive: it is left alone.

A chain start: both fans at full speed, the input checked (11 to 13 V), every enable low for
250 ms, the I/O supplies (LDO_EN) up for 100 ms, the regulator set up again and enabled at
1.2 V (or the supply asked, if higher; 1.4 V at most), VR_RDY and the output checked, 500 ms,
the chips out of reset for 250 ms, enumerated (four expected) and set up, 520 833 baud through
`change_baudrate()`, the frequency ramp (about a minute, watched: an overheat, the 12 V going or a
stop command ends it), version rolling, then the supply asked. Stopping: the chips in reset, the
regulator off and PWR_EN low, 500 ms, then LDO_EN low.

The dies' temperatures: while the chain hashes, the chain task reads one die through its ADC
(`Chain::read_die_temp()`) 5 s after the last one, between the jobs and the nonces: a read holds
the chain for about 2.5 s, during which bm13xx-chain keeps 16 responses at most and drops the
nonces beyond them (about 11 nonces in 2.5 s at a ticket of 256 and 600 MHz).

The fans keep the hottest die at 55 °C (or the board at 45 °C before any die is read), at 30 % at
least and full speed from 65 °C on a die, 70 °C on the board or 90 °C on the regulator (the
hotter of its own reading and its sensor's); above 70 °C on a die, 75 °C on the board or 95 °C on
the regulator (its over-temperature warning) the chain stops until it cools 5 °C. The status
gives the board's sensor, the regulator's sensor and the hottest die.

## Not checked on hardware

Nobody has run it on a board yet: everything here comes from the board's schematic (revision
5.1.2) and was run only in [`nebula-hb-nerdqaxe-emu`](../nebula-hb-nerdqaxe-emu): the Pico's
3.3 V for the board, the regulator's IMAX and limits, the fans' tach (two poles assumed), the die
temperature readings.
