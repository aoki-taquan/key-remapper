{
  description = "key-remapper: a key remapper for macOS";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      lib = nixpkgs.lib;
      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
      ];
      forAll = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      # Until the Release hash is filled in (while it is null), do not expose the Release package
      released = (lib.importJSON ./nix/release.json).hash != null;
    in
    {
      packages = forAll (
        pkgs:
        let
          # Build from source (Nix provides Rust; no CoreHID helper)
          src = pkgs.callPackage ./nix/source.nix { };
          # Release artifacts (not built locally; includes the CoreHID helper)
          bin = pkgs.callPackage ./nix/package.nix { };
        in
        {
          key-remapper-src = src;
          default = if released then bin else src;
        }
        // lib.optionalAttrs released { key-remapper = bin; }
      );

      overlays.default = final: _prev: {
        key-remapper = self.packages.${final.stdenv.hostPlatform.system}.default;
      };

      formatter = forAll (pkgs: pkgs.nixfmt);
    };
}
