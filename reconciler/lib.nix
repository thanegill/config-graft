# The reconciler as a library, for the modules and the flake's `lib`: its
# builders, each made with `lib.extendMkDerivation` over the one below, as
# nixpkgs' `buildPythonPackage` is over `stdenv.mkDerivation`:
# - `mkBaseReconciler` (`default.nix`, through `pkgs.callPackage`, given the
#   packaged scripts `config-graft-while-running` and `config-graft-base`);
# - a format's over it (`formats/`): `mkFileReconciler`, `mkCfprefsdReconciler`,
#   `mkDirectoryReconciler`;
# - a platform's over a format's (`platforms/`): `withLinux` and `withDarwin`
#   take a format's builder and return one, and `withHomeManager` a platform's;
#   NixOS's `mkNixosFileReconciler` is over Linux's file builder,
#   `mkSystemdReconciler` over that, and `mkStartPathReconciler` over that.
# A level's parameters are its builder's arguments. Each result is
# `makeOverridableReconciler`'s: `.override` swaps the base's inputs (the
# entry's config-graft), `.overrideReconcilerAttrs` the builder's arguments, and
# `.overrideAttrs` its attributes. `mkReconciler` is the file builder of the
# platform `pkgs` is for. `config-graft` is what every reconciler runs unless
# `.override` swaps it, and is always handed on by name, so that one an overlay
# adds to `pkgs` is never taken instead; the modules give each entry's own.
{
  lib,
  pkgs,
  config-graft ? null,
  config-graft-while-running,
  config-graft-base,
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
    pkgs.callPackage ./. { inherit config-graft config-graft-while-running config-graft-base; }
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

  # A finished reconciler, from what `stdenv.mkDerivation` takes: attributes, or
  # a function of the final ones.
  mkReconciler =
    (if pkgs.stdenv.hostPlatform.isDarwin then darwin.withDarwin else linux.withLinux)
      file.mkFileReconciler;
}
