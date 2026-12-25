# The reconciler as a library, for the modules: its builders, each made with
# `lib.extendMkDerivation` over the one below, as nixpkgs' `buildPythonPackage`
# is over `stdenv.mkDerivation`:
# - `mkBaseReconciler` (`default.nix`, through `pkgs.callPackage`, given the
#   packaged scripts `config-graft-while-running` and `config-graft-base`);
# - a format's over it (`formats/`): `mkFileReconciler`, `mkCfprefsdReconciler`,
#   `mkDirectoryReconciler`;
# - a platform's over a format's (`platforms/`): `withLinux` and `withDarwin`
#   take a format's builder and return one, and `withHomeManager` a platform's;
#   NixOS's `mkNixosFileReconciler` is over Linux's file builder,
#   `mkSystemdReconciler` over that, and `mkStartPathReconciler` over that.
# A level's parameters are its builder's arguments. A builder's `.override`
# swaps the base's inputs (the entry's config-graft), and `.overrideAttrs` a
# result's attributes. `mkReconciler`, which only this flake's checks use, is the
# file builder of the platform `pkgs` is for. `config-graft` is what every
# reconciler runs unless `.override` swaps it, and is always handed on by name,
# so that one an overlay adds to `pkgs` is never taken instead; the modules give
# each entry's own.
{
  lib,
  pkgs,
  config-graft ? null,
  config-graft-while-running,
  config-graft-base,
}:
let
  # A builder over `constructDrv`, as `lib.extendMkDerivation` makes one from
  # `spec`, whose `override` swaps the base's inputs all the way down.
  extendReconciler =
    constructDrv: spec:
    lib.extendMkDerivation (spec // { inherit constructDrv; })
    // {
      override = newInputs: extendReconciler (constructDrv.override newInputs) spec;
    };

  mkBaseReconciler = pkgs.callPackage ./. {
    inherit config-graft config-graft-while-running config-graft-base;
  };

  file = import ./formats/file.nix {
    inherit
      lib
      pkgs
      extendReconciler
      mkBaseReconciler
      ;
  };
  cfprefsd = import ./formats/cfprefsd.nix { inherit extendReconciler mkBaseReconciler; };
  directory = import ./formats/directory.nix { inherit lib extendReconciler mkBaseReconciler; };
  darwin = import ./platforms/darwin.nix { inherit lib pkgs extendReconciler; };
  linux = import ./platforms/linux.nix { inherit pkgs extendReconciler; };
  homeManager = import ./platforms/home-manager.nix { inherit extendReconciler; };
  nixos = import ./platforms/nixos.nix {
    inherit extendReconciler;
    inherit (file) mkFileReconciler;
    inherit (linux) withLinux;
  };
  systemd = import ./platforms/systemd.nix {
    inherit lib pkgs extendReconciler;
    inherit (nixos) mkNixosFileReconciler;
  };
in
{
  inherit mkBaseReconciler;
  inherit (file) mkFileReconciler;
  inherit (cfprefsd) mkCfprefsdReconciler;
  inherit (directory) mkDirectoryReconciler;
  inherit (linux) withLinux;
  inherit (darwin) withDarwin;
  inherit (homeManager) withHomeManager;
  inherit (nixos) mkNixosFileReconciler;
  inherit (systemd) mkSystemdReconciler mkStartPathReconciler;

  mkReconciler =
    (if pkgs.stdenv.hostPlatform.isDarwin then darwin.withDarwin else linux.withLinux)
      file.mkFileReconciler;
}
