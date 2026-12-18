# Shared pieces for the home-manager, NixOS, and nix-darwin modules. There is no
# shared renderer and no platform record: each module turns its entries into plans
# (`planFileEntry`, `planDirectoryEntry`), adds where each entry lives, and writes
# its own `options`/`config` linearly over them.
#
# Exported here, by name, as the one attribute set the modules import (`./lib`):
# - `formats.nix`   per-format descriptors, keyed by name (JSON / YAML / TOML / plist)
# - `options.nix`   the entry submodule types
# - `entry.nix`     each entry's plan, DESIRED store path and BASE name
# - `scripts.nix`   the activation renderers and their `whileRunning` guards
# - `units.nix`     a NixOS `systemdService` entry's start-path argv and key check
# - `reconciler.nix`  `mkReconciler`, a file entry's `reconciler` derivation
# - `assertions.nix`  the build-time guards over plans
#
# Beside them, not exported:
# - `escape-systemd-path.nix`  nixpkgs' `escapeSystemdPath`, which names each BASE
# - `system.nix`    the linear system module (imports `./lib`; nixos.nix /
#                   darwin.nix are thin wrappers passing their activation wiring)
#
# Recursion trap the module system punishes via `_module.freeformType`, avoided by
# construction: a module's config keys never depend on `pkgs` (the module is chosen
# by the file, not by `pkgs.stdenv`), and every config fragment keeps a *static*
# top-level key whose value aggregates over the active entries (e.g. `home.file`
# built from them), so `mkIf`'s body shape is fixed and `active` (hence `config`) is
# not forced while keys are determined.
{
  inherit (import ./options.nix) entryType directoryEntryType;
  inherit (import ./entry.nix)
    baseName
    directoryDesired
    mkDesired
    planFileEntry
    planDirectoryEntry
    systemDomain
    ;
  inherit (import ./scripts.nix) mkEntryReconcileScript mkDirectoryReconcileScript;
  inherit (import ./units.nix) mkStartPathArgs overlappingKeys;
  inherit (import ./reconciler.nix) mkReconciler;
  inherit (import ./assertions.nix) mkEntryAssertions mkSharedTargetAssertions;

  # `formats.nix` is keyed by format name; re-export as a list of descriptors that
  # carry the name (as `name`), so consumers iterate without re-adding it.
  formats = builtins.attrValues (
    builtins.mapAttrs (name: spec: spec // { inherit name; }) (import ./formats.nix)
  );
}
