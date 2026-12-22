{
  description = "Three-way reconcile for app-owned JSON, plist, YAML, and TOML files";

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
      cargoPackage = (nixpkgs.lib.importTOML ./Cargo.toml).package;
    in
    {
      packages = forAllSystems (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = cargoPackage.name;
          inherit (cargoPackage) version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./src
              ./tests
              ./xtask
              ./docs
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = [
            pkgs.installShellFiles
            pkgs.pandoc
          ];
          # postBuild, not postInstall: cargoInstallHook deletes target/release (the
          # host artifacts) first, so the xtask would rebuild every dependency.
          postBuild = ''
            cargo run --frozen --profile release --target ${pkgs.stdenv.buildPlatform.rust.rustcTargetSpec} --package xtask -- man man
            rm target/${pkgs.stdenv.buildPlatform.rust.rustcTargetSpec}/release/xtask
          '';
          postInstall = ''
            installManPage man/*.1 man/*.7
          '';
          meta.mainProgram = "config-graft";
        };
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

      # The reconciler without the modules (`reconciler/lib.nix`), for a
      # `pkgs`: its builders (`mkBaseReconciler`, `mkFileReconciler`,
      # `mkCfprefsdReconciler`, `mkDirectoryReconciler`, `mkNixosFileReconciler`,
      # `mkSystemdReconciler`, `mkStartPathReconciler`, and `withLinux`,
      # `withDarwin` and `withHomeManager` over another), and `mkReconciler`,
      # each with this flake's config-graft.
      lib.reconciler =
        pkgs:
        import ./reconciler/lib.nix {
          inherit (pkgs) lib;
          inherit pkgs;
          config-graft = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          inherit
            (import ./reconciler/scripts {
              inherit pkgs;
              runSpecs = false;
            })
            config-graft-while-running
            config-graft-base
            ;
        };

      # A finished reconciler: `config-graft.lib.mkReconciler pkgs { ... }`.
      lib.mkReconciler = pkgs: (self.lib.reconciler pkgs).mkReconciler;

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
            pkgs.cargo-mutants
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
          module-snapshot = moduleSnapshot;
          # Shellcheck over the shell the module snapshot's configurations generate.
          inline-shell = moduleSnapshot.inlineShell;
          corpus = import ./tests/corpus.nix {
            inherit pkgs;
            package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          };
          shfmt = import ./reconciler/scripts/shfmt.nix { inherit pkgs; };
          shellspec-all = import ./reconciler/scripts/shellspec-all.nix { inherit pkgs; };
          # Each packaged script with its suite, which a module's build never runs.
          inherit (import ./reconciler/scripts { inherit pkgs; })
            config-graft-while-running
            config-graft-base
            config-graft-activate-cfprefsd
            config-graft-activate-file
            config-graft-start-path
            config-graft-start-path-seed
            ;
          # The reconciler alone, without the modules: its examples and
          # evaluations, its phases under shellspec, and its snapshot.
          reconciler = import ./reconciler/tests {
            inherit pkgs;
            inherit (pkgs) lib;
            package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
            configGraftLib = self.lib;
          };
          reconciler-phases = import ./reconciler/tests/phases { inherit pkgs; };
          reconciler-snapshot = import ./reconciler/tests/reconciler-snapshot.nix {
            inherit pkgs;
            inherit (pkgs) lib;
            linuxPkgs = nixpkgs.legacyPackages.x86_64-linux;
          };
        }
        # A NixOS VM test, so Linux only; it needs KVM to build.
        // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          nixos-unit = pkgs.testers.runNixOSTest (import ./modules/tests/vm-units.nix { inherit self; });
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
