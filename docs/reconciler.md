# The reconciler

config-graft comes in three parts. The binary reconciles one file or tree when it is run. The reconciler, in [`reconciler/`](../reconciler), is a program built for one target that runs the binary at the right moment: it checks the target, chooses BASE, grafts, and cleans up, as shell phases of a derivation. The Nix modules ([nix-modules.md](nix-modules.md)) are the declarative interface: they map each entry's options to a reconciler's attributes, and keep BASE, wire activation, and add the systemd drop-ins and seeds.

The reconciler reads no module option: its attributes are its interface. The flake exports it without the modules, as `config-graft.lib.reconciler pkgs` (its builders, below, and `mkReconciler`) and as `config-graft.lib.mkReconciler pkgs { ... }`.

## How it is built

It is built as nixpkgs builds a Python package: by builders, each made with `lib.extendMkDerivation` over the one below, as `buildPythonPackage` is over `stdenv.mkDerivation`. Each adds what its level needs (its `extendDrvArgs`) to the arguments it is called with, and calls the one below:

- `mkBaseReconciler`, built with `pkgs.callPackage`, holds only what every entry has;
- a format's over it: `mkFileReconciler`, `mkCfprefsdReconciler`, `mkDirectoryReconciler`;
- a platform's over a format's: `withLinux` (the 15-byte process name cut) and `withDarwin` (Apple's `/usr/bin/pgrep` and `/usr/bin/defaults` on PATH, and `whileRunning.restart`, acting as `asUser`) each take a format's builder and return one, and `withHomeManager` (its dry run) and `withNixosDryActivate` (NixOS's dry-activate) each take a platform's;
- on NixOS, `mkSystemdReconciler`, over Linux's file builder (the service and `basePath` handling), and `mkStartPathReconciler` over that, for a `"startPath"` entry.

A level's parameters are its builder's arguments (`asUser`, `unit`, `basePath`, ...), and they stay attributes, which the build reads back, so an `overrideAttrs` keeps the drop-in, the programs and the phases in step. Only the arguments no phase reads are not attributes: NixOS's `systemd`, `escapeSystemdExecArgs` and `seedRoot`, and the start path's seed script. A builder's own value for an attribute is a default the arguments replace, but for a list or set it adds to (`runtimeInputs`, the phase slots, `readonlyAttributes`, `safetyPhases`, `passthru`), where the builder below comes first. The modules build an entry's reconciler with one call of its builder, then apply your `reconciler`.

A reconciler takes three overrides, as a Python package does:

```nix
let
  inherit (config-graft.lib.reconciler pkgs) mkSystemdReconciler;
  app = mkSystemdReconciler {
    systemd = pkgs.systemd;
    escapeSystemdExecArgs = lib.escapeShellArgs;
    seedRoot = "/run/config-graft/seeds";
    unit = "app";
    credentialId = "config-graft-json-app";
    format = "json";
    target = "/var/lib/app/settings.json";
    desired = ./settings.json;
  };
in
{
  # The base's inputs: this flake's packages it runs.
  withPackage = app.override { config-graft = myConfigGraft; };
  # The builder's own arguments, the build-only ones included; the builder runs
  # again, before any `overrideAttrs`.
  elsewhere = app.overrideReconcilerAttrs { seedRoot = "/run/app-seeds"; };
  # Its attributes and phases, as an entry's `reconciler` option does.
  louder = app.overrideAttrs (old: { postGraft = old.postGraft + "info done\n"; });
}
```

Each attribute, phase and tool is set by the latest builder that has what it needs.

Its programs, `bin/reconcile` and, when their phases are set, `bin/decode`, `bin/encode` and `bin/activate`, are each a `writeShellApplication` built from its attributes, so an override reaches them. A phase calls its tools by name (`config-graft`, `config-graft-while-running`, `defaults`, `systemctl`, `pgrep`, ...). config-graft (the entry's `package`) and the packaged guard are the reconciler's callPackage inputs, which `.override` swaps. The platform's own tools are on `runtimeInputs`, put there by its extensions: `pgrep` (procps, or a wrapper of `/usr/bin/pgrep` on Darwin), `systemctl` (NixOS), `defaults` (a wrapper of `/usr/bin/defaults` on Darwin) and, for a `"startPath"` entry, `config-graft-start-path-seed`. An override can change them, and adds its own there, such as `gzip`.

## Attributes

Its attributes:

- `format`: `json`, `yaml`, `toml`, `plist` or `directory`.
- `target`: the file, the preference domain as `defaults` addresses it, or the directory.
- `desired`: DESIRED's path, which the phases read as `$desired`. The reconciler links it as `share/desired`, which the generation's BASE links to. So BASE's store path changes whenever the reconciler changes, with the same contents, which leaves pruning unaffected. A NixOS start-path runtime `source` is linked, never copied, and a start-path run reads DESIRED from the service's credential `credentialId`.
- `active`, `baseKey` and `baseLinkPath`: whether the entry does anything, and the key and path its BASE is kept under in the generation, which the module reads back; a `cfprefsdDomain` entry's also has `isDomain`.
- `configGraftArgs`: the flags every graft passes: the entry's `args` ([Flags: `args`](nix-modules.md#flags-args)). It is the one attribute not named after its option, since a derivation's `args` are its builder's.
- `runtimeInputs`: packages whose `bin` is put on `PATH` for every phase, after the inputs: the platform's `pgrep`, `systemctl`, `defaults` and seed script, and whatever an override adds.
- `createIfMissing` (a file or domain entry): whether a missing or empty target is created; off with `settings = null`, or on NixOS `createIfMissing = false`. A directory entry has `removing` instead (`source = null`).
- `decodeEncodeFlags` (a file entry): the `--decode` and `--encode` its grafts pass ([below](#a-file-in-a-wrapper-decodephase-and-encodephase)).
- `phases`, with its slots `prePhases`, `preGraftPhases` and `postGraftPhases`, `exitHooks`, `failureHooks` and `activatePhases`: the phases `bin/reconcile`, its exit trap and `bin/activate` run, below.
- `readonlyAttributes` and `safetyPhases`: the attributes no phase may change, and the phases whose replacement warns, below.
- `whileRunning`: the option itself, `{ skip, restart, quitTimeout }` (`restart` and `quitTimeout` only matter on Darwin). The phases see `skip` as `$whileRunningSkip`; on Darwin also `restart` as `$whileRunningRestart` and `$quitTimeout`, with nix-darwin's `asUser`, who a restart acts as. On Linux, `pgrepNameLimit` cuts a process name to the 15 bytes its pgrep matches.
- `cfprefsdDomain` (a `cfprefsdDomain` entry): the domain.
- On NixOS, for a file entry: `unit`, which leaves an `"activation"` entry alone while its service runs; `unprunedDesired`, `unprunedSettings`' DESIRED or null, linked as `share/unpruned-desired` and read as `$unprunedDesired`; `basePath`, `credentialId` and `seed`, a start-path entry's BASE, which it leaves behind when it moves to `"activation"`, and the copy an entry moving into `"startPath"` starts from; and `startPath`, set on a `"startPath"` entry.

## Phases

Its phases, each a string of shell between its `pre*` and `post*` hook (`preGuard`, `guardPhase`, `postGuard`, and so on). An attribute is a phase by stdenv's naming: `<name>Phase`, with `pre<Name>` and `post<Name>`.

The order comes from slots, as in stdenv's `genericBuild`. `phases` names what `bin/reconcile` runs, in order: by default the main sequence `guard`, `checkTarget`, `graft`, with `prePhases` before it, `preGraftPhases` just before `graft` and `postGraftPhases` after it. Each extension appends its own phases to a slot:

- home-manager and a start path append `setup` to `prePhases`;
- NixOS appends `base` to `preGraftPhases`, and `graftUnpruned` and `cleanup` to `postGraftPhases`;
- a domain appends `cleanup` to `postGraftPhases`;
- a start path takes `guard` out of `phases`, and appends `seed` to `activatePhases`, what `bin/activate` runs.

A phase appended twice runs once, at its last place. To skip a phase, take it out of its slot or of `phases`: there is no `dont<Phase>` flag. To add one, append it to a slot and define it; its hooks run only with it.

Unlike stdenv, the driver runs each phase's `pre*` and `post*` hooks around it, so a phase never calls `runHook`, and replacing a phase keeps its hooks.

When the run ends, its exit trap runs `exitHooks` after a run that succeeded and `failureHooks` after one that failed, as stdenv's `exitHandler` does, each a list of phases run with their hooks (stdenv's are commands). A failed run keeps its own exit status whatever its failure hooks do; after a run that succeeded, the exit hooks' status becomes the run's. Darwin's `release` is in both, so the apps `guardPhase` quit are relaunched however the run ends; it is listed twice, rather than in a third "always" list, to keep to stdenv's two.

With `CONFIG_GRAFT_DEBUG` set to anything but empty in its environment, `bin/reconcile` and `bin/activate` print `config-graft: running <phase>` before each phase.

One bash runs them all under errexit, nounset and pipefail, so a phase sees what an earlier one set, and the first failure ends the run and fails the entry. Every phase sees the attributes, `$base` (the BASE `basePhase` chose), `$dryRun` (set on a dry run), and the helpers `info`, `warn` and `run`, which on a dry run hands a command to `dryRunReport` instead of running it. The base has only that mechanism; how a dry run starts and what it says is a platform's. home-manager's (`homeManagerDryRun`, in `setupPhase`) prints each command, as home-manager's own `run` does; NixOS's (`nixosDryActivate`, in `dryActivatePhase`) redefines `dryRunReport` to say `config-graft: would run ...`, in the words NixOS's own dry activation uses. Once the `prePhases` have run, the attributes in `readonlyAttributes` (`target`, `format`, `desired`, `configGraftArgs` and the `whileRunning` arrays) are read-only, so a hook that sets one fails the run; `base` stays writable. A temporary file a phase adds to the `tempFiles` array is removed when the run ends. [The variables a phase reads](#the-variables-a-phase-reads) lists every variable.

- `dryActivatePhase` (NixOS): `nixos-rebuild dry-activate`: on `--dry-run`, sets `dryRun` and the "would run" report. It is first in `bin/reconcile` and, for a start path, in `bin/activate`, whose `seedPhase` reports its refresh then.
- `setupPhase`: what the run needs before anything else: home-manager's dry run, or a start-path entry's credentials.
- `guardPhase`: `whileRunning`: skip the entry while a listed process runs, then, on Darwin, quit the listed apps. `exit 0` from any phase skips the entry.
- `checkTargetPhase`: whether to reconcile at all. A file entry is left alone while its NixOS `unit` runs, and a missing or empty target without `createIfMissing`. A domain entry exports the domain here, and is skipped when the export fails or writes nothing; a directory entry that is `removing` is left alone when the target is not a directory.
- `basePhase`: which BASE: on NixOS, a leftover `basePath` that is a regular file and not a symlink, then the generation's, then the seed. A start-path entry's is `basePath`, else the seed.
- `graftPhase`: the graft into the target (for a domain, into the export).
- `graftUnprunedPhase` (NixOS): the `unprunedSettings` graft, with `--no-prune` and no BASE.
- `cleanupPhase`: what follows grafts that succeeded: deleting a leftover `basePath`, replacing a start-path entry's `basePath` with DESIRED, or a domain's `defaults import`.
- `releasePhase` (Darwin): relaunching the apps `guardPhase` quit, from `exitHooks` and `failureHooks`, so when the run ends, after a failure too.

A start-path entry's builder drops the `guard` phase, and gives it a `setupPhase` that reads DESIRED and the seed from the service's credentials under umask 0077, so the files it creates are private, a `basePhase`, `checkTargetPhase` (`createIfMissing` alone) and `cleanupPhase` of its own, and a `seedPhase`, built into `bin/activate`, which activation runs to keep the previous generation's BASE as the seed while `basePath` is missing. On NixOS a reconciler tied to a service also holds that service's drop-in, `<service>.service.d/zz-config-graft-<format>-<BASE key>.conf`, which names its `bin/reconcile` program, whose store path names everything the merge reads, so any change to the entry restarts the service, and for a `"startPath"` entry adds its `ExecStartPre=` and credentials. systemd reads a service's drop-ins in file-name order, so its `"startPath"` entries merge in the order of their format, then their name.

## The variables a phase reads

Every phase runs in one bash under errexit, nounset and pipefail. These are the shell variables it can read, by what sets them. A variable marked read-only is in `readonlyAttributes`: once `setupPhase` has run, a phase or hook that assigns it fails the run.

| Variable | Set by | Read-only | What it holds |
|---|---|---|---|
| `format` | the base | yes | the config-graft subcommand: `json`, `yaml`, `toml`, `plist` or `directory` |
| `target` | the base | yes | the file, the preference domain as `defaults` addresses it, or the directory |
| `desired` | the base | yes | DESIRED's path (a start path's, its credential) |
| `configGraftArgs` | the base | yes | an array of the flags every graft passes: the entry's `args` |
| `whileRunningSkip` | the base | yes | an array of `whileRunning.skip` |
| `base` | the run | no | the BASE `basePhase` chose; before it, the generation's, or empty |
| `dryRun` | the run | no | `1` on a dry run (home-manager's, or NixOS's dry-activate), when `run` reports each command instead of running it |
| `tempFiles` | the run | no | an array of files removed when the run ends |
| `CONFIG_GRAFT_DEBUG` | your environment | no | set to anything but empty, each program prints `config-graft: running <phase>` before each phase |
| `createIfMissing` | `fileFormat`, `cfprefsdExportImport` | no | `1` when a missing or empty target (or a domain that does not exist) is created, empty when it is left alone |
| `decodeEncodeFlags` | `fileFormat` | no | an array of `--decode` and `--encode`, each with its program, for the phases that are set |
| `cfprefsdDomain` | `cfprefsdExportImport` | no | the entry's `cfprefsdDomain` |
| `scratch` | `cfprefsdExportImport` | no | the export `checkTargetPhase` wrote, which the graft writes and `cleanupPhase` imports |
| `removing` | `directoryTree` | no | `1` when `source = null` removes what was applied |
| `pgrepNameLimit` | `procpsPgrep` (Linux) | no | the bytes of a process name pgrep matches, `15` |
| `whileRunningRestart` | `whileRunningRestart` (Darwin) | yes | an array of `whileRunning.restart` |
| `quitTimeout` | `whileRunningRestart` (Darwin) | no | `whileRunning.quitTimeout` |
| `asUser` | `whileRunningRestart` (nix-darwin) | no | the user a restart quits and relaunches an app as |
| `quitList` | `whileRunningRestart` (Darwin) | no | the file listing the apps `guardPhase` quit |
| `unit` | `systemdActivation` (NixOS) | no | the entry's `systemdService` |
| `basePath` | `systemdActivation` (NixOS) | no | the entry's `basePath` |
| `credentialId` | `systemdActivation` (NixOS) | no | the id of the credentials a start path reads DESIRED and the seed from |
| `seed` | `systemdActivation` (NixOS) | no | the seed an entry entering `"startPath"` takes as BASE |
| `unprunedDesired` | `systemdActivation` (NixOS) | no | `unprunedSettings`' DESIRED, or empty |
| `startPath` | `systemdActivation`, `systemdStartPath` (NixOS) | no | `1` for a `"startPath"` entry |
| `original` | decode and encode | no | a file holding the target's bytes as read, empty on a first apply |
| `decoded` | decode and encode | no | the document: decode writes it, encode reads it |
| `result` | encode | no | the bytes to write |
| `targetResolved` | decode and encode | no | the file the write lands on, under `followSymlinks` |
| `firstApply` | decode and encode | no | `1` when there is no target yet, otherwise `0` |

## What an override can break

An override may change anything, including what the module's own rules rest on. One that replaces a phase carrying a rule (`guardPhase`, `graftPhase`, `releasePhase`, a domain's `checkTargetPhase`, a NixOS entry's `cleanupPhase`) gets a build warning naming the entry and the rule; one that keeps the default in its own text (`old.graftPhase + ...`) or adds a hook does not:

- `checkTargetPhase` keeps an `"activation"` merge from running under the live service, a file only the app may create from being created, and a failed or empty `defaults export` from being imported over the whole domain ([#59](https://github.com/thanegill/config-graft/issues/59)). It reads the service's state from what `systemctl is-active` prints, never from its exit status: in the systemd initrd's chroot, systemctl prints nothing and exits 0.
- `basePhase` decides what is pruned. A BASE that is not what was last applied prunes keys the app owns, or never prunes.
- `graftPhase` and `graftUnprunedPhase` must fail when their graft fails: `cleanupPhase` then deletes a leftover BASE, writes a start-path entry's new BASE or imports a domain, which only a merge that succeeded may.
- `releasePhase` is the only thing that relaunches an app `guardPhase` quit.

Any change to what an entry's `bin/reconcile` runs, its phases, attributes, tools or DESIRED, changes that program's store path, so the next switch restarts a NixOS service the entry is tied to.

## A file in a wrapper: `decodePhase` and `encodePhase`

Some apps wrap a document that is otherwise plain JSON, YAML, TOML or plist in something config-graft can't parse: compression, a comment banner, a version header. Set `decodePhase` and `encodePhase` in the entry's `reconciler`, and the reconciler builds them into two programs, `bin/decode` and `bin/encode`, which its grafts pass to config-graft as `--decode` and `--encode` ([formats.md](formats.md#a-file-in-a-wrapper---decode-and---encode)). The unwrap, the merge and the rewrap all happen inside config-graft's own pass, so an app that saves the file meanwhile is read and decoded again rather than overwritten.

```nix
home.managedJson.".mozilla/firefox/default/search.json.mozlz4" = {
  settings.engines = [ { id = "bing"; _metaData.hidden = true; } ];
  mergeKeys = [ "engines=id" ];
  reconciler = old: {
    runtimeInputs = old.runtimeInputs ++ [ pkgs.mozlz4a ];
    decodePhase = ''
      mozlz4a -d "$original" "$decoded"
    '';
    encodePhase = ''
      mozlz4a "$decoded" "$result"
    '';
  };
};
```

- Decode runs on every merge of a target that holds something, and reads `$original`, the target's bytes as read (also on its stdin). It writes the document to merge to `$decoded`.
- Encode runs only for a merge that changes the file. Its stdin, the merged document, is in `$decoded`, and it writes the bytes to write to `$result`. `$original` is there too, so it can put back what decode set aside; on a first apply it is empty, and `$firstApply` is `1` (otherwise `0`).
- Both also see `$target`, `$targetResolved` (the file the write lands on, under `followSymlinks`), `$format`, and the reconciler's `$desired`, `$base`, `$unprunedDesired` and `$dryRun`. Each runs in a private temporary directory of its own, removed afterwards, with `runtimeInputs` and coreutils on `PATH`, under errexit, nounset and pipefail.
- A phase's stdout goes to stderr, so a stray `echo` shows in the log instead of in the file. A program that fails, or leaves its output file missing or empty, fails the merge and leaves the target as it is.
- Each has `pre*` and `post*` hooks (`preDecode`, `postEncode`, ...). A hook set without its phase fails the build, and a program whose phase is unset is not built, so a reconciler may decode only or encode only.
- They run as the merge does: as the activating user, or in a `"startPath"` service as its user. A `cfprefsdDomain` or directory entry's graft passes neither, so setting them there fails the build.
- Only the target goes through them: DESIRED and BASE are plain documents. To change what DESIRED holds at build time, build it yourself and pass it as `source`.

A gzipped JSON file (NixOS):

```nix
environment.managedJson."/var/lib/app/config.json.gz" = {
  settings.theme = "dark";
  reconciler = old: {
    runtimeInputs = old.runtimeInputs ++ [ pkgs.gzip ];
    decodePhase = ''
      gzip -dc "$original" >"$decoded"
    '';
    encodePhase = ''
      gzip -cn "$decoded" >"$result"
    '';
  };
};
```

JSON under a `//` banner the app writes, kept as it is, or defaulted on a first apply:

```nix
environment.managedJson."/var/lib/app/app.json" = {
  settings.theme = "dark";
  reconciler = old: {
    decodePhase = ''
      if [[ $(head -c 2 -- "$original") == // ]]; then
        tail -n +2 -- "$original" >"$decoded"
      else
        cp -- "$original" "$decoded"
      fi
    '';
    encodePhase = ''
      banner='// generated by example-app; do not edit'
      if [[ $firstApply == 0 && $(head -c 2 -- "$original") == // ]]; then
        banner=$(head -n 1 -- "$original")
      fi
      { printf '%s\n' "$banner"; cat -- "$decoded"; } >"$result"
    '';
  };
};
```

Deluge's `core.conf` is the banner case with a JSON version header (`{"file": 1, "format": 1}`) in place of the comment line: decode drops the header object, and encode puts the original's back.

A gzipped TOML file whose DESIRED needs an unquoted datetime, which `pkgs.formats.toml` can't write: build DESIRED with `pkgs.runCommand` and pass it as `source`, and let a shared gzip reconciler wrap the file.

```nix
let
  gzip = old: {
    runtimeInputs = old.runtimeInputs ++ [ pkgs.gzip ];
    decodePhase = ''
      gzip -dc "$original" >"$decoded"
    '';
    encodePhase = ''
      gzip -cn "$decoded" >"$result"
    '';
  };
in
{
  environment.managedToml."/var/lib/backup/backup.toml.gz" = {
    source = pkgs.runCommand "backup.toml" {
      generated = (pkgs.formats.toml { }).generate "backup.toml" {
        window.start = "2026-01-01T02:00:00Z";
      };
    } ''
      sed '/^\[window\]$/,/^\[/ s/^start = "\(.*\)"$/start = \1/' "$generated" > $out
    '';
    reconciler = gzip;
  };
}
```

An override can add a flag without the `args` option, too:

```nix
home.managedJson.".config/app/config.json" = {
  settings.theme = "dark";
  reconciler = old: { configGraftArgs = old.configGraftArgs ++ [ "--indent" "4" ]; };
};
```


## Writing your own

`config-graft.lib.reconciler pkgs` gives the builders the modules use. Call one (`withLinux mkFileReconciler { ... }`, say) with the attributes above (`format`, `target`, `desired`, `configGraftArgs`, ...), `.override` it with your config-graft, and run its `bin/reconcile`, handing it BASE as its first argument. `config-graft.lib.mkReconciler pkgs { ... }` is a file reconciler with the flake's config-graft, then your attributes, given to `overrideAttrs`:

```nix
config-graft.lib.mkReconciler pkgs {
  name = "app-settings";
  format = "json";
  target = "/var/lib/app/settings.json";
  desired = pkgs.writeText "settings.json" ''{"theme": "dark"}'';
  configGraftArgs = [ "--indent" "2" ];
}
```

An entry's `reconciler` option takes such a derivation in place of the one its module builds.
