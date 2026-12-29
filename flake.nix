{
  description = "uwc: a Wayland compositor with an infinite canvas";

  inputs.nixpkgs.url = "https://channels.nixos.org/nixos-unstable/nixexprs.tar.xz";

  outputs =
    { self, nixpkgs }:
    let
      each = nixpkgs.lib.genAttrs [
        "x86_64-linux"
        "aarch64-linux"
      ];
      commit = self.shortRev or self.dirtyShortRev or null;
    in
    {
      packages = each (system: {
        default = nixpkgs.legacyPackages.${system}.callPackage ./nix/package.nix { inherit commit; };
      });
      nixosModules.default = import ./nix/module.nix self;
      checks = each (system: {
        session = nixpkgs.legacyPackages.${system}.callPackage ./nix/test.nix {
          module = self.nixosModules.default;
        };
      });
    };
}
