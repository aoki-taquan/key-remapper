{
  description = "key-remapper: macOS 用のキーリマッパー";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        key-remapper = pkgs.callPackage ./nix/package.nix { };
        default = key-remapper;
      });

      overlays.default = final: _prev: {
        key-remapper = final.callPackage ./nix/package.nix { };
      };

      formatter = forAll (pkgs: pkgs.nixfmt);
    };
}
