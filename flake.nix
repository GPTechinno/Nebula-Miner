{
  description = "nebula-miner: a miner of a control board and USB hashboards, their firmware and emulators";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # The Rust toolchain of rust-toolchain.toml (stable, with the firmware's targets).
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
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
        in
        {
          default = pkgs.mkShell {
            packages = [
              rust
              # the control boards' firmware: the NUCLEO on its ST-LINK, the CoreP4X on its ESP32-P4's
              # USB JTAG (`cargo run` in nebula-cb and nebula-cb-p4x), their logs over RTT
              pkgs.probe-rs-tools
              # the hashboard's firmware through the RP2040's USB boot loader
              pkgs.picotool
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
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
