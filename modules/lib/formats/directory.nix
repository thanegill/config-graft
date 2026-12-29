# The directory format record (`default.nix`).
{
  lib,
  pkgs,
  reconciler,
  entryOptionsModule,
  directoryOptions,
  noDecodeEncodeAssertions,
  ...
}:
let
  # The directory format record: its extension, its guards, and its own options,
  # with their flags. The empty tree a removal (`source = null`) reconciles
  # against is a store directory, so managing the root then would stamp its mode
  # and ownership onto the target. `noOwner` defaults to true under home-manager
  # alone, whose activation does not run as root.
  record = {
    name = "directory";
    optionName = "managedDirectory";
    # Instead of a byte format's (`options.nix`).
    entryOptions = directoryOptions;
    builder = reconciler.mkDirectoryReconciler;
    # A removal (`source = null`) reconciles against an empty tree.
    attributes =
      { entry, ... }:
      {
        desired = if entry.source == null then pkgs.emptyDirectory else entry.source;
        removing = entry.source == null;
      };
    assertions = noDecodeEncodeAssertions "directory";
    optionsModule =
      { parent, ... }:
      entryOptionsModule parent record.optionName (
        { config, ... }:
        {
          options = {
            manageRoot = lib.mkOption {
              type = lib.types.bool;
              default = false;
              description = ''
                Also reconcile {option}`target`'s own directory attributes
                (mode/owner/xattrs), not just its contents (`--manage-root`).
              '';
            };

            noOwner = lib.mkOption {
              type = lib.types.bool;
              default = parent == "home";
              description = ''
                Don't reconcile file/directory ownership, uid/gid (`--no-owner`). A
                store-built {option}`source` is owned by root, which a non-root
                activation can't chown to, so this defaults to `true` under
                home-manager and to `false` under NixOS and nix-darwin, which
                activate as root.
              '';
            };

            xattrs = lib.mkOption {
              type = lib.types.enum [
                "all"
                "safe"
                "none"
              ];
              default = "all";
              description = ''
                Which extended attributes to reconcile (`--xattrs`): `all`, `safe`
                (skip privileged/system namespaces), or `none`.
              '';
            };
          };

          config.args =
            lib.optional (config.manageRoot && config.source != null) "--manage-root"
            ++ lib.optional config.noOwner "--no-owner"
            ++ lib.optionals (config.xattrs != "all") [
              "--xattrs"
              config.xattrs
            ];
        }
      );
  };
in
record
