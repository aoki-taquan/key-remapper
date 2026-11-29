{
  description = "key-remapper: macOS 用のキーリマッパー";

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
      # Release の hash を埋めるまで (null の間) は、Release 版の package を出さない
      released = (lib.importJSON ./nix/release.json).hash != null;
    in
    {
      packages = forAll (
        pkgs:
        let
          # ソースからのビルド (Rust は Nix が用意する。CoreHID helper なし)
          src = pkgs.callPackage ./nix/source.nix { };
          # Release の配布物 (ビルドしない。CoreHID helper 入り)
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
