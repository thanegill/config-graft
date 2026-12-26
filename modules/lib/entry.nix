# An entry's reconciler as the modules build it (`entryReconciler`), and the
# activation lines that run it (`activationLine`) and forget the undeclared ones
# (`sweepCommand`): where the modules meet the reconciler (`reconciler/`), whose
# attributes are its API. `entryArgs` maps the entry's options to its builder's
# arguments; the reconciler reads no option.
{
  lib,
  pkgs,
  config-graft-base,
}:
let
  # `--dry-run` for a command of an activation, on a dry run: home-manager's
  # `DRY_RUN` (`honourDryRun`), or the system script's `_dryRun` (`systemDryRun`,
  # NixOS's dry-activate).
  dryRunFlag =
    { honourDryRun, systemDryRun }:
    lib.optionalString honourDryRun " \${DRY_RUN+--dry-run}"
    + lib.optionalString systemDryRun " \${_dryRun:+--dry-run}";
in
{
  # An entry's reconciler: one call of its builder, the platform's
  # (`platform.builder`) over its format record's (`builder`: a byte format's,
  # plist's `domain`, or `directoryFormat`'s), with the entry's `package` as its
  # config-graft (`.override`), given `entryArgs` and the platform's arguments
  # (`platform.args`), and the entry's own `reconciler` option on top (null
  # keeps it, a function is applied with `overrideAttrs`). `option` and `name` say
  # which entry it is, and `target` the file, domain or tree. The result carries
  # the entry's `assertions`, which the module collects for the active entries, and
  # its `reconcilerAssertions`, for every declared one, since an inactive entry
  # keeps its BASE link and its unit's drop-in.
  entryReconciler =
    {
      option,
      name,
      entry,
      format,
      target,
      platform ? {
        inherit (format) builder;
        args = { };
      },
    }:
    let
      id = "${option}.\"${name}\"";
      baseKey = (import ./base-key.nix { inherit lib; }).baseKey { inherit option name; };
      # Where its BASE link goes under the platform's BASE root.
      baseLinkPath = "${format.name}/${baseKey}";
      # The entry's options as the builder's arguments: those every entry has,
      # those only Darwin's
      # builder has, then its format record's (`attributes`).
      entryArgs = {
        name = lib.strings.sanitizeDerivationName "config-graft-reconciler-${name}";
        inherit target baseKey;
        inherit (entry)
          skipIfRunning
          preGraft
          postGraft
          onChange
          ;
        configGraftArgs = entry.args;
        inherit baseLinkPath;
      }
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
        inherit (entry) restartIfChanged quitTimeout;
      }
      // format.attributes { inherit name entry; };
      built = (platform.builder.override { config-graft = entry.package; }) (entryArgs // platform.args);
      reconciler = if entry.reconciler == null then built else built.overrideAttrs entry.reconciler;
      # What says where the entry lives and which entry it is: its checks, its BASE
      # link, which the sweep spares, and its unit's drop-in go by these.
      moved = builtins.filter (attr: (reconciler.${attr} or null) != (built.${attr} or null)) [
        "target"
        "unit"
        "startPath"
        "baseKey"
        "baseLinkPath"
        "basePath"
      ];
    in
    lib.extendDerivation true {
      reconcilerAssertions = lib.optional (entry.reconciler != null) {
        assertion = moved == [ ];
        message = ''
          ${id}.reconciler changes ${lib.concatMapStringsSep ", " (attr: "`${attr}`") moved}, which
          the module sets from the entry's options, and which say where the entry
          lives. Leave that out of the function, and change the options instead.
        '';
      };
      # Its format record's guards, then its options'.
      assertions =
        let
          context = { inherit id entry reconciler; };
        in
        format.assertions context ++ (import ./options.nix { inherit lib pkgs; }).entryAssertions context;
    } reconciler;

  # The activation snippet of an entry's reconciler: its `bin/reconcile`, given
  # its BASE link, `baseLink` a word of shell, and `dryRunFlag`.
  activationLine =
    {
      reconciler,
      baseLink,
      honourDryRun ? false,
      systemDryRun ? false,
    }:
    ''
      ${reconciler}/bin/reconcile ${baseLink}${dryRunFlag { inherit honourDryRun systemDryRun; }}
    '';

  # The command that forgets the entries no longer declared: it removes every link
  # under the BASE root `root`, a word of shell, but those at `baseLinkPaths`, or
  # under the same dry runs as `activationLine`'s names each it would remove. It
  # runs before the entries: where file names ignore case, the old link of an entry
  # renamed only in case is the file the entry records at.
  sweepCommand =
    {
      root,
      baseLinkPaths,
      honourDryRun ? false,
      systemDryRun ? false,
    }:
    lib.concatStringsSep " " (
      [ "${lib.getExe config-graft-base} sweep --root ${root}" ]
      ++ map (path: "--keep ${lib.escapeShellArg path}") baseLinkPaths
    )
    + dryRunFlag { inherit honourDryRun systemDryRun; };
}
