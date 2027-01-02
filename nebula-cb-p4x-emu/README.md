# nebula-cb-p4x-emu

The Nebula miner on an M5Stack CoreP4X emulated: the control board's ESP32-P4 on
[esp32p4-rax](https://github.com/GPTechinno/esp32p4-rax) running `nebula-cb-p4x` unmodified, its
log out of UART0, the devices on its internal I2C bus, its Ethernet through a router to the host,
its screen on the MIPI DSI link, up to three emberOne/00 hashboards (`nebula-hb-emberone-emu`'s,
running `nebula-hb-emberone`) on a full-speed USB hub on its USB-C host port, and a test Stratum
V1 pool on the host, in a window.

![The CoreP4X emulated: its screen showing the dashboard with three hashboards hashing, the control board's state, the test pool, two emberOne/00 and a Forge Axe on the hub, the logs](docs/window.png)

The CoreP4X drawn from the front (its aluminium frame, the black bezel, the 480 × 480 screen at
its size) showing the dashboard the firmware draws, three boards hashing, each named as it names
itself; the control board with its rails on, its Ethernet link up and its DHCP lease, a hub on
its USB-C port, its display streaming; the test pool with its shares accepted; the hashboards on
the hub (two emberOne/00 and a Forge Axe, `--boards 2 --forgeaxe ELF`), each drawn as its own
emulator draws it, with its UNPLUG button; the logs.

## Running

From the repository's root, in its flake's shell (`nix develop`, or direnv), `just emu cb-p4x`
builds the hashboard's firmware, the control board's for the emulator's test pool
(`POOL_HOST=10.0.2.2 POOL_PORT=3333`, into its `target/emu`) and opens the window with one
hashboard on the hub; extra arguments go to the emulator (`just emu cb-p4x --boards 3 --fast
--easy-bits 16`, `just emu cb-p4x --headless --ms 5000`).

By hand, the firmware built for the test pool, which it takes at build time:

```sh
cd ../nebula-hb-emberone
cargo build --release
cd ../nebula-cb-p4x
POOL_HOST=10.0.2.2 POOL_PORT=3333 cargo build --release --target-dir target/emu
cd ../nebula-cb-p4x-emu
cargo run --release -- --boards 3 --fast --easy-bits 16 \
    ../nebula-cb-p4x/target/emu/riscv32imafc-unknown-none-elf/release/nebula-cb-p4x \
    ../nebula-hb-emberone/target/thumbv6m-none-eabi/release/nebula-hb-emberone
```

Built without them, the firmware goes to its default pool (`public-pool.io`) through the router's
DNS and NAT, and the test pool waits for a client. Without the hashboard's ELF, nothing is plugged
into the USB-C port.

The window shows:

- the CoreP4X, its screen in the middle at 1:1, showing what the firmware streams to the panel;
- the control board's state: the ESP32-P4's clock, the rails the M5IOE1 switches (the 3.3 V of
  the Ethernet PHY and others, the USB-C host port's 5 V), the Ethernet (the PHY's link, the
  address leased, the frames the MAC sent, received and dropped), the USB-C host port (its 5 V,
  the OTG on its PHY, a hub or a board on it, the transactions and the NAKed ones), the display
  (its supply, its reset, the panel asleep or its display off, the video stream's rate, the
  backlight); the emulation's pace, RESET, PAUSE and REAL TIME (on by default: the pool is real);
- the test pool's panel: its client and the worker authorized, the shares accepted and rejected,
  the best one and the difficulty set, the jobs sent;
- each hashboard's card as in `nebula-hb-emberone-emu` (the board rendered with its LED lit, what
  it measures and does), with its hub port and USB address and an UNPLUG (PLUG IN) button that
  takes its cable out of the hub (and in again): the firmware drops the board and enumerates it
  again;
- the logs, all or by source (the control board, the hashboards, the pool).

`--headless` prints the logs and a summary instead, for `--ms` of virtual time (60 s by default),
as fast as the host goes or, with `--realtime`, paced to the wall clock; `--quiet` leaves the
hashboards' own logs out:

```text
$ just emu cb-p4x --headless --ms 40000 --fast --easy-bits 16 --quiet
pool on 127.0.0.1:3333 (10.0.2.2:3333 from the board), difficulty 0.00001
     0.000 ms  [cb] emu: on the USB-C host port: 1 emberOne/00 of ../nebula-hb-emberone/target/thumbv6m-none-eabi/release/nebula-hb-emberone on a hub, 16 easy bits, 200 hashes a slice
     3.400 ms  [cb] INFO  nebula-cb-p4x 0.1.0
     5.800 ms  [cb] emu: M5IOE1 G12: the 3.3 V rail on
     8.500 ms  [cb] emu: M5IOE1 G4: the USB-C host port's 5 V on
     9.000 ms  [cb] INFO  PSRAM size: 32 MB
     9.000 ms  [cb] INFO  display: PSRAM 32 MB
     9.000 ms  [cb] emu: the full-speed OTG on the USB-C port's PHY (GPIO24, GPIO25)
    10.000 ms  [cb] emu: USB host: a device on the port
  ...
    29.600 ms  [cb] INFO  network up
    29.600 ms  [cb] INFO  pool: 10.0.2.2:3333 (10.0.2.2)
    29.800 ms  pool: client 127.0.0.1:50194 connected
  ...
   150.000 ms  [cb] INFO  pool: authorized as nebula
   162.000 ms  [cb] emu: USB host: port enabled, full speed
   182.000 ms  [cb] INFO  USB device connected, speed: Full
   182.000 ms  [cb] INFO  USB: a device on the root port, Full
   184.100 ms  [cb] INFO  Device: VID=1209 PID=0001 class=09
   184.200 ms  [cb] INFO  Device configured (config=1)
   194.400 ms  [cb] INFO  USB: hub at 1
   230.000 ms  [cb] INFO  pool: difficulty 0.00001
   295.100 ms  [cb] INFO  USB: a device on hub port 0, Full
   352.000 ms  [cb] INFO  Device: VID=0000 PID=1337 class=ef
   357.000 ms  [cb] INFO  Device configured (config=1)
   357.000 ms  [cb] INFO  USB: hashboard 0000:1337 at 2: board 0
   408.000 ms  [cb] INFO  board 0: EmberOne00 12 x Bm1362, firmware 0.2.0
  ...
   567.900 ms  [cb] INFO  display: first frame in 26951 us, shown in 18814 us
--- 10 s virtual in 3.4 s
--- 20 s virtual in 6.1 s
 25134.000 ms  [cb] INFO  board 0: chain started, 12 chips
 25164.100 ms  [cb] INFO  Share #4 Accepted, count: 1/0
  ...
40.0 s virtual in 17.57 s (2.28x real time): control board 25.6 MIPS, asleep 97 %, PC 0x4009437e
256825 interrupts, 0 exceptions, 238 registers outside the SoC's models accessed (--unmodelled lists them)
Display: ST7102 480 x 480, 61.7 fps, backlight on, showing the last frame; DSI 2446 frames, 0 underruns, 2 lanes at 700 Mb/s
Ethernet: link up, 10.0.2.15 leased, 723 frames sent, 843 received, 0 dropped
USB-C host port: 5 V on, the OTG on it in host mode, port enabled, 39838 frames, 79793 transactions (79299 NAKed)
hashboard 0: 1 jobs taken by the chips, 28526016 hashes, 415 nonces found
pool: nebula authorized, 1 jobs sent, 415 shares accepted, 0 rejected, best difficulty 1.043e-2
```

The times on the left are virtual, those of the end of the 100 µs slice that printed the line;
the pool's lines come from the host, at the slice that read them. The board's chain takes 25 s to
start (its supply ramped up, its chips set up), then each nonce the chips find (16 easy bits make
them find many) is a share the pool takes. Three boards (`--boards 3`): 40 s of virtual time in
37 s, 1,261 shares accepted, none rejected; while the chips hash, the host computing their hashes
sets the pace (`--budget` lowers it). `--screen-png FILE` writes the screen at the end: the
dashboard with the boards hashing.

`--unplug B@MS` and `--plug B@MS` take hashboard `B`'s cable out of the hub, and in again, at
`MS` of virtual time:

```text
$ just emu cb-p4x --headless --ms 70000 --fast --easy-bits 16 --quiet --unplug 0@30000 --plug 0@33000
  ...
 30000.000 ms  [hb0] emu: hashboard 0 unplugged
 30001.100 ms  [cb] WARN  board 0: IN BadResponse
 30001.100 ms  [cb] INFO  USB: hub port 0 emptied
 30001.100 ms  [cb] INFO  board 0: gone
 33000.000 ms  [hb0] emu: hashboard 0 plugged in
 33101.100 ms  [cb] INFO  USB: a device on hub port 0, Full
 33163.000 ms  [cb] INFO  USB: hashboard 0000:1337 at 2: board 0
 33184.000 ms  [cb] INFO  board 0: EmberOne00 12 x Bm1362, firmware 0.2.0
 57910.000 ms  [cb] INFO  board 0: chain started, 12 chips
  ...
pool: nebula authorized, 1 jobs sent, 472 shares accepted, 0 rejected, best difficulty 1.043e-2
```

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
- the USB-C host port: the chip's full-speed USB OTG in host mode (esp32p4-rax's model, which
  the firmware drives with esp-hal's `usb::otg` and embassy's host stack), reaching the port
  while the firmware puts the OTG on the first full-speed PHY (GPIO24 and GPIO25, LP_SYS's
  USB_CTRL), the port powered by the M5IOE1's G4. On it, `nebula-usb-hub`'s full-speed hub
  (the one `nebula-cb-emu` puts on the NUCLEO's port) with the hashboards on its ports, or
  (`--direct`) one hashboard alone. Each hashboard is `nebula-hb-emberone-emu`'s emberOne/00:
  its RP2040 on rp2040-rax (booted by Raspberry Pi's B2 boot ROM, `--hb-rom`), running
  `nebula-hb-emberone`, its USB device reached by the hub, its chain of twelve BM1362, its
  regulator and sensors. The firmware drives three at most (`MAX_BOARDS`: the OTG's 8 host
  channels, two for the hub and two for each board), so `--boards` goes up to 3. The boards run
  in turn with the control board by slices of 100 µs; `--fast` runs rax's fast loop on their
  RP2040s, `--easy-bits` and `--budget` (hashes per slice, 200 by default) go to their chips as
  in `nebula-hb-emberone-emu`;
  with `--forgeaxe ELF`, Forge Axes too (`--forgeaxes N`, 1 by default), after the emberOne/00s:
  `nebula-hb-forgeaxe-emu`'s, their RP2350 on rp2350-rax running `nebula-hb-forgeaxe`, their
  four BM1370 starting at their own 1.15 V and 600 MHz (the control board gives no supply nor
  frequency, and knows no board: a board names itself), a minute later for their frequency ramp;
  with `--hashhammer ELF`, HashHammers too (`--hashhammers N`, 1 by default; `--hashhammer-board`
  `4x70-v2`, the default, `4x70-v3` or `8x70-v3`), after the Forge Axes: `nebula-hb-hashhammer-emu`'s, an RP2040 in their module's place on rp2040-rax,
  booted by the same boot ROM (`--hb-rom`), running `nebula-hb-hashhammer`, their 12 V on, their
  BM1370s starting at their own supply and frequency after a ramp of about 56 s;
  with `--nerdqaxe ELF`, NerdQAxe++ too (`--nerdqaxes N`, 1 by default), after the HashHammers:
  `nebula-hb-nerdqaxe-emu`'s, a Pico in their display module's place on rp2040-rax, booted by
  the same boot ROM, running `nebula-hb-nerdqaxe`, their 12 V on, their four BM1370 starting at
  their own supply and frequency after a ramp of about 56 s;
  the window draws each board as its own emulator does;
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

RESET starts the chip again (the flash keeps the firmware, the M5IOE1 its outputs, the hub and
the hashboards their state): GPIO52 back to an input holds the PHY in reset, the firmware takes its
lease again and opens a new pool session; the router forgets the board's connections, the pool
sees its client go. The DSI stream stops, so the screen goes dark; the firmware resets the panel,
streams again and the dashboard comes back. The OTG starts again in device mode and the firmware
enumerates the hub and its boards again.

Not emulated: the panel's own commands (its orientation among them: MADCTL is taken and not acted
on) nor the link's timing; low-speed devices on the USB-C port; the USB-C port's second role (the
USB Serial/JTAG's log, which the firmware moves to UART0).

## Options

- `--rom FILE`: the ESP32-P4's ROM (`esp32p4-rom.bin` of Espressif's QEMU, its `pc-bios/`; by
  default `../../upstream/qemu-espressif/pc-bios/esp32p4-rom.bin` from this crate);
- `--ms N`, `--headless`, `--realtime`, `--quiet` (no hashboard logs in the headless output);
- `--screen-png FILE` (with `--headless`): the screen as the device shows it at the end of the
  run, a 480 × 480 RGBA PNG;
- `--unmodelled`: logs the first access to each register the SoC does not model, with its PC;
- the test pool's `--pool-port P` (3333), `--no-pool`, `--pool-diff D`, `--job-s S`;
  `--trace-net`;
- the hashboards: their firmware (`HB_ELF`, after the control board's ELF), `--hb-rom FILE` (the
  RP2040's boot ROM, `b2.elf`; by default `../../upstream/pico-bootrom-rp2040/release/b2.elf` from
  this crate), `--boards N` (1 by default, 3 at most), `--direct`, `--fast`, `--easy-bits N`,
  `--budget N`, as `nebula-cb-emu` takes them; `--forgeaxe ELF` and `--forgeaxes N`,
  `--hashhammer ELF`, `--hashhammers N` and `--hashhammer-board BOARD`, `--nerdqaxe ELF` and `--nerdqaxes N` (the boards
  together 3 at most; without `HB_ELF`, Forge Axes, HashHammers or NerdQAxes alone); `--unplug B@MS` and `--plug B@MS` (with `--headless`,
  repeatable).

## Building

esp32p4-rax comes by path from `../../emulator/esp32p4-rax` while its USB OTG host exists only in
that checkout, by git from its `main` once pushed. The emulator builds in the repository's flake
shell.

## License

GPL-3.0-or-later, as the repository.
