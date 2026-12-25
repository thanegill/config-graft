# The reconciler

config-graft comes in three parts. The binary reconciles one file or tree when it is run. The reconciler, in [`reconciler/`](../reconciler), is a program built for one target that runs the binary at the right moment: it checks the target, chooses BASE, grafts, cleans up and records what it applied, as shell phases of a derivation. The Nix modules ([nix-modules.md](nix-modules.md)) are the declarative interface: they map each entry's options to a reconciler's attributes, say where its BASE is kept, wire activation, and add the systemd drop-ins.

The reconciler reads no module option: its attributes are its interface. The flake exports it without the modules, as `config-graft.lib.reconciler pkgs` (its builders, below, and `mkReconciler`) and as `config-graft.lib.mkReconciler pkgs { ... }`.

## How it is built

It is built as nixpkgs builds a Python package: by builders, each made with `lib.extendMkDerivation` over the one below, as `buildPythonPackage` is over `stdenv.mkDerivation`. Each adds what its level needs (its `extendDrvArgs`) to the arguments it is called with, and calls the one below:

- `mkBaseReconciler`, built with `pkgs.callPackage`, holds only what every entry has;
- a format's over it: `mkFileReconciler`, `mkCfprefsdReconciler`, `mkDirectoryReconciler`;
- a platform's over a format's: `withLinux` (the 15-byte process name cut) and `withDarwin` (Apple's `/usr/bin/pgrep` and `/usr/bin/defaults` on PATH, and `whileRunning.restart`, acting as `asUser`) each take a format's builder and return one, and `withHomeManager` (a BASE link registered with Nix) takes a platform's;
- on NixOS, `mkNixosFileReconciler`, over Linux's file builder (`basePath`), `mkSystemdReconciler` over that, for an entry tied to a service, and `mkStartPathReconciler` over that, for a `"startPath"` entry.

A level's parameters are its builder's arguments (`asUser`, `unit`, `basePath`, ...), and they stay attributes, which the build reads back, so an `overrideAttrs` keeps the drop-in, the programs and the phases in step. Only the arguments no phase reads are not attributes: NixOS's `systemd`, `escapeSystemdExecArgs` and `baseRoot`. A builder's own value for an attribute is a default the arguments replace, but for a list or set it adds to (`runtimeInputs`, the phase slots, `readonlyAttributes`, `safetyPhases`, `passthru`), where the builder below comes first. A list of phases names only phases an attribute defines: one without its `<name>Phase` fails the build. The modules build an entry's reconciler with one call of its builder, then apply your `reconciler`.

A reconciler takes three overrides, as a Python package does:

```nix
let
  inherit (config-graft.lib.reconciler pkgs) mkSystemdReconciler;
  app = mkSystemdReconciler {
    systemd = pkgs.systemd;
    escapeSystemdExecArgs = pkgs.lib.escapeShellArgs;
    baseRoot = "/nix/var/nix/gcroots/my-app";
    # Its drop-in and BASE link are named by these two.
    baseKey = "settings.json";
    baseLinkPath = "json/settings.json";
    unit = "app";
    credentialId = "config-graft-json-app";
    format = "json";
    target = "/var/lib/app/settings.json";
    desired = pkgs.writeText "settings.json" ''{"theme": "dark"}'';
  };
in
{
  # The base's inputs: this flake's packages it runs.
  withPackage = app.override { config-graft = myConfigGraft; };
  # The builder's own arguments, the build-only ones included; the builder runs
  # again, before any `overrideAttrs`.
  elsewhere = app.overrideReconcilerAttrs { baseRoot = "/nix/var/nix/gcroots/elsewhere"; };
  # Its attributes and phases, as an entry's `reconciler` option does.
  louder = app.overrideAttrs (old: { postGraft = old.postGraft + "info merged\n"; });
}
```

Each attribute, phase and tool is set by the latest builder that has what it needs. A reconciler for a service needs a `baseKey` and a `baseLinkPath`, which name its drop-in and BASE link: evaluation stops with an error naming the one it lacks.

Its programs, `bin/reconcile` and, when their phases are set, `bin/decode` and `bin/encode`, are each a `writeShellApplication` built from its attributes, so an override reaches them. A phase calls its tools by name (`config-graft`, `config-graft-while-running`, `config-graft-base`, `defaults`, `systemctl`, `pgrep`, ...). config-graft (the entry's `package`) and the two packaged scripts, the `whileRunning` guard and the BASE recorder, are the reconciler's callPackage inputs, which `.override` swaps. The platform's own tools are on `runtimeInputs`, put there by its extensions: `pgrep` (procps, or a wrapper of `/usr/bin/pgrep` on Darwin), `systemctl` (a NixOS entry tied to a service) and `defaults` (a wrapper of `/usr/bin/defaults` on Darwin). An override can change them, and adds its own there, such as `gzip`.

## BASE

`bin/reconcile`'s first argument is the path of a link: `bin/reconcile /nix/var/nix/gcroots/my-app/settings`. (Its second may be `--dry-run`, [below](#a-dry-run).) The link holds BASE, what was last applied, as `<link>/base`, and what it was applied to as `<link>/target`. `basePhase` reads them, and `recordPhase`, which runs once the graft and what follows it have succeeded, points it at what this run applied, so a run that skips, fails or is dry leaves it as it was. The first run, with no link yet, prunes nothing. Neither does one whose `target` is not, letter for letter, the one in the link, or whose link names none: what was applied to another target says nothing about this one, so the run says it starts fresh. A link whose `base` is gone from the store gives a warning, and no BASE. Without the argument there is no BASE and nothing is recorded.

The link points at `baseRecord`, a small store directory whose `base` links to DESIRED (or to `nextBase`, when that is set) and whose `target` is a file holding the reconciler's `target` and a newline, rather than at the reconciler (whose own programs could then not name it) or at the document itself (which may be a file inside a store path, and a garbage collector root registered through Nix is always a whole one). Under `/nix/var/nix/gcroots` the link is a garbage collector root as it is; anywhere else, build the reconciler with `withHomeManager`, whose `recordPhase` registers it with `nix-store`, or a garbage collection takes BASE away. It leaves a link alone that already points there and that Nix lists as a root (in `gcroots/auto`), so a run that changes nothing calls no Nix command. A DESIRED outside the store has no `baseRecord`, so nothing is recorded for it.

## Attributes

Its attributes:

- `format`: `json`, `yaml`, `toml`, `plist`, `xml` or `directory`.
- `target`: the file, the preference domain as `defaults` addresses it, or the directory.
- `desired`: DESIRED's path, which the phases read as `$desired`. A start-path run reads it from the service's credential `credentialId`.
- `nextBase`: what the next run takes as BASE, when that is not DESIRED: the module's holds `settings` without the keys marked `_keep` ([Keys config-graft never removes](nix-modules.md#keys-config-graft-never-removes-_keep)), so no run prunes one. Null, the default, records `desired`.
- `baseRecord`: what the BASE link points at once DESIRED has applied, [above](#base); computed from `nextBase` or `desired`, and null for one outside the store.
- `active`, `baseKey` and `baseLinkPath`: whether the entry does anything, its BASE key, and the path of its BASE link under the module's BASE directory (`<format>/<key>`), which the module reads back; a `cfprefsdDomain` entry's also has `isDomain`.
- `configGraftArgs`: the flags the graft passes: the entry's `args` ([Flags: `args`](nix-modules.md#flags-args)), and a `--keep` for each key `settings` hands to the app. It is the one attribute not named after its option, since a derivation's `args` are its builder's.
- `runtimeInputs`: packages whose `bin` is put on `PATH` for every phase, after the inputs: the platform's `pgrep`, `systemctl` and `defaults`, and whatever an override adds.
- `createIfMissing` (a file or domain entry): whether a missing or empty target is created; off with `settings = null`, or on NixOS `createIfMissing = false`. A directory entry has `removing` instead (`source = null`).
- `decodeEncodeFlags` (a file entry): the `--decode` and `--encode` its graft passes ([below](#a-file-in-a-wrapper-decodephase-and-encodephase)).
- `phases`, made of `prePhases`, `checkPhases`, `preGraftPhases`, `postGraftPhases` and `postPhases` around the fixed ones, `exitHooks` and `failureHooks`: the phases `bin/reconcile` and its exit trap run, below.
- `dryRunPrefix`: what a dry run prints before each command it would run: empty, or `config-graft: would run ` on NixOS.
- `readonlyAttributes` and `safetyPhases`: the attributes no phase may change, and the phases whose replacement or removal warns, below.
- `whileRunning`: the option itself, `{ skip, restart, quitTimeout }` (`restart` and `quitTimeout` only matter on Darwin). The phases see `skip` as `$whileRunningSkip`; on Darwin also `restart` as `$whileRunningRestart` and `$quitTimeout`, with nix-darwin's `asUser`, who a restart acts as. `pgrepNameLimit` cuts each process name to the bytes the platform's pgrep matches: 15 on Linux, and empty, which cuts none, elsewhere.
- `cfprefsdDomain` (a `cfprefsdDomain` entry): the domain.
- `basePath` (a NixOS file entry): where a start-path entry whose DESIRED is outside the store keeps its BASE, and which any file entry takes as BASE once if it finds it.
- For a NixOS file entry with `systemdService`: `unit`, the service, which `checkUnitPhase` asks about for an `"activation"` entry; `credentialId`; `startPath`, set on a `"startPath"` entry; and its `appliedMarker`, the file its merge leaves for the step that records it.

## Phases

Its phases, each a string of shell between its `pre*` and `post*` hook (`preGuard`, `guardPhase`, `postGuard`, and so on). An attribute is a phase by stdenv's naming: `<name>Phase`, with `pre<Name>` and `post<Name>`.

The order comes from lists, as in stdenv's `genericBuild`. `phases` names what `bin/reconcile` runs, in order. By default it is:

1. `prePhases`: empty, or a start path's `setup`;
2. `checkPhases`: whether this run may touch the target now. `guard`, then `quit` on Darwin, or `checkUnit` for a NixOS `"activation"` entry with `systemdService`. A start path's is empty, since it runs with the app stopped;
3. `checkTarget`;
4. `base`;
5. `preGraftPhases`: empty;
6. `graft`;
7. `postGraftPhases`: a domain's `import`, which imports the merge;
8. `record`;
9. `postPhases`: a NixOS file entry's `cleanup`, which deletes a leftover `basePath`, only now that BASE is recorded. A start path's is empty, since its BASE is recorded after it ends.

`prePhases`, `preGraftPhases`, `postGraftPhases` and `postPhases` are slots, which a builder adds its own phases to or, as NixOS's do `postPhases`, sets whole. `checkPhases` is one list, which a platform's builder sets whole.

A phase named twice runs twice. To skip a phase, take it out of its list or of `phases`: there is no `dont<Phase>` flag. To add one, append it to a list and define it; its hooks run only with it. A name in any of these lists, `exitHooks` and `failureHooks` included, that no `<name>Phase` defines fails the build, so a misspelt phase can't be skipped in silence. The order is yours to keep, and nothing checks it: with `record` before `graft`, a failed graft is recorded as applied, and a `guard` after `graft` protects nothing.

Unlike stdenv, the driver runs each phase's `pre*` and `post*` hooks around it, so a phase never calls `runHook`, and replacing a phase keeps its hooks.

When the run ends, its exit trap runs `exitHooks` after a run that succeeded and `failureHooks` after one that failed, as stdenv's `exitHandler` does, each a list of phases run with their hooks (stdenv's are commands). A failed run keeps its own exit status whatever its failure hooks do; after a run that succeeded, the exit hooks' status becomes the run's. Darwin's `release` is in both, so the apps `quitPhase` quit are relaunched however the run ends; it is listed twice, rather than in a third "always" list, to keep to stdenv's two.

With `CONFIG_GRAFT_DEBUG` set to anything but empty in its environment, `bin/reconcile` prints `config-graft: running <phase>` before each phase.

One bash runs them all under errexit, nounset and pipefail, so a phase sees what an earlier one set, and the first failure ends the run and fails the entry. Every phase sees the attributes, `$base` (the BASE `basePhase` chose), `$dryRun` (set on [a dry run](#a-dry-run)), and the helpers `info`, `warn` and `run`. Once the `prePhases` have run, the attributes in `readonlyAttributes` (`target`, `format`, `desired`, `configGraftArgs`, `baseLink`, `baseRecord` and the `whileRunning` arrays) are read-only, so a hook that sets one fails the run; `base` stays writable. A temporary file a phase adds to the `tempFiles` array is removed when the run ends. [The variables a phase reads](#the-variables-a-phase-reads) lists every variable.

- `setupPhase` (a start path): DESIRED from the service's credentials, before anything else.
- `guardPhase`: `whileRunning.skip`: skip the entry while a listed process runs. `exit 0` from any phase skips the entry.
- `quitPhase` (Darwin): `whileRunning.restart`: quit the listed apps, and skip the entry when one does not exit.
- `checkUnitPhase` (NixOS, an `"activation"` entry with `systemdService`): leave the entry alone while its service runs. It fails the entry when `systemctl` is not on `PATH`, rather than take the service for stopped.
- `checkTargetPhase`: whether to reconcile at all. A file entry leaves a missing or empty target alone without `createIfMissing`. A domain entry exports the domain here, and is skipped when the export fails or writes nothing; a directory entry that is `removing` is left alone when the target is not a directory.
- `basePhase`: which BASE: the link's, when it was applied to this `target`. For a NixOS file entry, `basePath` instead when it is a regular file and not a symlink. A `base` an earlier hook set stands.
- `graftPhase`: the graft into the target (for a domain, into the export).
- `importPhase`: a domain's `defaults import`, before `record`.
- `recordPhase`: pointing the BASE link at what was applied. A start-path entry runs as its service's user, who cannot, so it leaves `appliedMarker` for a second `ExecStartPre=`, run as root, that does; for a DESIRED outside the store, it replaces `basePath` with a copy.
- `cleanupPhase`: for a NixOS file entry whose DESIRED is in the store, deleting the `basePath` it took as BASE, after `record`, so that a failed record loses nothing. A start path has none: its second `ExecStartPre=` deletes the file, once it has made the link. A run killed between the two leaves the file, and the next run takes it as BASE again, over the newer link; a run whose DESIRED has not changed since comes out the same, but a key added in the killed run and dropped before the next is kept.
- `releasePhase` (Darwin): relaunching the apps `quitPhase` quit, from `exitHooks` and `failureHooks`, so when the run ends, after a failure too.

A start-path entry's builder empties `checkPhases`, and gives it a `setupPhase` that reads DESIRED from the service's credential under umask 0077, so the files it creates are private, and a `recordPhase` of its own. On NixOS a reconciler tied to a service also holds that service's drop-in, `<service>.service.d/zz-config-graft-<format>-<BASE key>.conf`, whose `X-ConfigGraft-Triggers` [restarts the service](#what-restarts-a-service), and for a `"startPath"` entry adds its `ExecStartPre=` lines and credential. systemd reads a service's drop-ins in file-name order, so its `"startPath"` entries merge in the order of their format, then their name.

## The variables a phase reads

Every phase runs in one bash under errexit, nounset and pipefail. These are the shell variables it can read, by what sets them. An attribute you add is one too, but for the names stdenv gives a meaning (`src`, `version`, `env`, `nativeBuildInputs`, ...), which stay the build's. A variable marked read-only is in `readonlyAttributes`: once the `prePhases` have run, a phase or hook that assigns it fails the run.

| Variable | Set by | Read-only | What it holds |
|---|---|---|---|
| `format` | the base | yes | the config-graft subcommand: `json`, `yaml`, `toml`, `plist`, `xml` or `directory` |
| `target` | the base | yes | the file, the preference domain as `defaults` addresses it, or the directory |
| `desired` | the base | yes | DESIRED's path (a start path's, its credential) |
| `configGraftArgs` | the base | yes | an array of the flags the graft passes: the entry's `args`, and a `--keep` for each key handed to the app |
| `whileRunningSkip` | the base | yes | an array of `whileRunning.skip` |
| `baseLink` | the run | yes | the link `bin/reconcile` was given, or empty |
| `baseRecord` | the base | yes | the store directory the link points at once DESIRED has applied, or empty for a DESIRED outside the store |
| `base` | the run | no | the BASE `basePhase` chose; empty before it, unless a hook sets one |
| `dryRun` | the run | yes, from the start | `1` on a dry run, when `run` reports each command instead of running it |
| `dryRunPrefix` | the base | no | what `run` prints before a command on a dry run |
| `tempFiles` | the run | no | an array of files removed when the run ends |
| `CONFIG_GRAFT_DEBUG` | your environment | no | set to anything but empty, each program prints `config-graft: running <phase>` before each phase |
| `createIfMissing` | `fileFormat`, `cfprefsdExportImport` | no | `1` when a missing or empty target (or a domain that does not exist) is created, empty when it is left alone |
| `decodeEncodeFlags` | `fileFormat` | no | an array of `--decode` and `--encode`, each with its program, for the phases that are set |
| `cfprefsdDomain` | `cfprefsdExportImport` | no | the entry's `cfprefsdDomain` |
| `scratch` | `cfprefsdExportImport` | no | the export `checkTargetPhase` wrote, which the graft writes and `importPhase` imports |
| `removing` | `directoryTree` | no | `1` when `source = null` removes what was applied |
| `pgrepNameLimit` | the base | no | the bytes of a process name pgrep matches: `15` on Linux, empty for all of it |
| `whileRunningRestart` | `whileRunningRestart` (Darwin) | yes | an array of `whileRunning.restart` |
| `quitTimeout` | `whileRunningRestart` (Darwin) | no | `whileRunning.quitTimeout` |
| `asUser` | `whileRunningRestart` (nix-darwin) | no | the user a restart quits and relaunches an app as |
| `quitList` | `whileRunningRestart` (Darwin) | no | the file listing the apps `quitPhase` quit |
| `unit` | `systemdActivation` (NixOS) | no | the entry's `systemdService` |
| `basePath` | `nixosBasePath` (NixOS) | no | the entry's `basePath` |
| `credentialId` | `systemdActivation` (NixOS) | no | the id of the credential a start path reads DESIRED from |
| `appliedMarker` | `systemdStartPath` (NixOS) | no | the file a start path's `recordPhase` leaves once it has applied, beside `basePath` |
| `startPath` | `systemdActivation`, `systemdStartPath` (NixOS) | no | `1` for a `"startPath"` entry |
| `in` | decode and encode | no | the phase's input file, also `$1`: the target's bytes as read, or the encoded bytes a second decode checks (decode), or the merged document (encode) |
| `original` | decode and encode | no | the target's bytes as read, also `$2`; an empty file on a first apply; the encoded bytes when decode checks them |
| `out` | decode and encode | no | the file to write the phase's output to, in the program's temporary directory (not the build's `$out`) |
| `targetResolved` | decode and encode | no | the file the write lands on, under `followSymlinks` |
| `firstApply` | decode and encode | no | `1` when there is no target yet, otherwise `0` |

## What an override can break

An override may change anything but a dry run, including what the module's own rules rest on. It may not move the entry: the build fails when its `target`, its `unit` or `startPath`, a service's `baseKey`, or the BASE link of a start path's drop-in (`baseRoot` and `baseLinkPath`) is not the entry's, in a finished reconciler or after a function. One that replaces a phase carrying a rule, or takes it out of a list that ran it, gets a build warning naming the entry and the rule; one that keeps the default in its own text (`old.graftPhase + ...`) or adds a hook does not. Those phases are `guardPhase`, `quitPhase`, `releasePhase`, `checkUnitPhase`, `graftPhase`, a domain's `importPhase`, a NixOS file entry's `cleanupPhase`, `recordPhase`, a start path's `setupPhase`, and `checkTargetPhase` where it does more than report (a domain's, a file's without `createIfMissing`, a directory's when it removes):

- `guardPhase` and `quitPhase` keep the merge from running under an app that would overwrite it.
- `checkTargetPhase` keeps a file only the app may create from being created, and a failed or empty `defaults export` from being imported over the whole domain ([#59](https://github.com/thanegill/config-graft/issues/59)).
- `checkUnitPhase` keeps an `"activation"` merge from running under the live service. It reads the service's state from what `systemctl is-active` prints, never from its exit status: in the systemd initrd's chroot, systemctl prints nothing and exits 0.
- `basePhase` decides what is pruned. A BASE that is not what was last applied to this target prunes keys the app owns, or never prunes.
- `graftPhase` must fail when its graft fails: what follows imports a domain, records the next BASE and deletes a leftover one, which only a merge that succeeded may.
- `releasePhase` is the only thing that relaunches an app `quitPhase` quit.
- Under home-manager, `recordPhase` registers BASE's link with Nix, which `withHomeManager` adds. A finished reconciler from `mkReconciler` records a link Nix does not know, so a garbage collection takes BASE away, and what you drop from the entry afterwards is no longer pruned: build it with `withHomeManager` instead.
- On NixOS, `cleanupPhase` deletes a leftover `basePath`, which `mkNixosFileReconciler` and the builders over it have. A finished one from `mkReconciler` neither reads nor deletes that file, which only matters for an entry that once had a runtime `source`.

`runtimeInputs` replaced as a whole, rather than added to with `old.runtimeInputs ++ [ ... ]`, takes the platform's own tools away with it.

## A dry run

With `--dry-run` as its second argument, after the link, `bin/reconcile` prints each command it would run instead of running it, and writes, links and deletes nothing. Without a link, give an empty one: `bin/reconcile '' --dry-run`. An option in the link's place, a second argument other than `--dry-run`, or a third one is refused with exit status 2, before any phase runs. home-manager's dry run passes it, and `nixos-rebuild dry-activate`; a start path is never handed it, and nix-darwin has no dry run. Every reconciler made with these builders takes it: it is read before any phase runs, and `$dryRun` is read-only from then on, so no override can lose it.

It covers the commands a phase runs through `run`, as the built-in phases do for each one that changes something. A phase or hook of your own runs on a dry run too, so put `run` in front of each command that changes something: `run systemctl reload app.service`. A command with a redirection needs a test of `$dryRun` instead, since the shell opens the file before `run` sees the command. The checks still run, so a dry run says when an entry would be skipped.

## What restarts a service

A NixOS service with an entry tied to it restarts on a switch that changes its drop-in, which holds one trigger per entry:

- An `"activation"` entry's is a hash of the entry: what DESIRED and the next BASE hold, and each attribute, phase and hook it sets (`target`, `format`, `args`, what your `reconciler` changes, ...). An update of config-graft, bash or coreutils changes none of them, and neither does another `package`, so none restarts the service, and the entry is next merged when something does, or at a boot. A tool your `reconciler` adds, or any other store path it names, counts as part of the entry, so an update of that does restart it. So does a config-graft release that changes a default phase your `reconciler` extends (`old.graftPhase + ...`).
- A `"startPath"` entry's is its `bin/reconcile` program, which the service itself runs, so any change to what that runs, a new config-graft included, restarts the service.

## A file in a wrapper: `decodePhase` and `encodePhase`

Some apps wrap a document that is otherwise plain JSON, YAML, TOML, plist or XML in something config-graft can't parse: compression, a comment banner, a version header. Set `decodePhase` and `encodePhase` in the entry's `reconciler`, and the reconciler builds them into two programs, `bin/decode` and `bin/encode`, which its graft passes to config-graft as `--decode` and `--encode` ([formats.md](formats.md#a-file-in-a-wrapper---decode-and---encode)). The unwrap, the merge and the rewrap all happen inside config-graft's own pass, so an app that saves the file meanwhile is read and decoded again rather than overwritten.

```nix
home.managedJson.".mozilla/firefox/default/search.json.mozlz4" = {
  settings.engines = [ { id = "bing"; _metaData.hidden = true; } ];
  mergeKeys = [ "engines=id" ];
  reconciler = old: {
    runtimeInputs = old.runtimeInputs ++ [ pkgs.mozlz4a ];
    decodePhase = ''
      mozlz4a -d "$in" "$out"
    '';
    encodePhase = ''
      mozlz4a "$in" "$out"
    '';
  };
};
```

- Both read their input from `$in`, which is also `$1`, and write their output to `$out`. The target's bytes as read are `$original`, also `$2`, in both.
- Decode runs on every merge of a target that holds something. Its input is the target's bytes as read, so `$in` and `$original` are one file, and it writes the document to merge.
- Decode runs once more after an encode, to check it: config-graft writes the encoded bytes only if they decode back to the merged document, and otherwise fails the merge and leaves the target as it is ([formats.md](formats.md#the-encode-check)). `$in` and `$original` are then the encoded bytes, while `$target` still holds the old ones, so a decode must read `$in`, never `$target`. `args = [ "--no-encode-check" ]` turns the check off, for a pair that is not meant to undo each other.
- Encode runs only for a merge that changes the file. Its input is the merged document, and it writes the bytes to write. It can put back what decode set aside from `$original`, which is an empty file on a first apply, when `$firstApply` is `1` (otherwise `0`).
- `$out` is a path in the program's own temporary directory, which does not exist until the phase writes it. It is not the derivation's output, which `$out` usually means in Nix: the phases run when the reconciler does, not when it is built.
- Both also see `$target`, `$targetResolved` (the file the write lands on, under `followSymlinks`), `$format`, and the reconciler's `$desired`, `$base` and `$dryRun`. Each runs in a private temporary directory of its own, removed afterwards, with `runtimeInputs` and coreutils on `PATH`, under errexit, nounset and pipefail.
- A phase's stdout goes to stderr, so a stray `echo` shows in the log instead of in the file. A program that fails, or leaves its output file missing or empty, fails the merge and leaves the target as it is.
- Each has `pre*` and `post*` hooks (`preDecode`, `postEncode`, ...). A hook set without its phase fails the build, and a program whose phase is unset is not built. `decodePhase` needs `encodePhase`, or the build fails: a merge would otherwise replace the wrapped file with the plain document. To do that on purpose, set `encodePhase` to `cat -- "$in" >"$out"` and add `--no-encode-check` to the entry's `args`; a decode that can't read the plain document then fails the next merge, so drop both phases after that one. `encodePhase` alone is fine.
- They run as the merge does: as the activating user, or in a `"startPath"` service as its user. A `cfprefsdDomain` or directory entry's graft passes neither, so setting them there fails the build.
- Only the target goes through them: DESIRED and BASE are plain documents. To change what DESIRED holds at build time, build it yourself and pass it as `source`.

A gzipped JSON file (NixOS):

```nix
environment.managedJson."/var/lib/app/config.json.gz" = {
  settings.theme = "dark";
  reconciler = old: {
    runtimeInputs = old.runtimeInputs ++ [ pkgs.gzip ];
    decodePhase = ''
      gzip -dc "$in" >"$out"
    '';
    encodePhase = ''
      gzip -cn "$in" >"$out"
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
      if [[ $(head -c 2 -- "$in") == // ]]; then
        tail -n +2 -- "$in" >"$out"
      else
        cp -- "$in" "$out"
      fi
    '';
    encodePhase = ''
      banner='// generated by example-app; do not edit'
      if [[ $firstApply == 0 && $(head -c 2 -- "$original") == // ]]; then
        banner=$(head -n 1 -- "$original")
      fi
      { printf '%s\n' "$banner"; cat -- "$in"; } >"$out"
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
      gzip -dc "$in" >"$out"
    '';
    encodePhase = ''
      gzip -cn "$in" >"$out"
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

`config-graft.lib.reconciler pkgs` gives the builders the modules use. Call one (`withLinux mkFileReconciler { ... }`, say) with the attributes above (`format`, `target`, `desired`, `configGraftArgs`, ...), and run its `bin/reconcile`, handing it BASE's link as its first argument. Each runs this flake's config-graft, whatever an overlay of yours calls `config-graft`; `.override { config-graft = ...; }` swaps it. `config-graft.lib.mkReconciler pkgs { ... }` is the file builder for the platform `pkgs` is for. Like `stdenv.mkDerivation`, it takes a set or a function of the final attributes (`finalAttrs: { ... }`):

```nix
config-graft.lib.mkReconciler pkgs {
  name = "app-settings";
  format = "json";
  target = "/var/lib/app/settings.json";
  desired = pkgs.writeText "settings.json" ''{"theme": "dark"}'';
  configGraftArgs = [ "--indent" "2" ];
}
```

An entry's `reconciler` option takes such a derivation in place of the one its module builds. It must be for the entry's own target, as the module addresses it (under home-manager the absolute path), and, for a NixOS entry with `systemdService`, built with `mkSystemdReconciler`, or `mkStartPathReconciler` for `mode = "startPath"`, with that service as its `unit`, or the build fails, as it does for a derivation that is no reconciler. Of the entry's options only those the module reads itself still apply: `systemdService`, `mode` and `target`. `settings`, `args` and `whileRunning` are the module's reconciler's, so give the derivation its own.
