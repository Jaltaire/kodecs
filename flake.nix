{
  description = "kodecs - reusable media crates";

  # Opt into moq-dev/moq's binary cache with --accept-flake-config.
  # `fallback` allows local builds if a cached path expires.
  # nix.kixel.quest serves the toolchains the quest input pins, and quest.toml
  # requires it (`quest check`).
  nixConfig = {
    extra-substituters = [
      "https://nix.moq.dev"
      "https://nix.kixel.quest"
    ];
    extra-trusted-public-keys = [
      "nix.moq.dev-1:BZ0DtCypDFv1ESX3hxuB42yc0vitSA1YHojSmVwB5bk="
      "nix.kixel.quest-2:VxG5pPqlpBKsAoH+pudaBvTehL5DRBbkMtblKZnK8qY="
    ];
    fallback = true;
  };

  inputs = {
    # quest's nixpkgs, so every repository's dev shell gets the same C compiler and mbx
    # shares build scripts, proc-macros, and the crates built on them across repositories.
    nixpkgs.follows = "quest/nixpkgs";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # The quest CLI, which also serves the quest guide and skills the stubs in
    # .claude/skills call. Bump the rev to upgrade them.
    quest = {
      url = "github:kixel-ai/quest";
      inputs.flake-utils.follows = "flake-utils";
    };
    # Pin the CLI to the 0.2.0 release commit. Update it with the bench crates' exact swole
    # requirement, so they speak the same protocol; the exact requirement keeps release-plz's
    # lockfile update from moving the harness alone. Swole keeps its own nixpkgs for Valgrind.
    swole = {
      url = "github:kixel-ai/swole/59ad9a247c05bc5c10a766123898c0309d977a58";
      inputs.flake-utils.follows = "flake-utils";
    };
  };

  outputs =
    {
      nixpkgs,
      flake-utils,
      rust-overlay,
      quest,
      swole,
      ...
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };

        rust-toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
        quest-cli = quest.packages.${system}.default;

        # OpenH264, which kodecs-h264-reference loads as a reference decoder, built so the bench
        # holds kodecs-h264 to its SIMD kernels (NASM and AVX2 on x86, NEON on aarch64), at the
        # release openh264-sys2 0.9.10 vendors and binds. nixpkgs-unstable has 2.6.0, which
        # fails four more conformance streams (2.7.0 is in NixOS/nixpkgs#589315, in staging).
        openh264 = pkgs.openh264.overrideAttrs {
          version = "2.7.0";
          src = pkgs.fetchFromGitHub {
            owner = "cisco";
            repo = "openh264";
            tag = "v2.7.0";
            hash = "sha256-Elcd//UfC928mFXBwYN3L/+XegZ5aXoa/he/2Qw7YaQ=";
          };
          # 2.7.0 includes the one patch nixpkgs carries for 2.6.0.
          patches = [ ];
          # Upstream's meson build defines X86_ASM for C alone, so its C++, the whole decoder,
          # links the x86 kernels but never calls them (its Makefile defines it for both).
          postPatch = ''
            substituteInPlace meson.build \
              --replace-fail "'-DX86_ASM', language: 'c')" "'-DX86_ASM', language: ['c', 'cpp'])" \
              --replace-fail "'-DX86_32_ASM', language: 'c')" "'-DX86_32_ASM', language: ['c', 'cpp'])"
          '';
          # nixpkgs builds meson projects as `plain`, without upstream's optimization flags.
          mesonBuildType = "release";
        };

        # Tests load these absolute paths: the shell sets no LD_LIBRARY_PATH and
        # NixOS runners have no /usr/lib for a soname lookup.
        ffi-env = pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          KODECS_LIBASOUND = "${pkgs.lib.getLib pkgs.alsa-lib}/lib/libasound.so.2";
          KODECS_LIBPIPEWIRE = "${pkgs.lib.getLib pkgs.pipewire}/lib/libpipewire-0.3.so.0";
        };

        dev-shell =
          extraPackages:
          pkgs.mkShell {
            packages = [
              rust-toolchain
              quest-cli
              pkgs.just
              pkgs.cargo-shear
              pkgs.cargo-sort
              pkgs.cargo-semver-checks
              pkgs.curl
              # `just test` reads cargo's JSON messages to find the kodecs-h264 rlib it checks.
              pkgs.jq
              # `just test` runs the tests with `swole test`, and `just bench` times the benches.
              swole.packages.${system}.default
              pkgs.release-plz
            ]
            # kodecs-pipewire's tests start a private `pipewire` daemon.
            ++ pkgs.lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.pipewire
            ++ extraPackages;

            env = ffi-env;

            # The pinned toolchain goes on PATH ahead of the Cargo shim `mbx setup`
            # installs, so put the shim back in front: a bare `cargo` here then
            # reaches the shared mbx cache, as it does in moq-dev/moq's shell.
            shellHook = ''
              status=$(mbx setup --status 2>/dev/null || true)
              shim=$(printf '%s\n' "$status" | sed -n '1s/.*: //p')
              if [ -x "$shim" ]; then
                export PATH="$(dirname "$shim"):$PATH"
              fi

              # Skills invoke quest directly, so keep it ahead of host installs.
              export PATH="${quest-cli}/bin:$PATH"

              # Names the checkout this shell was entered for, so `quest test` runs quest.toml's
              # tasks here instead of entering the shell again; quest checks the shells match first.
              QUEST_DEV_SHELL=$PWD
              while [ ! -f "$QUEST_DEV_SHELL/flake.nix" ] && [ "$QUEST_DEV_SHELL" != / ]; do
                QUEST_DEV_SHELL=$(dirname "$QUEST_DEV_SHELL")
              done
              if [ -f "$QUEST_DEV_SHELL/flake.nix" ]; then
                export QUEST_DEV_SHELL
              else
                unset QUEST_DEV_SHELL
              fi
            '';
          };

        # The FFmpeg, x264, and libvmaf kodecs-h264-reference's build script binds, all from
        # cache.nixos.org, so `just check` can compile the crate without building OpenH264.
        reference-build-shell =
          extraPackages:
          dev-shell (
            [
              # libavcodec, x264, and libvmaf, bound with bindgen, which needs libclang.
              pkgs.ffmpeg-headless
              pkgs.x264
              pkgs.libvmaf
              pkgs.pkg-config
              pkgs.rustPlatform.bindgenHook
            ]
            ++ extraPackages
          );

        # The above plus the OpenH264 kodecs-h264-reference loads at runtime, kept out of every
        # other shell so only the jobs that run the crate build OpenH264, which no binary cache holds.
        reference-shell =
          extraPackages:
          (reference-build-shell extraPackages).overrideAttrs (old: {
            env = old.env // {
              # kodecs-h264-reference's tests, fuzz target, and benches load OpenH264 from here,
              # and fail without it.
              KODECS_OPENH264 = "${openh264}/lib/libopenh264${pkgs.stdenv.hostPlatform.extensions.sharedLibrary}";
            };
          });
      in
      {
        # The quest CLI alone, to validate the tree without the full shell.
        packages.quest = quest-cli;

        # Keep the toolchain cargo-fuzz needs for sanitizers out of the stable shell.
        devShells.fuzz = pkgs.mkShell {
          packages = [
            pkgs.rust-bin.nightly."2026-11-22".minimal
            pkgs.cargo-fuzz
          ];
        };

        # `just miri` and `just sanitize`, on the fuzz shell's nightly so the three share one
        # toolchain. Miri builds its own sysroot from rust-src, as -Zbuild-std does to instrument std.
        # The live tests load the dev shell's libraries and start its PipeWire daemon.
        devShells.nightly = pkgs.mkShell {
          packages = [
            (pkgs.rust-bin.nightly."2026-11-22".minimal.override {
              extensions = [
                "miri"
                "rust-src"
              ];
            })
          ]
          ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
            pkgs.pipewire
            # The llvm-symbolizer sanitizer reports name their frames with.
            pkgs.llvm
          ];
          env = ffi-env;
        };

        # `just verify`'s Verus, on its own pinned toolchain (nix/verus.nix), so the
        # default shell never fetches it. Verus releases only for Linux; elsewhere the
        # shell refuses to start.
        devShells.verus =
          if pkgs.stdenv.hostPlatform.isLinux then
            let
              verus = pkgs.callPackage ./nix/verus.nix { inherit (pkgs) rust-bin; };
            in
            pkgs.mkShell {
              packages = [
                verus
                verus.toolchain
              ];
            }
          else
            pkgs.mkShell {
              shellHook = ''
                echo "the .#verus shell needs Linux: Verus releases only for it" >&2
                exit 1
              '';
            };

        # `just vaapi`'s libva, VA-API drivers, and FFmpeg, from nixpkgs because a
        # distro's may leave H.264 and H.265 out (Fedora's Mesa and FFmpeg do), and
        # the shell's loader cannot dlopen a non-NixOS host's libva anyway.
        devShells.vaapi =
          if pkgs.stdenv.hostPlatform.isLinux then
            (dev-shell [ pkgs.ffmpeg-full ]).overrideAttrs (old: {
              env = old.env // {
                # kodecs-vaapi dlopens libva by soname, as it does on a user's machine.
                LD_LIBRARY_PATH = "${pkgs.lib.getLib pkgs.libva}/lib";
                LIBVA_DRIVERS_PATH = pkgs.lib.concatMapStringsSep ":" (driver: "${driver}/lib/dri") (
                  # iHD for Broadwell and later, i965 for older Intel.
                  [ pkgs.mesa ]
                  ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isx86_64 [
                    pkgs.intel-media-driver
                    pkgs.intel-vaapi-driver
                  ]
                );
              };
            })
          else
            pkgs.mkShell {
              shellHook = ''
                echo "the .#vaapi shell needs Linux: VA-API is Linux-only" >&2
                exit 1
              '';
            };

        # kodecs-h264-harness/clips/'s x264, FFmpeg with every hardware encoder its platform has,
        # and on Linux the virtual display the screen captures are recorded on. Pinned, so the x264
        # clips re-encode byte for byte.
        devShells.clips = pkgs.mkShell {
          packages = [
            pkgs.ffmpeg-full
            pkgs.x264
          ]
          ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
            pkgs.xorg-server
            pkgs.xterm
            pkgs.xdotool
            pkgs.feh
            pkgs.vim
          ];
          env = pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };
          };
        };

        devShells.default = dev-shell [ ];
        # `just interop`'s live peers: FFmpeg for RTMP and SRT, and libsrt's srt-live-transmit.
        # ffmpeg-headless is the build kodecs-h264-reference binds, so it comes from cache.nixos.org.
        devShells.interop = dev-shell [
          pkgs.ffmpeg-headless
          pkgs.srt
        ];
        # `just check`'s compile-only shell for kodecs-h264-reference, without OpenH264.
        devShells.reference-build = reference-build-shell [ ];
        devShells.reference = reference-shell [ ];
        # The nightly benches every member, kodecs-h264-reference's OpenH264 and FFmpeg included.
        devShells.bench = reference-shell [ ];
      }
    );
}
