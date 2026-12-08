# nebula-cb-p4x-emu

The Nebula control board on an M5Stack CoreP4X emulated: its ESP32-P4 on
[esp32p4-rax](https://github.com/GPTechinno/esp32p4-rax) running `nebula-cb-p4x` unmodified, its
log out of UART0, the devices on its internal I2C bus, its Ethernet through a router to the host,
and a test Stratum V1 pool on the host, in a window.

![The CoreP4X emulated: its screen, the control board's state, the test pool, the logs](docs/window.png)

The CoreP4X drawn from the front (its aluminium frame, the black bezel, the 480 × 480 screen at
its size, dark until the display is emulated); the control board with its rails on, its Ethernet
link up and its DHCP lease; the test pool with the firmware authorized and a job sent; the logs.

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

- the CoreP4X, its screen in the middle;
- the control board's state: the ESP32-P4's clock, the rails the M5IOE1 switches (the 3.3 V of
  the Ethernet PHY and others, the USB-C host port's 5 V), the Ethernet (the PHY's link, the
  address leased, the frames the MAC sent, received and dropped), what is not emulated yet; the
  emulation's pace, RESET, PAUSE and REAL TIME (on by default: the pool is real);
- the test pool's panel: its client and the worker authorized, the shares accepted and rejected,
  the best one and the difficulty set, the jobs sent;
- the hashboards on the USB-C host port, none until the USB host is emulated;
- the logs, all or by source (the control board, the hashboards, the pool).

`--headless` prints the logs and a summary instead, for `--ms` of virtual time (60 s by default),
as fast as the host goes or, with `--realtime`, paced to the wall clock:

```text
$ just emu cb-p4x --headless --ms 10000
pool on 127.0.0.1:3333 (10.0.2.2:3333 from the board), difficulty 0.00001
     1.700 ms  [cb] INFO  nebula-cb-p4x 0.1.0
     4.100 ms  [cb] emu: M5IOE1 G12: the 3.3 V rail on
     6.900 ms  [cb] emu: M5IOE1 G4: the USB-C host port's 5 V on
    17.300 ms  [cb] emu: IP101GRI powered and out of reset, its link up
    27.600 ms  [cb] INFO  IPv4: DOWN
    27.700 ms  [cb] INFO  link_up = true
    27.700 ms  [cb] INFO  IPv4: DOWN
    27.800 ms  [cb] net: DHCP: 10.0.2.15 for 60:55:f9:00:00:07
    27.900 ms  [cb] INFO  network up
    27.900 ms  [cb] INFO  pool: 10.0.2.2:3333 (10.0.2.2)
    28.100 ms  pool: client 127.0.0.1:56890 connected
    68.200 ms  [cb] INFO  Stratum v1 Client Configured
   108.200 ms  [cb] INFO  Stratum v1 Client Connected
   108.300 ms  pool: nebula authorized
   108.300 ms  pool: job 0
   148.300 ms  [cb] INFO  Stratum v1 Client Authorized
   148.300 ms  [cb] INFO  pool: authorized as nebula
   448.400 ms  [cb] INFO  Set Difficulty: 0.00001
   448.400 ms  [cb] INFO  pool: difficulty 0.00001
   448.700 ms  [cb] INFO  New Work: Work { job_id: "0", prev_hash: [185, 12, 165, 181, …
10.0 s virtual in 1.30 s (7.7x real time): control board 25.9 MIPS, asleep 99 %, PC 0x400406bc
31460 interrupts, 0 exceptions, 208 registers outside the SoC's models accessed (--unmodelled lists them)
Ethernet: link up, 10.0.2.15 leased, 13 frames sent, 12 received, 0 dropped
pool: nebula authorized, 1 jobs sent, 0 shares accepted, 0 rejected, best difficulty 0.000e0
```

The times on the left are virtual, those of the end of the 100 µs slice that printed the line;
the pool's lines come from the host, at the slice that read them.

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
  block every 60 s (`--job-s`), each share checked against the header it rebuilds.

RESET starts the chip again (the flash keeps the firmware, the M5IOE1 its outputs): GPIO52 back
to an input holds the PHY in reset, the firmware takes its lease again and opens a new pool
session; the router forgets the board's connections, the pool sees its client go.

Not emulated yet: the USB-C host port (the full-speed OTG, a hub and the emberOne/00 hashboards
of `nebula-hb-emberone-emu`) and the MIPI DSI display; their places are marked in
`src/corep4x.rs`, `src/miner.rs` and `src/window.rs`.

## Options

- `--rom FILE`: the ESP32-P4's ROM (`esp32p4-rom.bin` of Espressif's QEMU, its `pc-bios/`; by
  default `../../upstream/qemu-espressif/pc-bios/esp32p4-rom.bin` from this crate);
- `--ms N`, `--headless`, `--realtime`, `--quiet` (no hashboard logs in the headless output);
- `--unmodelled`: logs the first access to each register the SoC does not model, with its PC;
- the test pool's `--pool-port P` (3333), `--no-pool`, `--pool-diff D`, `--job-s S`;
  `--trace-net`;
- taken and kept for the USB host, which the log says at its start: the hashboards' firmware
  (`HB_ELF`, after the control board's ELF), `--boards N`, `--direct`, `--easy-bits N`,
  `--budget N`, as `nebula-cb-emu` takes them.

## License

GPL-3.0-or-later, as the repository.
