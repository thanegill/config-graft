# An entry's reconciler as the modules build it (`entryReconciler`), and the
# activation line that runs it (`activationLine`): where the modules meet the
# reconciler (`reconciler/`), whose attributes are its API. `entryArgs` maps
# the entry's options to its builder's arguments; the reconciler reads no
# option.
{ lib, pkgs }:
rec {
  # An entry's reconciler: one call of its builder, the platform's
  # (`platform.builder`) over its format record's (`builder`: a byte format's,
  # plist's `domain`, or `directoryFormat`'s), with the entry's `package` as its
  # config-graft (`.override`), given `entryArgs` and the platform's arguments
  # (`platform.args`), and the entry's own `reconciler` option on top (null
  # keeps it, a function is applied with `overrideAttrs`, a derivation replaces
  # it). `option` and `name` say which
  # entry it is, and `target` the file, domain or tree. The result carries the
  # entry's `assertions` and `warnings`, which the module collects: a warning for
  # each phase in `safetyPhases` the `reconciler` option no longer runs.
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
      # The entry's options as the builder's arguments: those every entry has,
      # then its format record's (`attributes`).
      entryArgs = {
        name = lib.strings.sanitizeDerivationName "config-graft-reconciler-${name}";
        inherit target baseKey;
        inherit (entry) whileRunning;
        configGraftArgs = entry.args;
        baseLinkPath = "managed-${format.name}/${baseKey}";
      }
      // format.attributes { inherit name entry; };
      built = (platform.builder.override { config-graft = entry.package; }) (entryArgs // platform.args);
      reconciler =
        if entry.reconciler == null then
          built
        else if lib.isFunction entry.reconciler then
          built.overrideAttrs entry.reconciler
        else
          entry.reconciler;
    in
    lib.extendDerivation true {
      # Its format record's guards, then its options'.
      assertions =
        let
          context = { inherit id entry reconciler; };
        in
        format.assertions context ++ (import ./options.nix { inherit lib pkgs; }).entryAssertions context;
      # A phase still runs its default when the override's text holds it, as
      # `old.graftPhase + ...` does.
      warnings = lib.optionals (entry.reconciler != null) (
        lib.concatLists (
          lib.mapAttrsToList (
            phase: rule:
            lib.optional (!lib.hasInfix built.${phase} (reconciler.${phase} or "")) ''
              ${id}.reconciler replaces `${phase}`, whose default ${rule}.
              Make sure yours does too, or keep the default and add to it with
              `old.${phase}` or a hook.
            ''
          ) built.safetyPhases
        )
      );
    } reconciler;

  # The activation snippet of an entry's reconciler: its `bin/reconcile`, given
  # the BASE the caller left in `_prev`, and `--dry-run` on a dry run:
  # home-manager's `DRY_RUN` (`honourDryRun`), or the system script's `_dryRun`
  # (`systemDryRun`, NixOS's dry-activate).
  activationLine =
    {
      reconciler,
      honourDryRun ? false,
      systemDryRun ? false,
    }:
    ''
      ${reconciler}/bin/reconcile "$_prev"${dryRunArgument { inherit honourDryRun systemDryRun; }}
    '';

  # The argument a program takes on a dry run, as `activationLine` describes.
  dryRunArgument =
    { honourDryRun, systemDryRun }:
    lib.optionalString honourDryRun " \${DRY_RUN+--dry-run}"
    + lib.optionalString systemDryRun " \${_dryRun:+--dry-run}";
}
