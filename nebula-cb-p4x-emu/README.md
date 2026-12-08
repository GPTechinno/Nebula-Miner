# nebula-cb-p4x-emu

The Nebula control board on an M5Stack CoreP4X emulated: its ESP32-P4 on
[esp32p4-rax](https://github.com/GPTechinno/esp32p4-rax) running `nebula-cb-p4x` unmodified, its
log out of UART0, in a window.

![The CoreP4X emulated: its screen, the control board's state, the logs](docs/window.png)

The CoreP4X drawn from the front (its aluminium frame, the black bezel, the 480 × 480 screen at
its size, dark until the display is emulated), the control board's state and the emulation's
pace, the test pool, the hashboards on its USB-C host port, the logs.

This is its first stage: the firmware boots, logs `nebula-cb-p4x 0.1.0` and waits on its first
I2C transaction, the SoC having no I2C master yet. The board's I2C devices (the M5IOE1 I/O
expander at 0x4F, which switches the Ethernet PHY's 3.3 V rail and the USB-C host port's 5 V,
and the PM1 at 0x6E), its Ethernet (the IP101GRI at MDIO address 1, a router behind it, the test
pool), its USB-C host port (a hub, the emberOne/00 hashboards of `nebula-hb-emberone-emu`) and
its MIPI DSI display come next; their places are marked in `src/corep4x.rs`, `src/miner.rs` and
`src/window.rs`.

## Running

From the repository's root, in its flake's shell (`nix develop`, or direnv), `just emu cb-p4x`
builds the control board's firmware for the emulator's test pool (into its `target/emu`) and
opens the window; extra arguments go to the emulator (`just emu cb-p4x --headless --ms 5000`).

By hand, with the control board's firmware built:

```sh
cd ../nebula-cb-p4x
cargo build --release
cd ../nebula-cb-p4x-emu
cargo run --release -- ../nebula-cb-p4x/target/riscv32imafc-unknown-none-elf/release/nebula-cb-p4x
```

The window shows:

- the CoreP4X, its screen in the middle;
- the control board's state (the ESP32-P4's clock, what is emulated), the emulation's pace,
  RESET (the chip starts again, the flash keeps the firmware), PAUSE and REAL TIME (on by
  default);
- the test pool's panel, and the hashboards on the USB-C host port, both waiting for the
  Ethernet and the USB host;
- the logs, all or by source.

`--headless` prints the logs and a summary instead, for `--ms` of virtual time (60 s by
default), as fast as the host goes or, with `--realtime`, paced to the wall clock:

```text
$ cargo run --release -- --headless --ms 2000 ../nebula-cb-p4x/target/riscv32imafc-unknown-none-elf/release/nebula-cb-p4x
     0.000 ms  [cb] emu: not emulated yet: the test pool (port 3333, difficulty 0.00001, a block every 60 s) waits for the Ethernet
     1.700 ms  [cb] INFO  nebula-cb-p4x 0.1.0
2.0 s virtual in 0.01 s (187.3x real time): control board 15.0 MIPS, asleep 100 %, PC 0x40040638
2 interrupts, 0 exceptions, 219 registers outside the SoC's models accessed (--unmodelled lists them)
```

The times on the left are virtual, those of the end of the 100 µs slice that printed the line.

## Options

- `--rom FILE`: the ESP32-P4's ROM (`esp32p4-rom.bin` of Espressif's QEMU, its `pc-bios/`; by
  default `../../upstream/qemu-espressif/pc-bios/esp32p4-rom.bin` from this crate);
- `--ms N`, `--headless`, `--realtime`, `--quiet` (no hashboard logs in the headless output);
- `--unmodelled`: logs the first access to each register the SoC does not model, with its PC;
- taken and kept for the stages to come, which the log says at its start: the hashboards'
  firmware (`HB_ELF`, after the control board's ELF), `--boards N`, `--direct`, `--easy-bits N`,
  `--budget N`, and the test pool's `--pool-port P` (3333), `--no-pool`, `--pool-diff D`,
  `--job-s S`, `--trace-net`, as `nebula-cb-emu` takes them.

## License

GPL-3.0-or-later, as the repository.
