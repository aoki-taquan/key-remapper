# Build from source (to use it without waiting for a Release). Nix provides Rust, so it need not be installed locally.
# The CoreHID helper is not included (it needs Swift 6 / the macOS 15 SDK). Without the helper,
# install --sign sets things up to use the Karabiner driver (vhid). Use the Release package if you want the helper.
{
  lib,
  rustPlatform,
}:

rustPlatform.buildRustPackage {
  pname = "key-remapper";
  version = (lib.importTOML ../Cargo.toml).package.version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../rustfmt.toml
      ../src
      ../examples
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  # Tests run in CI (some touch temp directories or code signing and may not work in the sandbox)
  doCheck = false;

  postInstall = ''
    mkdir -p $out/share/key-remapper
    cp -R examples $out/share/key-remapper/
  '';

  meta = {
    description = "Key remapper for macOS (built from source, without the CoreHID helper)";
    homepage = "https://github.com/aoki-taquan/key-remapper";
    license = with lib.licenses; [
      mit
      asl20
    ];
    platforms = lib.platforms.darwin;
    mainProgram = "key-remapper";
  };
}
