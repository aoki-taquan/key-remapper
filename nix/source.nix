# ソースからビルドする (Release を待たずに使う場合)。Rust は Nix が用意するので、手元に入れる必要はない。
# CoreHID の helper は含まない (Swift 6 / macOS 15 SDK が要るため)。helper が無い場合、
# install --sign は Karabiner のドライバ (vhid) を使う形で入れる。helper も使うなら Release 版を使う。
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

  # テストは CI で回している (一時ディレクトリやコード署名を触るものがあり、sandbox では動かないことがある)
  doCheck = false;

  postInstall = ''
    mkdir -p $out/share/key-remapper
    cp -R examples $out/share/key-remapper/
  '';

  meta = {
    description = "macOS 用のキーリマッパー (ソースからのビルド、CoreHID helper なし)";
    homepage = "https://github.com/aoki-taquan/key-remapper";
    license = with lib.licenses; [
      mit
      asl20
    ];
    platforms = lib.platforms.darwin;
    mainProgram = "key-remapper";
  };
}
