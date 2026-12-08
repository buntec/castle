{
  description = "Self-hosted content-addressed archive for immutable personal files";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        castle = pkgs.callPackage ./nix/package.nix { };
        default = castle;
      });

      apps = forAll (pkgs: rec {
        castle = {
          type = "app";
          program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.castle}/bin/castle";
          meta.description = "Run castle";
        };
        default = castle;
      });

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.castle ];
          packages = with pkgs; [
            # development
            bun
            cargo
            clippy
            rustc
            rustfmt
            just
            shellcheck
            # optional tools castle uses when on PATH
            poppler-utils
            djvulibre
            tesseract
            ffmpeg
            libarchive
            restic
          ];
        };
      });

      checks = forAll (pkgs: {
        castle = self.packages.${pkgs.stdenv.hostPlatform.system}.castle;
        home-manager-module = pkgs.callPackage ./nix/home-manager-check.nix {
          module = self.homeManagerModules.default;
        };
      });

      formatter = forAll (pkgs: pkgs.nixfmt);

      homeManagerModules = rec {
        castle = import ./nix/home-manager.nix { inherit (self) packages; };
        default = castle;
      };
      # The name Home Manager's own flake-parts module uses.
      homeModules = self.homeManagerModules;
    };
}
