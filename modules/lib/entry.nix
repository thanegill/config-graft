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
  # keeps it, a function is applied with `overrideAttrs`, a derivation replaces
  # it, and must be a reconciler for the entry's target). `option` and `name` say
  # which entry it is, and `target` the file, domain or tree. The result carries
  # the entry's `assertions` and `warnings`, which the module collects: a warning
  # for each phase in `safetyPhases` the `reconciler` option no longer runs.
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
      built = (platform.builder.override { config-graft = entry.package; }) (entryArgs // platform.args);
      reconciler =
        if entry.reconciler == null then
          built
        else if lib.isFunction entry.reconciler then
          built.overrideAttrs entry.reconciler
        else if entry.reconciler ? safetyPhases then
          entry.reconciler
        else
          throw ''
            ${id}.reconciler is `${lib.getName entry.reconciler}`, which is no
            config-graft reconciler. Build one with `config-graft.lib.mkReconciler`
            or a builder of `config-graft.lib.reconciler`, or give a function that
            changes the module's.
          '';
      # The lists that ran a phase of the module's reconciler and no longer do.
      droppedFrom =
        phase:
        builtins.filter (list: builtins.elem phase built.${list} && !builtins.elem phase reconciler.${list})
          [
            "phases"
            "exitHooks"
            "failureHooks"
          ];
    in
    lib.extendDerivation true {
      # Also for a finished derivation, which does not know it.
      inherit baseLinkPath;
      # Its format record's guards, then its options'.
      assertions =
        let
          context = { inherit id entry reconciler; };
        in
        format.assertions context
        ++ (import ./options.nix { inherit lib pkgs; }).entryAssertions context
        ++ lib.optional (entry.reconciler != null) {
          assertion = reconciler.target == target;
          message = ''
            ${id}.reconciler reconciles `${toString reconciler.target}`, but
            the entry's target is `${target}`. Build a finished one for that
            target, as written here, and leave `target` out of a function.
          '';
        };
      # A phase still runs its default when the override's text holds it, as
      # `old.graftPhase + ...` does.
      warnings = lib.optionals (entry.reconciler != null) (
        lib.concatLists (
          lib.mapAttrsToList (
            attr: rule:
            let
              phase = lib.removeSuffix "Phase" attr;
              dropped = droppedFrom phase;
            in
            if dropped != [ ] then
              [
                ''
                  ${id}.reconciler no longer runs ${
                    lib.concatMapStringsSep " or " (list: "`${phase}` in `${list}`") dropped
                  },
                  which ${rule}.
                  Make sure yours does too, or put it back.
                ''
              ]
            else
              lib.optional (!lib.hasInfix built.${attr} (reconciler.${attr} or "")) ''
                ${id}.reconciler replaces `${attr}`, whose default ${rule}.
                Make sure yours does too, or keep the default and add to it with
                `old.${attr}` or a hook.
              ''
          ) built.safetyPhases
        )
      );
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
