# GitHub Release の配布物 (署名なし) をそのまま包む。ビルドしないので Rust も Xcode も要らない。
# daemon が動かすのは `sudo key-remapper install --sign` が署名して root 所有の場所に置いたコピーで、
# store の中身は変えない。
{
  lib,
  stdenvNoCC,
  fetchurl,
  release ? lib.importJSON ./release.json,
}:

stdenvNoCC.mkDerivation {
  pname = "key-remapper";
  inherit (release) version;

  src = fetchurl {
    url = "https://github.com/aoki-taquan/key-remapper/releases/download/v${release.version}/key-remapper-v${release.version}-macos-universal.tar.gz";
    hash =
      if release.hash != null then
        release.hash
      else
        throw "key-remapper v${release.version} の Release はまだありません (nix/release.json の hash が未設定)。key-remapper-src を使ってください";
  };

  dontConfigure = true;
  dontBuild = true;
  # strip などで署名 (アドホック) やバンドルを壊さない
  dontFixup = true;

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -R bin libexec share $out/
    runHook postInstall
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    $out/bin/key-remapper --version | grep -q ${lib.escapeShellArg release.version}
  '';

  meta = {
    description = "macOS 用のキーリマッパー (Karabiner-Elements の代わり)";
    homepage = "https://github.com/aoki-taquan/key-remapper";
    license = with lib.licenses; [
      mit
      asl20
    ];
    platforms = lib.platforms.darwin;
    mainProgram = "key-remapper";
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
  };
}
