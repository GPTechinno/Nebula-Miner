{
  description = "nebula-miner: a miner of a control board and USB hashboards, their firmware and emulators";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # The Rust toolchain of rust-toolchain.toml (stable, with the firmware's targets).
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # The Xtensa Rust toolchain and GCC, for the ESP32-S3's firmware (`nix develop .#esp`).
    esp-rs-nix = {
      url = "github:leighleighleigh/esp-rs-nix";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      esp-rs-nix,
    }:
    let
      # The emulators' windows need Wayland.
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      devShells = forAllSystems (
        pkgs:
        let
          rust = (rust-overlay.lib.mkRustBin { } pkgs).fromRustupToolchainFile ./rust-toolchain.toml;
          # Libraries the emulators' window (BLIT's desktop backend) opens at run time.
          runtimeLibs = with pkgs; [
            wayland
            libxkbcommon
            fontconfig
            vulkan-loader
          ];
          fonts = "${pkgs.dejavu_fonts}/share/fonts/truetype";
          # the ESP32-S3's Rust toolchain, its `cargo` straight on the PATH
          esp-rs = pkgs.callPackage "${esp-rs-nix}/package.nix" { rustc-version = "1.100.0.0"; };
        in
        {
          default = pkgs.mkShell {
            packages = [
              rust
              # every firmware and its RTT log (`cargo run`): the NUCLEO on its ST-LINK, the CoreP4X on
              # its ESP32-P4's USB JTAG, the hashboards' RP2040 and RP2350 on an SWD probe
              pkgs.probe-rs-tools
              pkgs.just
              pkgs.pkg-config
            ]
            ++ runtimeLibs;

            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
            # The emulators' window fonts, embedded at build time.
            NEBULA_EMU_FONT = "${fonts}/DejaVuSans.ttf";
            NEBULA_EMU_FONT_MONO = "${fonts}/DejaVuSansMono.ttf";

            # On Hyprland the emulators' windows float, centred: rules on their titles (BLIT sets
            # no app id), added at each shell's start, kept until Hyprland reloads its config.
            shellHook = ''
              if [ -n "''${HYPRLAND_INSTANCE_SIGNATURE:-}" ] && command -v hyprctl >/dev/null; then
                rule='match:title ^(Nebula miner emulator|emberOne/00 emulator|Forge Axe emulator|HashHammer emulator|NerdQAxe emulator)$'
                for effect in "float on" "center on"; do
                  hyprctl keyword windowrule "$effect, $rule" >/dev/null || true
                done
              fi
            '';
          };

          # the ESP32-S3's firmware: `nix develop .#esp`, then `cargo run` in its crate
          esp = pkgs.mkShell {
            packages = [
              esp-rs
              # through the ESP32-S3's own USB JTAG
              pkgs.probe-rs-tools
              pkgs.just
            ];
            PROBE_RS_CHIP = "esp32s3";
            PROBE_RS_PROTOCOL = "jtag";
            # The app descriptor's build date and time come from SOURCE_DATE_EPOCH, which Nix sets
            # to 1980-01-01: the time of the checked-out commit instead, still reproducible.
            shellHook = ''
              if epoch=$(git log -1 --format=%ct 2>/dev/null); then
                export SOURCE_DATE_EPOCH="$epoch"
              fi
            '';
          };
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
