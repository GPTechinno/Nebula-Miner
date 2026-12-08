# nebula-cb-p4x-emu

The Nebula control board on an M5Stack CoreP4X emulated: its ESP32-P4 on
[esp32p4-rax](https://github.com/GPTechinno/esp32p4-rax) running `nebula-cb-p4x` unmodified, its
log out of UART0, the devices on its internal I2C bus, its Ethernet through a router to the host,
its screen on the MIPI DSI link, and a test Stratum V1 pool on the host, in a window.

![The CoreP4X emulated: its screen showing the dashboard, the control board's state, the test pool, the logs](docs/window.png)

The CoreP4X drawn from the front (its aluminium frame, the black bezel, the 480 × 480 screen at
its size) showing the dashboard the firmware draws; the control board with its rails on, its
Ethernet link up and its DHCP lease, its display streaming; the test pool with the firmware
authorized and a job sent; the logs.

## Running

From the repository's root, in its flake's shell (`nix develop`, or direnv), `just emu cb-p4x`
builds the control board's firmware for the emulator's test pool (`POOL_HOST=10.0.2.2
POOL_PORT=3333`, into its `target/emu`) and opens the window; extra arguments go to the emulator
(`just emu cb-p4x --headless --ms 5000`).

By hand, the firmware built for the test pool, which it takes at build time:

```sh
cd ../nebula-cb-p4x
POOL_HOST=10.0.2.2 POOL_PORT=3333 cargo build --release --target-dir target/emu
cd ../nebula-cb-p4x-emu
cargo run --release -- ../nebula-cb-p4x/target/emu/riscv32imafc-unknown-none-elf/release/nebula-cb-p4x
```

Built without them, the firmware goes to its default pool (`public-pool.io`) through the router's
DNS and NAT, and the test pool waits for a client.

The window shows:

- the CoreP4X, its screen in the middle at 1:1, showing what the firmware streams to the panel;
- the control board's state: the ESP32-P4's clock, the rails the M5IOE1 switches (the 3.3 V of
  the Ethernet PHY and others, the USB-C host port's 5 V), the Ethernet (the PHY's link, the
  address leased, the frames the MAC sent, received and dropped), the display (its supply, its
  reset, the panel asleep or its display off, the video stream's rate, the backlight), what is
  not emulated yet; the emulation's pace, RESET, PAUSE and REAL TIME (on by default: the pool is
  real);
- the test pool's panel: its client and the worker authorized, the shares accepted and rejected,
  the best one and the difficulty set, the jobs sent;
- the hashboards on the USB-C host port, none until the USB host is emulated;
- the logs, all or by source (the control board, the hashboards, the pool).

`--headless` prints the logs and a summary instead, for `--ms` of virtual time (60 s by default),
as fast as the host goes or, with `--realtime`, paced to the wall clock:

```text
$ just emu cb-p4x --headless --ms 8000 --screen-png screen.png
pool on 127.0.0.1:3333 (10.0.2.2:3333 from the board), difficulty 0.00001
     3.400 ms  [cb] INFO  nebula-cb-p4x 0.1.0
     5.800 ms  [cb] emu: M5IOE1 G12: the 3.3 V rail on
     8.500 ms  [cb] emu: M5IOE1 G4: the USB-C host port's 5 V on
     9.000 ms  [cb] INFO  PSRAM size: 32 MB
     9.000 ms  [cb] INFO  display: PSRAM 32 MB
    12.700 ms  [cb] emu: M5IOE1 G10: the LCD's supply on
    15.500 ms  [cb] emu: M5IOE1 G11: the LCD held in reset
    19.000 ms  [cb] emu: IP101GRI powered and out of reset, its link up
    29.300 ms  [cb] INFO  IPv4: DOWN
    29.300 ms  [cb] INFO  link_up = true
    29.300 ms  [cb] INFO  IPv4: DOWN
    29.400 ms  [cb] net: DHCP: 10.0.2.15 for 60:55:f9:00:00:07
    29.500 ms  [cb] INFO  network up
    29.500 ms  [cb] INFO  pool: 10.0.2.2:3333 (10.0.2.2)
    29.700 ms  pool: client 127.0.0.1:41564 connected
    69.800 ms  [cb] INFO  Stratum v1 Client Configured
   109.800 ms  [cb] INFO  Stratum v1 Client Connected
   109.900 ms  pool: nebula authorized
   109.900 ms  pool: job 0
   117.400 ms  [cb] emu: M5IOE1 G11: the LCD out of reset
   149.900 ms  [cb] INFO  Stratum v1 Client Authorized
   149.900 ms  [cb] INFO  pool: authorized as nebula
   359.400 ms  [cb] emu: ST7102: sleep out
   370.800 ms  [cb] emu: ST7102: first frame, 480 x 480 RGB565 at 61.7 frames a second
   390.000 ms  [cb] INFO  Set Difficulty: 0.00001
   390.000 ms  [cb] INFO  pool: difficulty 0.00001
   390.200 ms  [cb] INFO  New Work: Work { job_id: "0", prev_hash: [185, 12, 165, 181, …
   479.400 ms  [cb] emu: ST7102: display on
   519.400 ms  [cb] INFO  display: 480 x 480 on the DSI bus
   566.600 ms  [cb] emu: M5IOE1 G9: the backlight on, PWM channel 0 at 50000 Hz, 4095 of 4095
   567.900 ms  [cb] INFO  display: first frame in 25935 us, shown in 19804 us
8.0 s virtual in 1.59 s (5.0x real time): control board 31.9 MIPS, asleep 98 %, PC 0x4009437e
26809 interrupts, 0 exceptions, 242 registers outside the SoC's models accessed (--unmodelled lists them)
Display: ST7102 480 x 480, 61.7 fps, backlight on, showing the last frame; DSI 471 frames, 0 underruns, 2 lanes at 700 Mb/s
Ethernet: link up, 10.0.2.15 leased, 12 frames sent, 11 received, 0 dropped
pool: nebula authorized, 1 jobs sent, 0 shares accepted, 0 rejected, best difficulty 0.000e0
the screen written to screen.png
```

The times on the left are virtual, those of the end of the 100 µs slice that printed the line;
the pool's lines come from the host, at the slice that read them. The firmware draws its first
frame into the frame buffers before it lights the backlight, so the screen shows the dashboard
from 567 ms on; `screen.png` is the screen at the end, as the window shows it.

## What it does

The firmware runs on the emulated ESP32-P4 at 400 MHz, its board around it:

- the internal I2C bus (I2C1): the M5IOE1 I/O expander at 0x4F, its registers pairs in little
  endian, a bit for each of its pins G1 to G14 (0x03 the mode, 1 an output; 0x05 the output
  levels; 0x07 the input levels, an output reading its own; 0x13 open drain; the others keep what
  is written), its G12 high switching the shared 3.3 V rail on, its G4 the USB-C host port's 5 V;
  the PM1 power manager at 0x6E, registers that keep what is written;
- the IP101GRI Ethernet PHY at MDIO address 1, answering (its link up, 100 Mbit/s full duplex)
  only while the 3.3 V rail is on and GPIO52, its reset, is high; otherwise its MDIO reads all
  ones and its frames go nowhere;
- behind it a router on the host: DHCP (10.0.2.15), DNS to the host's resolver, NAT of UDP and
  TCP through host sockets; the host is 10.0.2.2. `--trace-net` logs the TCP segments;
- a test Stratum V1 pool on 127.0.0.1:3333 (`--pool-port`, `--no-pool`), `nebula-test-pool`, which
  `nebula-cb-emu` runs too: BIP 310 version rolling, a difficulty of 1e-5 (`--pool-diff`), a new
  block every 60 s (`--job-s`), each share checked against the header it rebuilds;
- 32 MB of PSRAM in the chip's package, where the firmware keeps its canvas and its two frame
  buffers;
- the screen, a 480 × 480 panel on a Sitronix ST7102, on the MIPI DSI link (two lanes; the SoC
  models the host, its D-PHY, the bridge and the DMA that streams a frame buffer to it). The
  M5IOE1 drives it: G10 high switches its supply on, G11 low holds it in reset (pulled up on the
  board: an input or a released open drain lets it run), G9 drives the backlight at the duty of
  the expander's PWM channel 0 (registers 0x1B, its duty of 4095 with its enable and invert bits,
  and 0x25, the frequency), or at its level when that is off. The controller takes the DCS
  commands (sleep out, display on and off, pixel format) and keeps the maker's own without acting
  on them; its ID bytes read zero. Unpowered or in reset it takes nothing and comes back asleep,
  its display off; a read sent then is answered with a zero, since the host waits for an answer
  for ever. The panel is mounted upside down, so the screen shows each frame turned half a turn,
  as the device does; it shows the last frame while the panel is powered, out of reset, awake
  with its display on, the video stream running and the backlight lit, its colours scaled by the
  backlight's duty, and is black otherwise. The screen is made again from a frame only when the
  frame or the backlight changed, and at most once a window refresh. The supply, reset and
  backlight changes, the panel's sleep and display changes and its first frame are logged as
  `emu:` lines.

RESET starts the chip again (the flash keeps the firmware, the M5IOE1 its outputs): GPIO52 back
to an input holds the PHY in reset, the firmware takes its lease again and opens a new pool
session; the router forgets the board's connections, the pool sees its client go. The DSI stream
stops, so the screen goes dark; the firmware resets the panel, streams again and the dashboard
comes back.

Not emulated yet: the USB-C host port (the full-speed OTG, a hub and the emberOne/00 hashboards
of `nebula-hb-emberone-emu`); its places are marked in `src/corep4x.rs`, `src/miner.rs` and
`src/window.rs`. Neither are the panel's own commands (its orientation among them: MADCTL is
taken and not acted on) nor the link's timing.

## Options

- `--rom FILE`: the ESP32-P4's ROM (`esp32p4-rom.bin` of Espressif's QEMU, its `pc-bios/`; by
  default `../../upstream/qemu-espressif/pc-bios/esp32p4-rom.bin` from this crate);
- `--ms N`, `--headless`, `--realtime`, `--quiet` (no hashboard logs in the headless output);
- `--screen-png FILE` (with `--headless`): the screen as the device shows it at the end of the
  run, a 480 × 480 RGBA PNG;
- `--unmodelled`: logs the first access to each register the SoC does not model, with its PC;
- the test pool's `--pool-port P` (3333), `--no-pool`, `--pool-diff D`, `--job-s S`;
  `--trace-net`;
- taken and kept for the USB host, which the log says at its start: the hashboards' firmware
  (`HB_ELF`, after the control board's ELF), `--boards N`, `--direct`, `--easy-bits N`,
  `--budget N`, as `nebula-cb-emu` takes them.

## License

GPL-3.0-or-later, as the repository.
