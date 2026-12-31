{
  description = "Three-way reconcile for app-owned JSON, plist, YAML, TOML, and XML files";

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
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: rec {
        default = pkgs.callPackage ./package.nix { };
        # What a release ships.
        release = pkgs.callPackage ./release.nix { package = default; };
      });

      # Optional: adds `config-graft` to a consumer's package set, e.g. to get the
      # CLI interactively. The modules do NOT need it -- they run this flake's own
      # build directly (see below).
      overlays.default = final: _prev: {
        config-graft = self.packages.${final.stdenv.hostPlatform.system}.default;
      };

      # Declarative wrappers exposing `managed{Json,Plist,Yaml,Toml,Xml}` -- one
      # per byte format config-graft reconciles -- plus `managedDirectory` for
      # the `directory` subcommand (reconcile a whole source tree). `home.*` for
      # home-manager, `environment.*` for NixOS / nix-darwin. The three modules
      # take their shared pieces from modules/lib. Each is applied with `self`
      # so entries default to this flake's build (the activation script calls it
      # by store path) -- no overlay or `PATH` entry needed; override per entry
      # via `package`. Each is exposed under both `default` and the named
      # `config-graft` attribute.
      homeManagerModules = {
        config-graft = import ./modules/home-manager.nix { inherit self; };
        default = import ./modules/home-manager.nix { inherit self; };
      };
      nixosModules = {
        config-graft = import ./modules/nixos.nix { inherit self; };
        default = import ./modules/nixos.nix { inherit self; };
      };
      darwinModules = {
        config-graft = import ./modules/darwin.nix { inherit self; };
        default = import ./modules/darwin.nix { inherit self; };
      };

      # All the tools needed to build, test, lint, and format the crate.
      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = [
            pkgs.cargo
            pkgs.rustc
            pkgs.clippy
            pkgs.rustfmt
            pkgs.rust-analyzer
            pkgs.cargo-llvm-cov
            # Each run builds inside its own copy of the repository.
            (pkgs.writeShellScriptBin "cargo-mutants" ''
              CARGO_BUILD_BUILD_DIR=target exec ${pkgs.lib.getExe pkgs.cargo-mutants} "$@"
            '')
            pkgs.pandoc
            pkgs.shellspec
            pkgs.shfmt
          ];
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          # cargo-llvm-cov needs the LLVM tools matching rustc (both LLVM 21 here).
          LLVM_COV = "${pkgs.llvmPackages.llvm}/bin/llvm-cov";
          LLVM_PROFDATA = "${pkgs.llvmPackages.llvm}/bin/llvm-profdata";
        };
      });

      checks = forAllSystems (
        pkgs:
        let
          moduleSnapshot = import ./modules/tests/module-snapshot.nix {
            inherit pkgs;
            inherit (pkgs) lib;
            linuxPkgs = nixpkgs.legacyPackages.x86_64-linux;
            darwinPkgs = nixpkgs.legacyPackages.aarch64-darwin;
          };
        in
        {
          # lib/'s unit tests and the examples in its doc comments.
          lib-tests = import ./lib/tests {
            inherit pkgs;
            inherit (pkgs) lib;
          };
          modules = import ./modules/tests {
            inherit pkgs;
            inherit (pkgs) lib;
            package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          };
          # The program every activation runs its entries with.
          config-graft-activate = import ./modules/tests/activate { inherit pkgs; };
          module-snapshot = moduleSnapshot;
          # Shellcheck over the shell the module snapshot's configurations generate.
          inline-shell = moduleSnapshot.inlineShell;
          corpus = import ./tests/corpus.nix {
            inherit pkgs;
            package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          };
          # The reconciler alone, without the modules: its examples and
          # evaluations, and its phases under shellspec.
          reconciler = import ./reconciler/tests {
            inherit pkgs;
            inherit (pkgs) lib;
            package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          };
          reconciler-phases = import ./reconciler/tests/phases { inherit pkgs; };
        }
        # A NixOS VM test, so Linux only; it needs KVM to build.
        // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          nixos-unit = pkgs.testers.runNixOSTest (import ./modules/tests/vm-units.nix { inherit self; });
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
