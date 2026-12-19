# The reconciler as a library, for the modules and the flake's `lib`: its
# builders, each made with `lib.extendMkDerivation` over the one below, as
# nixpkgs' `buildPythonPackage` is over `stdenv.mkDerivation`:
# - `mkBaseReconciler` (`default.nix`, through `pkgs.callPackage`, given the
#   packaged guard `config-graft-while-running`);
# - a format's over it (`formats/`): `mkFileReconciler`, `mkCfprefsdReconciler`,
#   `mkDirectoryReconciler`;
# - a platform's over a format's (`platforms/`): `withLinux` and `withDarwin`
#   take a format's builder and return one, and `withHomeManager` and
#   `withNixosDryActivate` a platform's; NixOS's `mkSystemdReconciler` is over
#   Linux's file builder with NixOS's, and `mkStartPathReconciler` over that.
# A level's parameters are its builder's arguments. Each result is
# `makeOverridableReconciler`'s: `.override` swaps the base's inputs (the
# entry's config-graft), `.overrideReconcilerAttrs` the builder's arguments, and
# `.overrideAttrs` its attributes. `mkReconciler` is a file reconciler with
# `attrs` given to `overrideAttrs`.
{
  lib,
  pkgs,
  config-graft-while-running,
}:
let
  # A builder whose results can be overridden as nixpkgs' Python packages can
  # (`makeOverridablePythonPackage`): `overrideReconcilerAttrs` re-runs the
  # builder with its arguments changed, as `overridePythonAttrs` does, and is
  # always applied before an `overrideAttrs`, even one made first; `override`
  # re-runs it with the base's inputs changed. `f` is a builder that has its own
  # `override`.
  makeOverridableReconciler =
    f:
    lib.mirrorFunctionArgs f (
      origArgs:
      let
        result = f origArgs;
        overrideWith =
          if lib.isFunction origArgs then
            newArgs: lib.extends (lib.toExtension newArgs) origArgs
          else
            newArgs:
            if !(lib.isFunction newArgs) then
              origArgs // newArgs
            else if !(lib.isFunction (newArgs origArgs)) then
              origArgs // newArgs origArgs
            else
              finalAttrs: origArgs // newArgs finalAttrs origArgs;
      in
      result
      // {
        overrideReconcilerAttrs = newArgs: makeOverridableReconciler f (overrideWith newArgs);
        overrideAttrs = newAttrs: makeOverridableReconciler (withAttrs f newAttrs) origArgs;
        override = newInputs: makeOverridableReconciler (f.override newInputs) origArgs;
      }
    )
    // {
      override = newInputs: makeOverridableReconciler (f.override newInputs);
    };

  # `f` with `newAttrs` given to each result's `overrideAttrs`, keeping its
  # `override`.
  withAttrs = f: newAttrs: {
    __functor = _: args: (f args).overrideAttrs newAttrs;
    __functionArgs = lib.functionArgs f;
    override = newInputs: withAttrs (f.override newInputs) newAttrs;
  };

  # A builder over `constructDrv`, as `lib.extendMkDerivation` makes one from
  # `spec`, whose `override` swaps the base's inputs all the way down.
  extendReconciler =
    constructDrv: spec:
    makeOverridableReconciler (
      lib.extendMkDerivation (spec // { inherit constructDrv; })
      // {
        override = newInputs: extendReconciler (constructDrv.override newInputs) spec;
      }
    );

  mkBaseReconciler = makeOverridableReconciler (
    pkgs.callPackage ./. { inherit config-graft-while-running; }
  );

  file = import ./formats/file.nix {
    inherit
      lib
      pkgs
      extendReconciler
      mkBaseReconciler
      ;
  };
  cfprefsd = import ./formats/cfprefsd.nix { inherit extendReconciler mkBaseReconciler; };
  directory = import ./formats/directory.nix { inherit extendReconciler mkBaseReconciler; };
  darwin = import ./platforms/darwin.nix { inherit lib pkgs extendReconciler; };
  linux = import ./platforms/linux.nix { inherit pkgs extendReconciler; };
  homeManager = import ./platforms/home-manager.nix { inherit extendReconciler; };
  nixos = import ./platforms/nixos.nix { inherit extendReconciler; };
  systemd = import ./platforms/systemd.nix {
    inherit lib pkgs extendReconciler;
    inherit (file) mkFileReconciler;
    inherit (linux) withLinux;
    inherit (nixos) withNixosDryActivate;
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
  inherit (nixos) withNixosDryActivate;
  inherit (systemd) mkSystemdReconciler mkStartPathReconciler;

  # A finished reconciler: a file reconciler with `attrs`.
  mkReconciler = attrs: (file.mkFileReconciler { }).overrideAttrs attrs;
}
