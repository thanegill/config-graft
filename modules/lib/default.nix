# Shared pieces for the home-manager, NixOS, and nix-darwin modules, which map
# their options to reconcilers (`reconciler/`): the options and the checks every
# platform has are one module (`entries.nix`), which builds each entry's reconciler
# with the platform's builder, and each platform's file writes its own activation.
#
# Exported here, by name, as the one attribute set the modules import, each file
# called once with the importer's `lib` and `pkgs` (`import ./lib { inherit lib
# pkgs; }`):
# - `reconciler`    the reconciler library (`reconciler/lib.nix`): the base,
#                   its builders
# - `formats/`      one format record per format, keyed by name (`formats`: JSON /
#                   YAML / TOML / plist / XML, and a directory tree), with plist's
#                   `cfprefsdDomain` record beside it (`formats.plist.domain`); and
#                   each entry's DESIRED (`mkDesired`)
# - `options.nix`   the options every entry has, as modules `entries.nix` imports,
#                   and the guards on them
# - `entry.nix`     every entry's reconciler (`entryReconciler`), its options
#                   mapped to the reconciler's attributes, and the program that
#                   runs them in activation (`activate`, `entryTree`)
# - `darwin.nix`     the system modules' address of a `cfprefsdDomain`
# - `assertions.nix`  the build-time guards across entries
#
# Beside them, not exported:
# - `escape-systemd-path.nix`  nixpkgs' `escapeSystemdPath`, which names each BASE
# - `base-key.nix`  an entry's BASE key, through it
# - `xml.nix`       an XML entry's `--list` paths, generator input and shape checks
# - `entries.nix`   what every platform's module shares: the `managed*` options, the
#                   entries with their reconcilers, and the checks
# - `system.nix`    what the NixOS and nix-darwin modules share over that; each
#                   imports it with its reconciler builder, and adds its own options
#                   and config beside it
#
# Recursion trap the module system punishes via `_module.freeformType`, avoided by
# construction: a module's config keys never depend on `pkgs` (the module is chosen
# by the file, not by `pkgs.stdenv`), and every config fragment keeps a *static*
# top-level key whose value aggregates over the active entries (e.g. the
# tree of entries built from them), so `mkIf`'s body shape is fixed and `active`
# (hence `config`) is not forced while keys are determined.
{ lib, pkgs }:
let
  # The reconciler's packaged script, built with `pkgs` and without its suite,
  # which this flake's checks run.
  scripts = import ../../reconciler/scripts {
    inherit pkgs;
    runSpecs = false;
  };
  reconciler = import ../../reconciler/lib.nix {
    inherit lib pkgs;
    inherit (scripts) config-graft-base;
  };
  options = import ./options.nix { inherit lib pkgs; };
  entry = import ./entry.nix { inherit lib pkgs; };
  formats = import ./formats { inherit lib pkgs reconciler; };
  darwin = import ./darwin.nix { };
  assertions = import ./assertions.nix { inherit lib pkgs; };
in
{
  inherit reconciler;
  inherit (options)
    entryOptions
    entryOptionsModule
    ;
  inherit (entry) entryReconciler activate entryTree;
  inherit (formats) formats mkDesired;
  inherit (darwin) systemDomain;
  inherit (assertions) mkSharedBaseAssertions mkSharedTargetAssertions;
}
