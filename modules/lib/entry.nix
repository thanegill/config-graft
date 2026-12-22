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
{
  # An entry's reconciler: one call of its builder, the platform's
  # (`platform.builder`) over its format record's (`builder`: a byte format's,
  # plist's `domain`, or `directoryFormat`'s), with the entry's `package` as its
  # config-graft (`.override`), given `entryArgs` and the platform's arguments
  # (`platform.args`). `option` and `name` say which entry it is, and `target`
  # the file, domain or tree. The result carries the entry's `assertions`, which
  # the module collects.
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
      # then its format record's (`attributes`).
      entryArgs = {
        name = lib.strings.sanitizeDerivationName "config-graft-reconciler-${name}";
        inherit target baseKey;
        inherit (entry) whileRunning;
        configGraftArgs = entry.args;
        inherit baseLinkPath;
      }
      // format.attributes { inherit name entry; };
      reconciler = (platform.builder.override { config-graft = entry.package; }) (
        entryArgs // platform.args
      );
    in
    lib.extendDerivation true {
      # Its format record's guards, then its options'.
      assertions =
        let
          context = { inherit id entry; };
        in
        format.assertions context ++ (import ./options.nix { inherit lib pkgs; }).entryAssertions context;
    } reconciler;

  # The activation snippet of an entry's reconciler: its `bin/reconcile`, given
  # its BASE link, `baseLink` a word of shell, and `--dry-run` on home-manager's
  # dry run, its `DRY_RUN` (`honourDryRun`).
  activationLine =
    {
      reconciler,
      baseLink,
      honourDryRun ? false,
    }:
    ''
      ${reconciler}/bin/reconcile ${baseLink}${lib.optionalString honourDryRun " \${DRY_RUN+--dry-run}"}
    '';

  # The command that forgets the entries no longer declared: it removes every link
  # under the BASE root `root`, a word of shell, but those at `baseLinkPaths`, or
  # on home-manager's dry run names each it would remove. It runs before the
  # entries: where file names ignore case, the old link of an entry renamed only in
  # case is the file the entry records at.
  sweepCommand =
    {
      root,
      baseLinkPaths,
      honourDryRun ? false,
    }:
    lib.concatStringsSep " " (
      [ "${lib.getExe config-graft-base} sweep --root ${root}" ]
      ++ map (path: "--keep ${lib.escapeShellArg path}") baseLinkPaths
    )
    + lib.optionalString honourDryRun " \${DRY_RUN+--dry-run}";
}
