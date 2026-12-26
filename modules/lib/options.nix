# The options every entry has, as modules the platform modules import:
# `entryOptions` for a byte format, `directoryOptions` for a tree. Each declares
# its `managed*` option again with a submodule of its own, which merges with the
# platform's declaration and with its format record's options module
# (`formats/`, `optionsModule`), and each option adds its own flags to `args`
# beside its declaration, but `followSymlinks`, whose flag its format record
# adds. Every format is serialized by the `pkgs.formats` generator its format
# record names (`format.generator`); the entry's `format` option defaults to that
# generator. Beside them, the guards on these options.
{ lib, pkgs }:
let
  inherit ((import ../../lib { inherit lib; }).lists) heldFlags;

  # The type of `source`: a path literal, which interpolation copies into the store,
  # or a string already inside the store (a derivation, or a file within one). An
  # absolute string outside the store names a live file: BASE would link it, so it
  # would always equal DESIRED and nothing dropped would be pruned.
  sourceType = lib.types.nullOr (
    lib.types.either lib.types.pathInStore (lib.types.addCheck lib.types.path builtins.isPath)
    // {
      description = "path literal or path in the Nix store";
    }
  );

  # What real apps' bundle ids hold: a few have no dot (`TeXShop`), an underscore or
  # an inner space. Nothing in it can end or escape the AppleScript string it is put
  # in.
  bundleId = lib.types.strMatching "[A-Za-z0-9._-]+( +[A-Za-z0-9._-]+)*" // {
    description = "macOS bundle id, such as md.obsidian";
  };

  # `skipIfRunning`, `restartIfChanged` and `quitTimeout`, the same on every entry
  # type: what to do about an app that is running.
  runningAppOptions = {
    skipIfRunning = lib.mkOption {
      # Only a type may read `pkgs`: an option's name or existence that did would
      # recurse.
      type = lib.types.listOf (
        if pkgs.stdenv.hostPlatform.isDarwin then bundleId else lib.types.nonEmptyStr
      );
      default = [ ];
      example = [ "md.obsidian" ];
      description = ''
        Apps that make activation skip this entry, with a warning, while any of
        them is running, leaving it untouched: bundle ids on Darwin, process
        names on Linux. An app that rewrites its own configuration while it runs
        can lose a write it makes between config-graft's read and its write, and
        for a plist entry with `cfprefsdDomain` set that includes keys this entry
        does not manage, since {command}`defaults import` replaces the whole
        domain. This narrows the window rather than closing it: an app that starts
        after the check, or writes while the reconcile runs, can still race it.

        A skipped entry keeps its BASE, what it last applied, so the next
        activation that reconciles it, one made while the app is closed, still
        prunes what was dropped from its settings in the meantime.

        On Darwin, find an app's bundle id with
        {command}`osascript -e 'id of app "Obsidian"'`. Only the activating
        user's own session is seen, and for a system (nix-darwin) entry that of
        {option}`system.primaryUser`, which must be set. An id macOS does not
        know (misspelt, the app's name in its place, an app that is not
        installed, or a launchd service's label, which looks like one) gets a
        warning at activation and counts as not running.
        If there is no telling, as over ssh, where no app may be seen, the entry
        is skipped. A command-line program has no bundle id: look for it in
        {option}`preGraft` or a phase's hook.

        On Linux, each name is matched exactly, as {command}`pgrep -x` matches
        it, case included, against processes of every user, by the kernel's
        command name. That keeps only the first 15 bytes, so the name is cut the
        same way before matching; a program wrapped by `wrapProgram` runs as
        `.<name>-wrapped`, and many Electron apps from nixpkgs all run as
        `electron`. A name nothing ever runs as goes unnoticed, so find it with
        {command}`pgrep -l <part of it>` while the app runs. If
        {command}`pgrep` itself fails, the entry is skipped too; a non-ASCII name
        whose 15-byte cut splits a character may do that.
      '';
    };

    restartIfChanged = lib.mkOption {
      type = lib.types.listOf bundleId;
      default = [ ];
      example = [ "leits.MeetingBar" ];
      description = ''
        Bundle ids of apps to quit before this entry is reconciled and to
        relaunch afterwards, when the merge would change something (Darwin only;
        a build-time assertion rejects it on any other host). Checked after
        {option}`skipIfRunning`, which still skips without quitting anything.

        When the merge would change nothing, the apps are left running and
        nothing is written. Only what an app has saved is compared, so a change
        it has not saved yet is not seen until a later activation.

        Each listed app that is running is asked to quit through AppleScript
        ({command}`osascript`, `tell application id ... to quit`) and given
        {option}`quitTimeout` seconds to exit; it is never force-killed. If
        one does not exit in time, or the quit fails, the entry is skipped
        with a warning, as {option}`skipIfRunning` would, and every app the quit was
        sent to and that has exited is relaunched. One still running then
        (behind a save dialog, say) is left alone, and is not relaunched if it
        quits later. Otherwise the entry is reconciled and the apps that were
        running are relaunched in the background ({command}`open -g -b`), even
        when the reconcile fails.

        The first quit asks for the Automation permission: Darwin shows a
        prompt naming the app that runs the activation (your terminal, for
        example) and the app being quit. Until it is allowed under System
        Settings > Privacy & Security > Automation, the quit fails with error
        -1743 and the entry is skipped. An id macOS does not know is treated as in
        {option}`skipIfRunning`, and so is a running check that fails. A launchd
        service is not an app: restart one that only reads its settings in
        {option}`onChange`. In a system (nix-darwin) entry the app is quit and
        relaunched as {option}`system.primaryUser`, which must be set; a copy
        another logged-in user runs is not seen. A home-manager dry run only
        reports what it would quit, when the merge would change something.
      '';
    };

    quitTimeout = lib.mkOption {
      type = lib.types.ints.positive;
      default = 10;
      description = ''
        Seconds to wait for each app in {option}`restartIfChanged` to exit after
        being asked to quit, before giving up and skipping the entry.
      '';
    };
  };

  # `preGraft`, `postGraft` and `onChange`, the same on every entry type: the
  # hooks around the entry's merge, which `entryArgs` passes to its builder.
  hookOptions =
    let
      hookOption =
        example: when:
        lib.mkOption {
          type = lib.types.lines;
          default = "";
          inherit example;
          description = when + ''

            It runs on every merge, whether or not the merge changes anything, as
            the user the merge runs as: the activating user, or for a NixOS
            `"startPath"` entry its service's. An entry that is skipped does not
            run it. A dry run runs it, so put `run` in front of each command that
            changes something (`run systemctl reload app.service`): `run` only
            reports the command then. `$target` and the other variables it can
            read are listed in docs/reconciler.md, "The variables a phase reads".

            Name each tool by its store path (`''${lib.getExe pkgs.jq}`), since
            only coreutils and the entry's own tools are on `PATH`. A tool that is
            missing there is found out only when the shell runs.
          '';
        };
    in
    {
      preGraft =
        hookOption
          ''
            if [[ -e $target && ! -e $target.before-config-graft ]]; then
              run cp -- "$target" "$target.before-config-graft"
            fi
          ''
          ''
            Shell that runs just before this entry's merge. One that fails fails the
            entry, and nothing is merged. `exit 0` skips the entry instead: nothing
            is merged or recorded as applied, and the next run tries again. The apps
            in {option}`restartIfChanged` have quit by then, so put a check that
            skips such an entry in `preCheckTarget`, through {option}`reconciler`.
          '';

      postGraft =
        hookOption
          ''
            info "Merged $target"
          ''
          ''
            Shell that runs just after this entry's merge. One that fails fails the
            entry: the merge stays, but it is not recorded as applied, so the next one
            prunes against what was applied before. For a `cfprefsdDomain` entry it
            runs before the merged document is imported.
          '';

      onChange = lib.mkOption {
        type = lib.types.lines;
        default = "";
        example = "/usr/bin/killall Dock || true";
        description = ''
          Shell that runs once this entry's merge is done, only when it changed the
          target, as home-manager's `home.file.<name>.onChange` does for a file: a
          `cfprefsdDomain` is imported by then, and the merge is recorded as
          applied. If a step in between fails, it still runs, since the next merge
          would find nothing to change, and the entry fails with that first failure.
          A change is one of the document's values, or of a `managedDirectory`'s
          files and the attributes config-graft manages on them. An entry that is
          skipped, or whose merge fails, does not run it, and a dry run only says
          that it would.

          One that fails fails the entry, but it is not run again: the merge is
          already applied, so the next one changes nothing. On NixOS, a
          `"startPath"` entry's runs before the merge is recorded as applied and
          before the service starts, so one that fails keeps the service from
          starting, until the next start finds nothing to change.

          It runs in the merge's own shell, as the user the merge runs as, and
          reads the same variables as {option}`postGraft`. Name each tool by its
          path here too.
        '';
      };
    };

  # `reconciler`, the same on every entry type: a change to the derivation that
  # reconciles the entry, which `entryReconciler` applies. `types.uniq`, so a
  # second definition fails the build naming both files, since two overrides
  # would not compose.
  reconcilerOption = lib.mkOption {
    type = lib.types.uniq (lib.types.nullOr (lib.types.functionTo lib.types.attrs));
    default = null;
    example = lib.literalExpression ''
      _: {
        preCheckTarget = '''
          vault='''''${target%/.obsidian/*}
          if [[ ! -d $vault ]]; then
            warn "Leaving $target alone: there is no vault at $vault"
            exit 0
          fi
        ''';
      }
    '';
    description = ''
      A function that changes the derivation that reconciles this entry, for what
      no other option does: a check of your own, a hook of another phase, a
      changed phase. The activation runs its `bin/reconcile` (and, for a NixOS
      `"startPath"` entry, the service's `ExecStartPre`). The module builds it
      from the entry's other options: its attributes are the entry's under the
      options' names (`target`, `desired`, `skipIfRunning`, ...), but for
      {option}`args`, which is `configGraftArgs`, and its phases are the shell
      that runs, each between its `pre*` and `post*` hooks: `guardPhase` and the
      platform's other checks, then `checkTargetPhase`, `basePhase`,
      `graftPhase` (between {option}`preGraft` and {option}`postGraft`) and
      `recordPhase`, with what the entry's format, kind and platform add. A file
      entry's {option}`decode` and {option}`encode` are its `decodePhase` and
      `encodePhase`.

      `null` leaves it as it is. A function `old: { ... }` is applied to it with
      `overrideAttrs`, so it may change any attribute or phase, or add to a hook,
      but for `target`, `unit`, `startPath`, `baseKey`, `baseLinkPath` and
      `basePath`, which say where the entry lives: changing one fails the build.
      Only one definition is allowed. Replacing or removing a phase can turn off a
      safety step, and nothing warns; docs/reconciler.md says what each one
      protects.

      Its phases run in one bash under errexit, nounset and pipefail. The shell
      variables a phase can read, which set them and which are read-only, are
      listed in docs/reconciler.md, "The variables a phase reads".
    '';
  };

  # `args`, the same on every entry type: the flags every config-graft run of the
  # entry passes, to which each of the entry's other options adds its own.
  argsOption = lib.mkOption {
    type = lib.types.listOf lib.types.str;
    default = [ ];
    example = [ "--merge-key=name" ];
    description = ''
      Flags passed to every config-graft run of this entry, one argument per
      element, as its subcommand's {command}`--help` lists them.

      The entry's other options add theirs here as ordinary definitions, such
      as {option}`mergeKeys` one `--merge-key=` per spec and
      {option}`followSymlinks` `--follow-symlinks`, a plist entry's
      {option}`binary` `--plist-format binary`, an XML entry's
      {option}`lists`, and each list in its {option}`settings`, `--list=`, and
      a directory entry's {option}`manageRoot`, {option}`noOwner` and
      {option}`xattrs` theirs. A definition of your own is added to theirs, and
      `lib.mkForce` replaces them all. A `--keep` for each key
      {option}`settings` hands to the app (`{ _keep = true; }`) is passed
      beside this list, whatever it holds. The module passes `--base`,
      `--check`, `--diff`, `--no-prune` and `--stdout` itself where it needs
      them, and `--decode` and `--encode` for the {option}`decode` and
      {option}`encode` options, so an entry holding one fails the build, as does
      one holding `--help` or `--version`.
    '';
  };

  # A module declaring `<parent>.<optionName>` again, its entries taking the
  # submodule `module` too: how each piece of an entry's options (the shared
  # ones, a format record's own, NixOS's unit options) joins the platform's
  # declaration. Its attribute names come from the arguments alone, never from
  # `config` or `pkgs`.
  entryOptionsModule = parent: optionName: module: {
    options.${parent}.${optionName} = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule module);
    };
  };

  # The guards on these options, which an entry's reconciler carries after its
  # format record's (a directory entry has no `settings`):
  # `settings`/`source` are exclusive; `args` holds no flag the module or the
  # reconciler passes itself, nor one that stops config-graft before it
  # reconciles; `restartIfChanged` drives osascript and open,
  # which only Darwin has.
  entryAssertions =
    { id, entry, ... }:
    let
      quoted = lib.concatMapStringsSep ", " (flag: "`${flag}`");
      held = refused: heldFlags refused (entry.args or [ ]);
      moduleHeld = held [
        "--base"
        "--check"
        "--diff"
        "--no-prune"
        "--stdout"
      ];
      decodeEncodeHeld = held [
        "--decode"
        "--encode"
      ];
      exitHeld = held [
        "--help"
        "-h"
        "--version"
        "-V"
      ];
    in
    lib.optional (entry ? settings) {
      assertion = !(entry.settings != { } && entry.source != null);
      message = ''
        ${id} sets both `settings` and
        `source`; they are mutually exclusive; use one.
      '';
    }
    ++ [
      {
        assertion = decodeEncodeHeld == [ ];
        message = ''
          ${id}.args holds ${quoted decodeEncodeHeld}, which
          the module passes for the `decode` and `encode` options. Set those
          instead.
        '';
      }
      {
        assertion = moduleHeld == [ ];
        message = ''
          ${id}.args holds ${quoted moduleHeld}, which
          the module passes itself where it needs it. Remove it from `args`.
        '';
      }
      {
        assertion = exitHeld == [ ];
        message = ''
          ${id}.args holds ${quoted exitHeld}, which
          makes config-graft print and exit without reconciling. Remove it from
          `args`.
        '';
      }
    ]
    ++ lib.optionals (entry.restartIfChanged != [ ]) [
      {
        assertion = pkgs.stdenv.hostPlatform.isDarwin;
        message = ''
          ${id}.restartIfChanged is set, but
          quitting and relaunching an app uses osascript and open, which
          exist only on Darwin (this configuration targets
          ${pkgs.stdenv.hostPlatform.system}). Use skipIfRunning instead.
        '';
      }
    ];
in
{
  inherit
    entryAssertions
    entryOptionsModule
    ;

  # The options of one format's entries. Every option is the same on every
  # platform except `target` (relative vs absolute) and `package`'s default,
  # which the caller supplies; `parent` (`home` or `environment`) names that
  # default in the docs.
  # A system entry's `source` (`parent` `environment`) is any path: the system
  # module refuses one outside the store for an entry reconciled in activation,
  # and NixOS's `"startPath"` entries may name a runtime file. nixos.nix adds the
  # options of an entry tied to a systemd unit by declaring these options again
  # with a submodule of its own, which merges with this one.
  entryOptions =
    {
      parent,
      defaultPackage,
      format,
      targetOption,
    }:
    let
      inherit (lib) mkOption types literalExpression;
    in
    entryOptionsModule parent format.optionName (
      { name, config, ... }:
      {
        options = {
          target = targetOption;

          package = mkOption {
            type = types.package;
            default = defaultPackage;
            defaultText = literalExpression "config.${parent}.managed.package";
            description = ''
              The config-graft package used to reconcile this entry. Defaults to the
              module-level {option}`${parent}.managed.package` (itself defaulting to
              this flake's own build), which the activation script calls by store
              path, so no overlay or `PATH` entry is needed. On NixOS, changing
              it does not restart the service of an entry with
              `systemdService`, unless `mode` is `"startPath"`.
            '';
          };

          settings = mkOption {
            type = types.nullOr config.format.type;
            default = { };
            example = format.settingsExample;
            description = ''
              Freeform ${format.name} data reconciled into {option}`target`.

              `null` removes what this entry last applied: the entry stays
              declared and is reconciled against an empty document, so every key
              still holding the value the entry last applied is pruned, and the
              keys the app or user wrote stay. A target or domain that does not
              exist is left alone rather than created. An entry that is skipped
              or fails is tried again at the next activation, so remove it only
              once one has reconciled it.

              A key set to `{ _keep = true; value = ...; }` gets that value and
              is never pruned: removing it from here later leaves it in
              {option}`target`. `{ _keep = true; }`, with no `value`, hands the
              key to the app, which keeps whatever is there. `_keep` protects a
              key from being removed, not from being overwritten: with a value,
              the value is still written on every run. A marker inside a list, or
              inside another, fails the build. A key that really is named `_keep`
              cannot be set.

              Empty (`{}`, the default) with no {option}`source` makes the entry
              inactive: every key it last applied stays in {option}`target`,
              until settings set again prune it. Removing the entry instead
              forgets it, and those keys stay until removed by hand or by
              setting `null` first.
            ''
            + format.settingsNote or "";
          };

          source = mkOption {
            type = if parent == "environment" then types.nullOr types.path else sourceType;
            default = null;
            example = literalExpression "./managed.${format.fileExtension}";
            description = ''
              A pre-built ${format.name} file to reconcile into {option}`target`,
              as an alternative to {option}`settings`, for a DESIRED built some
              other way (another generator, a rendered template, a checked-in file,
              a derivation). Mutually exclusive with {option}`settings`; setting
              either one makes the entry active. To remove what a `source` entry
              applied, drop {option}`source` and set {option}`settings` to `null`.

              It must be a path literal (`./file`) or a path inside the Nix store.
              A string naming a path outside the store is refused, since BASE
              would then be the live file, which always equals DESIRED. A store
              symlink pointing out of the store, such as home-manager's
              `mkOutOfStoreSymlink` makes, has the same problem and is not caught.
            '';
          };

          format = mkOption {
            type = types.raw;
            default = pkgs.formats.${format.generator} { };
            defaultText = literalExpression "pkgs.formats.${format.generator} { }";
            description = ''
              A `pkgs.formats`-style generator (providing `type` and `generate`)
              used to build {option}`settings`. Override to use a validating format.
            '';
          };

          inherit (runningAppOptions) skipIfRunning restartIfChanged quitTimeout;

          inherit (hookOptions) preGraft postGraft onChange;

          decode = mkOption {
            type = types.nullOr types.str;
            default = null;
            example = literalExpression ''
              '''
                ''${lib.getExe pkgs.gzip} -dc "$in" >"$out"
              '''
            '';
            description = ''
              Shell that unwraps {option}`target` before it is merged, for a file
              the app wraps in something config-graft can't parse, such as
              compression, a banner or a version header. It reads the file's bytes
              from `$in` and writes the plain ${format.name} document to `$out`.
              docs/reconciler.md, "A file in a wrapper", lists what else it can
              read.

              It needs {option}`encode`, or the build fails, since a merge would
              replace the wrapped file with the plain document. It runs again on
              what {option}`encode` wrote, and the file is left as it is unless
              that gives back the merged document (`--no-encode-check` in
              {option}`args` turns that off). A `cfprefsdDomain` entry takes
              neither.

              Name each tool by its store path, as the example does. Only
              coreutils and the entry's own tools are on `PATH`, and a bare `gzip`
              does not fail the build: the merge fails when it runs, and leaves the
              file as it is.
            '';
          };

          encode = mkOption {
            type = types.nullOr types.str;
            default = null;
            example = literalExpression ''
              '''
                ''${lib.getExe pkgs.gzip} -cn "$in" >"$out"
              '''
            '';
            description = ''
              Shell that wraps the merged document again, the other half of
              {option}`decode`. It reads the document from `$in` and writes the
              bytes {option}`target` is to hold to `$out`; `$original` is the file
              as it was, for what {option}`decode` set aside, and empty when
              `$firstApply` is `1`. It runs only for a merge that changes the file.
              Name each tool by its store path, as for {option}`decode`.
            '';
          };

          reconciler = reconcilerOption;

          followSymlinks = mkOption {
            type = types.bool;
            default = false;
            description = ''
              When {option}`target` is a symlink, write the file it resolves to
              (`--follow-symlinks`). Without it, an activation that would change a
              symlinked {option}`target` fails rather than replacing the link with
              a regular file; one with nothing to change still succeeds. Set it for
              a target linked to a file kept elsewhere, such as a dotfiles checkout.
              A link into {file}`/nix/store` cannot be written through even with
              this set; a former `home.file` or `environment.etc` link is removed
              by activation before this entry runs. A `cfprefsdDomain` entry passes
              no `--follow-symlinks`.
            '';
          };

          mergeKeys = mkOption {
            type = types.listOf types.nonEmptyStr;
            default = [ ];
            example = [
              "name"
              "spec${format.pathSeparator}containers=name"
            ];
            description = ''
              Fields that identify the records of an array of objects, each passed
              as `--merge-key`, so a record whose other fields change is merged in
              place rather than kept beside DESIRED's copy. `FIELD` (or `f1,f2`,
              first present wins) applies to every such array; `PATH=FIELD` only
              to the array at `PATH`, its full path from the document root (or,
              inside a matched record, from that record) with segments joined by
              `${format.pathSeparator}`, each key written unquoted.${format.mergeKeysNote or ""}
            '';
          };

          args = argsOption;
        };

        # `followSymlinks`' flag is its format record's (`formats/`), since a
        # plist entry passes it only for a file.
        config = {
          target = lib.mkDefault name;
          # `=` keeps a spec that starts with `-` from reading as a flag of its own.
          args = map (spec: "--merge-key=${spec}") config.mergeKeys;
        };
      }
    );

  # Directory-format entry type. Unlike the byte formats there is no `settings`
  # (freeform data through a `pkgs.formats` generator): the DESIRED is a prebuilt
  # directory tree given as `source`, so the `directory` subcommand gets its own entry
  # type with the directory-specific reconcile flags. Every declared entry is
  # active (`source` is required), so there is no `settings != {}` liveness test.
  # The directory format record's options module adds `manageRoot`, `noOwner` and
  # `xattrs`.
  directoryOptions =
    {
      parent,
      defaultPackage,
      targetOption,
      sourceDescription,
    }:
    let
      inherit (lib) mkOption types literalExpression;
    in
    entryOptionsModule parent "managedDirectory" (
      { name, ... }:
      {
        options = {
          target = targetOption;

          package = mkOption {
            type = types.package;
            default = defaultPackage;
            defaultText = literalExpression "config.${parent}.managed.package";
            description = ''
              The config-graft package used to reconcile this entry. Defaults to the
              module-level {option}`${parent}.managed.package` (itself defaulting to
              this flake's own build), called by store path, so no overlay or `PATH`
              entry is needed.
            '';
          };

          source = mkOption {
            type = sourceType;
            example = literalExpression "./dotfiles";
            description = sourceDescription + ''

              It must be a path literal (`./dir`) or a path inside the Nix store.
              A string naming a path outside the store is refused, since BASE
              would then be the live file, which always equals DESIRED. A store
              symlink pointing out of the store, such as home-manager's
              `mkOutOfStoreSymlink` makes, has the same problem and is not caught.

              `null` removes what this entry last applied: the target is
              reconciled against an empty tree, so every file still matching what
              the entry last applied is pruned and the app's own files stay.
              {option}`manageRoot` is ignored then, so the target keeps its own
              attributes, and a target that does not exist is not created. An
              entry that is skipped or fails is tried again at the next
              activation, so remove it only once one has reconciled it. Removing
              the entry instead makes the module forget it, and its files stay.
            '';
          };

          inherit (runningAppOptions) skipIfRunning restartIfChanged quitTimeout;

          inherit (hookOptions) preGraft postGraft onChange;

          reconciler = reconcilerOption;

          args = argsOption;
        };

        config.target = lib.mkDefault name;
      }
    );
}
