# Verus, which `just verify` runs over the parser and kernel-contract proofs.
#
# Verus is a rustc driver linked against one exact toolchain's librustc_driver, so this
# wraps its release build with that toolchain instead of the rustup install its launcher
# expects. Bump `version` and `toolchain` together: the release's rust-toolchain.toml
# names the toolchain, and each proof manifest's vstd pin must match the release's date.
{
  pkgs,
  rust-bin,
}:
let
  version = "0.2026.12.06.d8ac11a";
  toolchain = rust-bin.stable."1.100.1".minimal.override {
    extensions = [ "rustc-dev" ];
  };
  assets = {
    x86_64-linux = {
      name = "x86-linux";
      hash = "sha256-/0YdeHPX8zSj0FCkulcZcea0ZdRuMZmno0F6wUXgaxc=";
    };
    aarch64-linux = {
      name = "arm64-linux";
      hash = "sha256-LbN20a4QCcNbDClkq9Tju+Ig6g/SZj0rI2RiIN0s/Rg=";
    };
  };
  asset =
    assets.${pkgs.stdenv.hostPlatform.system}
      or (throw "verus.nix packages Verus for Linux only; macOS needs its dylibs relinked");
in
pkgs.stdenv.mkDerivation {
  pname = "verus";
  inherit version;
  src = pkgs.fetchzip {
    url = "https://github.com/verus-lang/verus/releases/download/release%2F${version}/verus-${version}-${asset.name}.zip";
    inherit (asset) hash;
  };
  nativeBuildInputs = [
    pkgs.autoPatchelfHook
    pkgs.makeWrapper
  ];
  buildInputs = [
    toolchain
    pkgs.stdenv.cc.cc.lib
    pkgs.zlib
  ];
  installPhase = ''
    runHook preInstall
    mkdir -p $out/libexec/verus $out/bin
    cp -r . $out/libexec/verus
    for bin in verus cargo-verus; do
      makeWrapper $out/libexec/verus/$bin $out/bin/$bin \
        --set VERUS_USE_RUSTUP 0 \
        --prefix PATH : ${toolchain}/bin
    done
    runHook postInstall
  '';
  passthru = { inherit toolchain; };
}
