{
  description = "Zeronium development shell (engine, CLI, and the ZGX desktop app)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { nixpkgs, rust-overlay, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );
    in
    {
      devShells = forAllSystems (
        pkgs:
        let
          # Honour rust-toolchain.toml (stable + rustfmt + clippy), plus
          # rust-src so rust-analyzer can resolve std.
          rust = (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml).override {
            extensions = [
              "rust-src"
              "rust-analyzer"
            ];
          };

          # Libraries the binaries link against or dlopen at runtime
          # (winit/xkbcommon/x11/wayland, wgpu's Vulkan loader, cpal's ALSA,
          # the Linux webview). Mirrors the apt list in CONTRIBUTORS.md and
          # .github/workflows/zgx-build.yml.
          runtimeLibs = with pkgs; [
            wayland
            libxkbcommon
            libx11
            libxcursor
            libxi
            libxrandr
            libxcb
            vulkan-loader
            libGL
            fontconfig
            freetype
            alsa-lib
            webkitgtk_4_1
            json-glib
            libsoup_3
            gtk3
            glib
            openssl
            zlib
          ];
        in
        {
          default = pkgs.mkShell {
            packages =
              [ rust ]
              ++ (with pkgs; [
                pkg-config
                cmake
                clang
                mold
                git
              ]);

            buildInputs = runtimeLibs;

            # bindgen (used by some -sys crates) needs libclang.
            LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";

            # Many of these are dlopen'd rather than linked, so make them findable.
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;

            # Link with mold, as CI does.
            CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
            CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";

            # Dev commands (zrun, zbuild, ...) live in scripts/dev so they can be
            # edited without re-entering the shell; `zhelp` lists them.
            shellHook = ''
              export ZERONIUM_ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
              export PATH="$ZERONIUM_ROOT/scripts/dev:$PATH"
              echo "zeronium dev shell: run 'zhelp' for dev commands (zrun, zbuild, ztest, ...)" >&2
            '';
          };
        }
      );
    };
}
