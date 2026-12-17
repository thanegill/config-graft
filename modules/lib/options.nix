# The entry submodules every platform declares its `managed*` options with:
# `entryType` for a byte format, `directoryEntryType` for a tree. Every format is
# uniform, serialized by the `pkgs.formats` generator its descriptor names
# (`format.generator`; `format.name` is the format name, e.g. "json"); the entry's
# `format` option defaults to that generator.
let
  # The type of `source`: a path literal, which interpolation copies into the store,
  # or a string already inside the store (a derivation, or a file within one). An
  # absolute string outside the store names a live file: the system BASE would
  # link it, so BASE would always equal DESIRED and nothing dropped would be pruned.
  sourceType =
    lib:
    lib.types.nullOr (
      lib.types.either lib.types.pathInStore (lib.types.addCheck lib.types.path builtins.isPath)
      // {
        description = "path literal or path in the Nix store";
      }
    );

  # `whileRunning`, the same on every entry type.
  whileRunningOption =
    lib:
    lib.mkOption {
      default = { };
      description = ''
        What to do about an app that is running when this entry is reconciled. An
        app that rewrites its own configuration while it runs can lose a write it
        makes between config-graft's read and its write, and for a plist entry
        with `cfprefsdDomain` set that includes keys this entry does not manage,
        since {command}`defaults import` replaces the whole domain.

        This narrows the window rather than closing it: an app that starts after
        the check, or writes while the reconcile runs, can still race it.

        A skipped entry still advances BASE. When the activation warns and
        carries on -- a {option}`skip` match (or a failed {command}`pgrep`), a
        blocked {option}`restart`, or a failed or empty {command}`defaults
        export` -- the generation still records the entry's settings as the ones
        last applied. A key removed from the settings in that generation is then
        never pruned: it stays in the app's configuration until it is removed by
        hand. A failed graft or {command}`defaults import` fails the activation,
        which under home-manager and nix-darwin ends it before BASE moves, so the
        next activation retries against the old one -- on nix-darwin only until
        a reboot, since {command}`darwin-rebuild` has already pointed the system
        profile at the failed generation and boot re-links
        {file}`/run/current-system` to it. NixOS never ends early: it records a
        failed snippet and carries on, so there every skip and failure advances
        BASE. This is deliberate: BASE comes from the previous generation rather
        than from mutable state.
      '';
      type = lib.types.submodule {
        options.skip = lib.mkOption {
          type = lib.types.listOf lib.types.nonEmptyStr;
          default = [ ];
          example = [ "MeetingBar" ];
          description = ''
            Process names that make activation skip this entry, with a warning,
            while any of them is running, leaving it untouched.

            Each name is matched exactly, as {command}`pgrep -x` matches it,
            against processes of every user. On macOS that is the last component
            of the process's `argv[0]`, normally the executable's file name
            (`MeetingBar` for {file}`MeetingBar.app/Contents/MacOS/MeetingBar`),
            in full. On Linux it is the kernel's command name, which keeps only
            the first 15 bytes, so the name is cut the same way before matching;
            a program wrapped by `wrapProgram` runs as `.<name>-wrapped`. Find
            the name to use with {command}`pgrep -l <part of it>` (or
            {command}`ps -o comm=` on Linux). If {command}`pgrep` itself fails,
            the entry is skipped too; a non-ASCII name whose 15-byte cut splits a
            character may do that on Linux.
          '';
        };

        options.restart = lib.mkOption {
          type = lib.types.listOf (lib.types.strMatching "[A-Za-z0-9.-]+");
          default = [ ];
          example = [ "com.leits.MeetingBar" ];
          description = ''
            Bundle ids of apps to quit before this entry is reconciled and to
            relaunch afterwards (macOS only; a build-time assertion rejects it
            on any other host). Checked after {option}`skip`, which still skips
            without quitting anything.

            Each listed app that is running is asked to quit with an Apple Event
            ({command}`osascript`, `tell application id ... to quit`) and given
            {option}`quitTimeout` seconds to exit; it is never force-killed. If
            one does not exit in time, or the quit fails, the entry is skipped
            with a warning, as {option}`skip` would, and every app the quit was
            sent to and that has exited is relaunched. One still running then
            (behind a save dialog, say) is left alone, and is not relaunched if it
            quits later. Otherwise the entry is reconciled and the apps that were
            running are relaunched in the background ({command}`open -g -b`), even
            when the reconcile fails.

            The first quit asks for the Automation permission: macOS shows a
            prompt naming the app that runs the activation (your terminal, for
            example) and the app being quit. Until it is allowed under System
            Settings > Privacy & Security > Automation, the quit fails with error
            -1743 and the entry is skipped. A listed app that is not installed
            counts as not running; any other failure of the running check skips
            the entry. In a system (nix-darwin) entry the app is quit and
            relaunched as {option}`system.primaryUser`, which must be set; a copy
            another logged-in user runs is not seen. A home-manager dry run only
            reports what it would quit.
          '';
        };

        options.quitTimeout = lib.mkOption {
          type = lib.types.ints.positive;
          default = 10;
          description = ''
            Seconds to wait for each app in {option}`restart` to exit after
            being asked to quit, before giving up and skipping the entry.
          '';
        };
      };
    };
in
{
  # The `attrsOf submodule` type for one format's entries. Every option is the same
  # on every platform except `target` (relative vs absolute), the `cfprefsdDomain`
  # description (per-user vs system) and `package`'s default, which the caller
  # supplies; `parent` (`home` or `environment`) names that default in the docs.
  # `unitScoped` (NixOS) adds the options of an entry tied to a systemd unit
  # (`systemdService`, `mode`, `createIfMissing`, `basePath`, `unprunedSettings`),
  # and widens `source` to a runtime path, which the system module allows only for
  # an entry merged in the unit's start path (`mkStartPathArgs`).
  entryType =
    {
      lib,
      pkgs,
      parent,
      defaultPackage,
      format,
      targetOption,
      cfprefsdDescription,
      unitScoped ? false,
    }:
    let
      inherit (lib) mkOption types literalExpression;
    in
    types.attrsOf (
      types.submodule (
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
                path, so no overlay or `PATH` entry is needed.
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
                still holding the value the previous generation applied is pruned,
                and the keys the app or user wrote stay. A target or domain that
                does not exist is left alone rather than created. On the first
                generation that declares the entry there is nothing to remove from,
                so nothing is. If the entry is skipped or fails in that generation,
                the next one has nothing left to remove from: restore the previous
                value and set `null` again.

                Empty (`{}`, the default) with no {option}`source` makes the entry
                inactive, and so does removing it: the module forgets it, and every
                key it last applied stays in {option}`target` until removed by hand
                or by setting `null` first.
              '';
            };

            source = mkOption {
              type = if unitScoped then types.nullOr types.path else sourceType lib;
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
                A string naming a path outside the store is refused, since BASE and
                DESIRED would then not come from one build. A store symlink pointing
                out of the store, such as home-manager's `mkOutOfStoreSymlink` makes,
                has the same problem and is not caught.
              ''
              + lib.optionalString unitScoped ''

                An entry with {option}`systemdService` set and {option}`mode`
                `"startPath"` may name an absolute path outside the store instead,
                such as a rendered sops-nix template. The file reaches the unit as
                a credential, so one only root can read works for any unit user,
                and its BASE is kept at {option}`basePath`. A change to such a
                file restarts nothing by itself; have its producer restart the
                unit (sops-nix's `restartUnits`).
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

            whileRunning = whileRunningOption lib;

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
                by activation before this entry runs.
                Ignored when the entry reconciles through `cfprefsdDomain`.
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
                `${format.pathSeparator}`, each key written unquoted.${
                  lib.optionalString (format.name == "plist") " A `cfprefsdDomain` entry passes them too."
                }
              '';
            };

            preGraft = mkOption {
              type = types.nullOr types.lines;
              default = null;
              example = literalExpression ''
                '''
                  tail -n +2 "$original" > "$decoded"
                '''
              '';
              description = ''
                Shell commands, run under `set -euo pipefail`, that turn the target's
                bytes into the ${format.name} document to merge into, for an app that
                wraps its configuration in something config-graft cannot parse (a
                version header, a banner, a second document). They read
                `$original`, a private copy of the target as read, and write
                `$decoded`. `$target` names the file itself, to read only, and `$out`
                is {option}`postGraft`'s. Without it, `$decoded` is a copy of
                `$original`. Name each tool by its store path
                (`''${pkgs.jq}/bin/jq`; coreutils is on `PATH`); the commands are
                shellchecked at build time. A blank string is the same as `null`.

                It is skipped on a first apply, when the target is missing or holds
                only whitespace. A non-zero exit, or an empty `$decoded` for a
                target that holds something, fails the merge and leaves the target
                untouched. It runs as the merge does, with its environment and
                working directory; in activation on NixOS and nix-darwin that is
                root, with the work files in a private directory inside the target's
                directory, where a user who can write that directory can redirect
                root's writes through a symlink, so an entry in an app-owned
                directory belongs in its unit's start path where it has one (NixOS),
                and otherwise in the owning user's home-manager.${
                  lib.optionalString (format.name == "plist") " Not for a `cfprefsdDomain` entry, which has no file."
                }
              '';
            };

            postGraft = mkOption {
              type = types.nullOr types.lines;
              default = null;
              example = literalExpression ''
                '''
                  { head -n 1 "$original"; cat "$decoded"; } > "$out"
                '''
              '';
              description = ''
                Shell commands, as for {option}`preGraft`, that turn the merged
                `$decoded` back into the bytes to write, `$out`, reading `$original`
                to put back what {option}`preGraft` set aside. Without it, `$out` is
                `$decoded`. Either hook may be set alone.

                It runs only when the merge changed the document, and on a first
                apply too, with `$original` empty (or the target's whitespace), so
                it decides what a new file looks like. `$out` replaces the target
                atomically, with the target's mode (and owner, as root), unless the
                target changed while the merge ran, which fails the merge and keeps
                the app's write; so does a non-zero exit, an empty `$out` for a
                document that holds something, or, as root, an owner that can't be
                kept.
              '';
            };

            postGenerate = mkOption {
              type = types.nullOr types.lines;
              default = null;
              example = literalExpression ''
                '''
                  ''${pkgs.gnused}/bin/sed -i 's/@PORT@/8080/' "$out"
                '''
              '';
              description = ''
                Shell commands that edit DESIRED in place at build time, after it is
                generated from {option}`settings` (and the binary conversion, for a
                `binary` plist) or copied from a {option}`source` in the store: `$out`
                is a writable copy of the file, as in a derivation's `postInstall`.
                They run under `set -euo pipefail` and are shellchecked; name each
                tool by its store path. The DESIRED of `unprunedSettings` gets them
                too, and `settings = null`'s empty document does not. A
                {option}`source` outside the store is refused with them, since the
                build cannot read it. A blank string is the same as `null`.
              '';
            };
          }
          // lib.optionalAttrs unitScoped {
            systemdService = mkOption {
              type = types.nullOr types.str;
              default = null;
              example = "home-assistant";
              description = ''
                The systemd service that owns {option}`target`, without
                `.service`, for an app that keeps its configuration in memory and
                rewrites the whole file. The entry is then merged only while that
                unit is stopped, where {option}`mode` says, and a change to a
                DESIRED in the store restarts the unit, through a systemd drop-in
                ({file}`<name>.service.d/zz-config-graft.conf`) the module adds.
                A missing target is left for the app to create unless
                {option}`createIfMissing` is set, and {option}`whileRunning` does
                not apply. A name NixOS does not define gets a drop-in for no
                service, and the build warns. See the module docs for what moving
                an entry into or out of `"startPath"`, `reloadIfChanged`,
                `PermissionsStartOnly` or a change of static `User=` does.
              '';
            };

            mode = mkOption {
              type = types.enum [
                "activation"
                "startPath"
              ];
              default = "activation";
              example = "startPath";
              description = ''
                Where an entry with {option}`systemdService` is merged. Ignored
                without {option}`systemdService`, and `"startPath"` without it
                fails the build.

                - `"activation"`: during system activation, as root, with BASE
                  kept in the generation. switch-to-configuration stops a unit
                  whose DESIRED changed before activation and starts it after, so
                  the unit must keep `stopIfChanged` and `restartIfChanged` true
                  and `reloadIfChanged` false (asserted).
                  While the unit is running, on a switch that changed nothing for
                  it, the entry is left alone; a boot merges it before the unit
                  starts. A unit with `DynamicUser`, or a {option}`target` under
                  the unit's `StateDirectory`, `RuntimeDirectory`,
                  `CacheDirectory` or `LogsDirectory`, fails the build: systemd
                  sets those up for the unit at its start.
                - `"startPath"`: at every start of the unit. An `ExecStartPre`,
                  after the unit's own `preStart`, runs config-graft as the unit's
                  user, with DESIRED from `LoadCredential` and {option}`basePath`
                  as BASE, which it replaces only after a merge succeeds. A failed
                  merge fails the start. A {option}`source` outside the store
                  needs this mode.
              '';
            };

            createIfMissing = mkOption {
              type = types.bool;
              default = config.systemdService == null;
              defaultText = literalExpression "systemdService == null";
              description = ''
                Whether a missing or empty {option}`target` is created from
                DESIRED. When false the merge is skipped, with a log line, and the
                app creates the file: an entry with {option}`systemdService`
                merges at the next start of the unit (`"startPath"`), or at the
                next activation that finds the unit stopped (`"activation"`: a
                switch that changes the entry's DESIRED, or a boot); an entry
                without it, at the next activation. Use it for a file only the app
                may create, such as Home Assistant's {file}`.storage` files. In
                `"activation"` a file created here is created by root.
              '';
            };

            basePath = mkOption {
              type = types.str;
              default = "${dirOf config.target}/.${baseNameOf config.target}.config-graft-base";
              defaultText = literalExpression ''"''${dirOf target}/.''${baseNameOf target}.config-graft-base"'';
              description = ''
                For an entry merged in its {option}`systemdService`'s start path
                ({option}`mode` `"startPath"`), where the last applied DESIRED is
                kept: the BASE the next start prunes against, written (mode 0600,
                as the unit's user) only after a merge succeeds. It holds what
                DESIRED held, secrets from a runtime {option}`source` included, so
                keep it beside {option}`target`, which holds them too. An entry
                merged in activation reads it as well: once the entry has left
                `"startPath"`, the next activation takes it as BASE and deletes
                it after that merge succeeds. Removing the entry leaves it there,
                to delete by hand.
              '';
            };

            unprunedSettings = mkOption {
              type = config.format.type;
              default = { };
              example = {
                providers."spotify--abc" = {
                  domain = "spotify";
                  instance_id = "spotify--abc";
                };
              };
              description = ''
                With {option}`systemdService` set, ${format.name} data written at
                every merge but never recorded in BASE, so it is never pruned:
                dropping a key here leaves it in {option}`target` as last written.
                For keys an app cannot load a record without, such as the identity
                fields of a provider entry, which a prune of the record's other
                fields must not take with them. Dropping the whole record from both
                this and {option}`settings` leaves it holding these keys alone, so
                the app then sees it with its defaults.

                It is merged second, after {option}`settings` or
                {option}`source`, with `--no-prune` and no BASE. A key must not
                appear in both; an assertion refuses one that does in
                {option}`settings` (a runtime {option}`source` is not checked,
                and there this value wins at every start).
              '';
            };
          }
          // lib.optionalAttrs (format.name == "plist") {
            # `defaults`/`cfprefsd` are macOS-only; `mkEntryAssertions` guards a
            # Darwin host when this is set.
            cfprefsdDomain = mkOption {
              type = types.nullOr types.str;
              default = null;
              example = "com.example.app";
              description = cfprefsdDescription;
            };

            binary = mkOption {
              type = types.bool;
              default = config.cfprefsdDomain != null;
              defaultText = literalExpression "config.cfprefsdDomain != null";
              description = ''
                Generate the plist DESIRED as a binary plist and force the write
                with `--plist-format binary`, so values XML cannot represent
                (characters XML 1.0 forbids, e.g. the ESC 0x1B separators in
                `NSUserKeyEquivalents`) round-trip. When generated from
                {option}`settings` this runs the entry's {option}`format` generator
                and converts its output with `pkgs.libplist` at build time, so a
                {option}`format` override still applies; with {option}`source` it
                only forces the binary write.

                A file entry rarely needs it: at `false` the DESIRED is XML but the
                *write* follows whatever encoding the target already has, so a
                binary target (which is what macOS stores) stays binary and keeps
                its own dates and bytes intact. Set it when {option}`settings`
                themselves hold a character XML cannot carry, which an XML DESIRED
                could not express -- a build-time assertion says so.

                Defaults to `true` for a {option}`cfprefsdDomain` entry, whose whole
                round-trip is binary anyway ({command}`defaults export` produces a
                binary plist and {command}`defaults import` reads one back), so
                nothing a domain holds is squeezed through XML. Setting it to
                `false` builds that entry's DESIRED as XML again, which is fine for
                ordinary values but cannot carry a character XML 1.0 forbids -- the
                write to cfprefsd stays binary either way, so `false` narrows what
                the DESIRED can express without widening anything.
              '';
            };
          };

          config.target = lib.mkDefault name;
        }
      )
    );

  # Directory-format entry type. Unlike the byte formats there is no `settings`
  # (freeform data through a `pkgs.formats` generator): the DESIRED is a prebuilt
  # directory tree given as `source`, so the `directory` subcommand gets its own entry
  # type with the directory-specific reconcile flags. Every declared entry is
  # active (`source` is required), so there is no `settings != {}` liveness test.
  # The caller supplies `noOwner`'s default, since only it knows whether its
  # activation runs as root.
  directoryEntryType =
    {
      lib,
      pkgs,
      parent,
      defaultPackage,
      targetOption,
      sourceDescription,
      noOwnerDefault,
    }:
    let
      inherit (lib) mkOption types literalExpression;
    in
    types.attrsOf (
      types.submodule (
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
              type = sourceType lib;
              example = literalExpression "./dotfiles";
              description = sourceDescription + ''

                It must be a path literal (`./dir`) or a path inside the Nix store.
                A string naming a path outside the store is refused, since BASE and
                DESIRED would then not come from one build. A store symlink pointing
                out of the store, such as home-manager's `mkOutOfStoreSymlink` makes,
                has the same problem and is not caught.

                `null` removes what this entry last applied: the target is
                reconciled against an empty tree, so every file still matching what
                the previous generation applied is pruned and the app's own files
                stay. {option}`manageRoot` is ignored then, so the target keeps its
                own attributes, and a target that does not exist is not created. On
                the first generation that declares the entry there is nothing to
                remove from, so nothing is, and if the entry is skipped or fails in
                that generation, the next one has nothing left to remove from either:
                restore the previous {option}`source` and set `null` again. Removing
                the entry instead makes the module forget it, and its files stay.
              '';
            };

            postGenerate = mkOption {
              type = types.nullOr types.lines;
              default = null;
              example = literalExpression ''
                '''
                  rm -r "$out/cache"
                '''
              '';
              description = ''
                Shell commands that edit DESIRED in place at build time: `$out` is a
                writable copy of {option}`source`'s tree, with its files' modes, as
                in a derivation's `postInstall`. They run under `set -euo pipefail`
                and are shellchecked; name each tool by its store path. A `null`
                {option}`source`'s empty tree does not get them. A blank string is
                the same as `null`.
              '';
            };

            manageRoot = mkOption {
              type = types.bool;
              default = false;
              description = ''
                Also reconcile {option}`target`'s own directory attributes
                (mode/owner/xattrs), not just its contents (`--manage-root`).
              '';
            };

            noOwner = mkOption {
              type = types.bool;
              default = noOwnerDefault;
              description = ''
                Don't reconcile file/directory ownership, uid/gid (`--no-owner`). A
                store-built {option}`source` is owned by root, which a non-root
                activation can't chown to, so this defaults to `true` under
                home-manager and to `false` under NixOS and nix-darwin, which
                activate as root.
              '';
            };

            xattrs = mkOption {
              type = types.enum [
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

            whileRunning = whileRunningOption lib;
          };

          config.target = lib.mkDefault name;
        }
      )
    );
}
