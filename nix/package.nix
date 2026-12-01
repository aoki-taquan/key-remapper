# Wraps the (unsigned) GitHub Release artifacts as-is. Nothing is built, so neither Rust nor Xcode is needed.
# The daemon runs the copy that `sudo key-remapper install --sign` signs and places in a root-owned location;
# the store contents are never modified.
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
        throw "There is no Release for key-remapper v${release.version} yet (the hash in nix/release.json is not set). Use key-remapper-src instead";
  };

  dontConfigure = true;
  dontBuild = true;
  # Do not let strip and the like break the (ad-hoc) signature or the bundle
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
    description = "Key remapper for macOS (an alternative to Karabiner-Elements)";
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
