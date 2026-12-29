# The reconciler

config-graft comes in three parts. The binary reconciles one file or tree when it is run. The reconciler, in [`reconciler/`](../reconciler), is a program built for one target that runs the binary at the right moment: it checks the target, chooses BASE, grafts, cleans up and records what it applied, as shell phases of a derivation. The Nix modules ([nix-modules.md](nix-modules.md)) are the declarative interface: they map each entry's options to a reconciler's attributes, say where its BASE is kept, wire activation, and add the systemd drop-ins.

The reconciler reads no module option: its attributes are its interface. Only the modules build one: the flake exports no builder.

## How it is built

It is built as nixpkgs builds a Python package: by builders, each made with `lib.extendMkDerivation` over the one below, as `buildPythonPackage` is over `stdenv.mkDerivation`. Each adds what its level needs (its `extendDrvArgs`) to the arguments it is called with, and calls the one below:

- `mkBaseReconciler`, built with `pkgs.callPackage`, holds only what every entry has;
- a format's over it: `mkFileReconciler`, `mkCfprefsdReconciler`, `mkDirectoryReconciler`;
- a platform's over a format's: `withLinux` (`skipIfRunning` by process name) and `withDarwin` (`skipIfRunning` and `restartIfChanged` by bundle id, as `asUser`, and Apple's tools on PATH) each take a format's builder and return one, and `withHomeManager` (a BASE link registered with Nix) takes a platform's;
- on NixOS, `mkSystemdReconciler`, over Linux's file builder, for an entry tied to a service.

A level's parameters are its builder's arguments (`asUser`, `unit`, `basePath`, ...), and they stay attributes, which the build reads back, so an `overrideAttrs` keeps the drop-in, the programs and the phases in step. Only the arguments no phase reads are not attributes: NixOS's `systemd`, `escapeSystemdExecArgs`, `startDirectory`, `baseRoot`, `runtimeBaseRoot` and `desiredFrom` (the `settings` or `source` behind DESIRED, for [the restart trigger](#what-restarts-a-service)). A builder's own value for an attribute is a default the arguments replace, but for a list or set it adds to (`runtimeInputs`, `readonlyAttributes`, `passthru`), where the builder below comes first. The modules build an entry's reconciler with one call of its builder, then apply your `reconciler`.

An entry's `decode` and `encode` options are its `decodePhase` and `encodePhase`. Its `reconciler` option, for what no option does, is a function applied last, with `overrideAttrs`, so `old` holds its attributes and phases, the options' text included. This one records when the entry last applied, once BASE is recorded:

```nix
reconciler = _: {
  postRecord = ''
    run touch -- "$target.applied"
  '';
};
```

Each attribute, phase and tool is set by the latest builder that has what it needs.

Its programs, `bin/reconcile` and, when their phases are set, `bin/decode` and `bin/encode`, are each a `writeShellApplication` built from its attributes, so an override reaches them. A phase calls its tools by name (`config-graft`, `config-graft-base`, `defaults`, `systemctl`, ...). config-graft (the entry's `package`) and the packaged script that records BASE are the reconciler's callPackage inputs. The platform's own tools are on `runtimeInputs`, put there by its builders: `systemctl`, `setpriv` and `getent` (a NixOS entry tied to a service) and on Darwin wrappers of Apple's `defaults`, `osascript`, `open`, `launchctl` and `sudo`, by their absolute paths. An override can change them, and add its own there. The shell of an option or a hook can name a tool by its store path instead (`${lib.getExe pkgs.gzip}`): only coreutils and the reconciler's own tools are on `PATH`, and a missing one is found out only when the shell runs, not when it is built.

## BASE

`bin/reconcile`'s first argument is the path of a link: `bin/reconcile /nix/var/nix/gcroots/my-app/settings`. (Its second may be `--dry-run`, [below](#a-dry-run).) The link holds BASE, what was last applied, as `<link>/base`, and what it was applied to as `<link>/target`. `basePhase` reads them, and `recordPhase`, which runs once the graft and what follows it have succeeded, points it at what this run applied, so a run that skips, fails or is dry leaves it as it was. The first run, with no link yet, prunes nothing. Neither does one whose `target` is not, letter for letter, the one in the link, or whose link names none: what was applied to another target says nothing about this one, so the run says it starts fresh. A link that points at nothing, since what it named is gone from the store, gives a warning, and no BASE. Without the argument there is no BASE and nothing is recorded.

The link points at `baseRecord`, a small store directory whose `base` links to DESIRED (or to `nextBase`, when that is set) and whose `target` is a file holding the reconciler's `target` and a newline, rather than at the reconciler (whose own programs could then not name it) or at the document itself (which may be a file inside a store path, and a garbage collector root registered through Nix is always a whole one). Under `/nix/var/nix/gcroots` the link is a garbage collector root as it is; under home-manager, which keeps its links in the user's state directory, `recordPhase` registers it with `nix-store`, or a garbage collection would take BASE away. It leaves a link alone that already points there and that Nix lists as a root (in `gcroots/auto`), so a run that changes nothing calls no Nix command. A DESIRED outside the store has no path to link, so its `baseRecord` holds `target` alone: the link then says that such a DESIRED was applied last, never that an older one was. Its BASE is the copy an entry tied to a service keeps at `basePath`; any other run finds no BASE, says so and prunes nothing.

## Attributes

Its attributes:

- `format`: `json`, `yaml`, `toml`, `plist`, `xml` or `directory`.
- `target`: the file, the preference domain as `defaults` addresses it, or the directory.
- `desired`: DESIRED's path, which the phases read as `$desired`; for an entry tied to a service, the path of a copy the service's user can read.
- `nextBase`: what the next run takes as BASE, when that is not DESIRED: the module's holds `settings` without the keys marked `_keep` ([Keys config-graft never removes](nix-modules.md#keys-config-graft-never-removes-_keep)), so no run prunes one. Null, the default, records `desired`.
- `baseRecord`: what the BASE link points at once DESIRED has applied, [above](#base); computed from `nextBase` or `desired`, with no `base` for one outside the store.
- `active`, `baseKey` and `baseLinkPath`: whether the entry does anything, its BASE key, and the path of its BASE link under the module's BASE directory (`<format>/<key>`), which the module reads back; a `cfprefsdDomain` entry's also has `isDomain`.
- `configGraftArgs`: the flags the graft passes: the entry's `args` ([Flags: `args`](nix-modules.md#flags-args)), and a `--keep` for each key `settings` hands to the app. It is the one attribute not named after its option, since a derivation's `args` are its builder's.
- `runtimeInputs`: packages whose `bin` is put on `PATH` for every phase, after the inputs: the platform's (`systemctl`, `defaults`, `osascript`, ...), and whatever an override adds.
- `createIfMissing` (a file or domain entry): whether a missing or empty target is created; off with `settings = null`, or on NixOS `createIfMissing = false`. A directory entry has `removing` instead (`source = null`).
- `decodeEncodeFlags` (a file entry): the `--decode` and `--encode` its graft passes ([below](#a-file-in-a-wrapper-decode-and-encode)).
- `phases`: the phases `bin/reconcile` runs, in order ([below](#phases)).
- `dryRunPrefix`: what a dry run prints before each command it would run: empty, or `config-graft: would run ` on NixOS.
- `readonlyAttributes`: the attributes no phase may change, below.
- `skipIfRunning`, and on Darwin `restartIfChanged` and `quitTimeout`: the options themselves, with nix-darwin's `asUser`, who both ask about apps as (null under home-manager, which runs as the user).
- `procDirectory` (Linux): `/proc`, where `skipIfRunning` reads the names of the running processes.
- `cfprefsdDomain` (a `cfprefsdDomain` entry): the domain.
- For a NixOS file entry with `systemdService`: `unit`, the service; `basePath`, `/var/lib/config-graft/base/<format>/<BASE key>`, where an entry whose DESIRED is outside the store keeps its BASE; `privateCopy`, `/run/config-graft-<format>-<BASE key>`, which the copies of DESIRED and BASE that its merge reads start with; and `hostRoot`, `/proc/1/root`, the system's own view of its files, which the start compares with the service's.

## Phases

Its phases, each a string of shell between its `pre*` and `post*` hook (`preGuard`, `guardPhase`, `postGuard`, and so on). An attribute is a phase by stdenv's naming: `<name>Phase`, with `pre<Name>` and `post<Name>`.

`bin/reconcile` runs them in this order, which `phases` holds:

1. `guard`, the check of whether this run may touch the target now;
2. `checkTarget`;
3. `base`;
4. `quit`, on Darwin, for an entry with `restartIfChanged`;
5. `graft`;
6. `import`, for a domain, which imports the merge;
7. `record`;
8. `reload`, for you to fill in.

A phase runs, with its hooks, only when it holds something. So the list is the same for every entry, and a phase an entry has no use for is empty.

- To add a step, fill in the hook before or after the phase it belongs to. The hooks of `guard`, `checkTarget`, `base`, `graft` and `record` run in every entry. Those of the other phases run only where the phase holds something: `quit`'s and `release`'s with `restartIfChanged` (Darwin), `import`'s for a domain, and `reload`'s with a `reloadPhase`, whether or not anything changed; or once you fill the phase in yourself.
- To run something at the end of any entry, after a failure too, set `releasePhase` itself: `releasePhase = old.releasePhase + "...";` keeps the relaunch of an entry that has one.
- To change a phase, set it, or extend `old`'s. To drop one, with its hooks, set it to `""`.
- To change the order, or add a phase of your own (`"mine"`, with a `minePhase`), set `phases`. Yours replaces the whole list, so build it from `old.phases`, or it misses a phase a later release adds. A name no attribute defines is skipped, as an empty phase is, so check your spelling.

`exit 0` in any phase or hook skips the rest of the run, so nothing after it is merged or recorded, but a [`reloadPhase` the merge is owed](#a-reloadphase-the-merge-is-owed) still runs.

Unlike stdenv, the driver runs each phase's `pre*` and `post*` hooks around it, so a phase never calls `runHook`, and replacing a phase keeps its hooks.

When the run ends, however it ended, its exit trap runs `releasePhase`, with its hooks when it holds something. With `restartIfChanged` it relaunches the apps `quitPhase` quit. For any other entry it is empty, for you to fill in. A run that failed keeps its own exit status when `releasePhase` or one of its hooks fails; a run that succeeded then fails with theirs. All of it runs, even after a command in it failed. Nothing there may call `exit`: that ends the trap at once, so what follows doesn't run (an app may stay closed), its status takes the place of the run's, and the temporary files stay behind.

With `CONFIG_GRAFT_DEBUG` set to anything but empty in its environment, `bin/reconcile` prints `config-graft: running <phase>` before each phase.

One bash runs them all under errexit, nounset and pipefail, so a phase sees what an earlier one set, and the first failure ends the run and fails the entry. A failure is what errexit stops at, so a phase or hook that ends in a false `[[ ... ]] && ...` hasn't failed. Every phase sees the attributes, `$base` (the BASE `basePhase` chose), `$dryRun` (set on [a dry run](#a-dry-run)), and [the functions a phase may call](#the-functions-a-phase-may-call). The attributes in `readonlyAttributes` (`target`, `format`, `desired`, `configGraftArgs`, `baseLink`, `baseRecord`, `skipIfRunning` and, on Darwin, `restartIfChanged`) are read-only, so a hook that sets one fails the run; `base` stays writable. A temporary file a phase adds to the `tempFiles` array is removed when the run ends. [The variables a phase reads](#the-variables-a-phase-reads) lists every variable.

- `guardPhase`: `skipIfRunning`: skip the entry while a listed app runs, or when there is no telling.
- `checkTargetPhase`: whether to reconcile at all. A file entry leaves a missing or empty target alone without `createIfMissing`. A domain entry exports the domain here, and is skipped when the export fails or writes nothing; a directory entry that is `removing` is left alone when the target is not a directory.
- `basePhase`: which BASE: the link's, when it was applied to this `target`. For an entry with `systemdService`, `basePath` when the link says that a DESIRED outside the store was applied last to this `target`, and `basePath` is there. A `base` an earlier hook set stands. That entry's service then reads a copy of BASE, `$base` from here on.
- `quitPhase` (Darwin, with `restartIfChanged`; empty otherwise): ask `config-graft --check` whether the graft would change anything, and if so, quit the listed apps, skip the entry when one does not exit, and export a domain again, since an app saves as it quits. If the merge can't succeed, it fails the entry with config-graft's error and quits nothing. If nothing would change, it clears `$changed` and quits nothing, and nothing is grafted either: an app that keeps running may have saved since the check. BASE is recorded all the same, since DESIRED can change without changing the target.
- `graftPhase`: the graft into the target (for a domain, into the export). For an entry with a `reloadPhase`, it asks the same question first, and grafts nothing when `$changed` is empty. A check that fails here counts as a change, so the graft runs and says what is wrong.
- `importPhase`: a domain's `defaults import`, before `record`, unless `$changed` is empty.
- `recordPhase`: pointing the BASE link at what was applied. For a DESIRED outside the store, an entry with `systemdService` first replaces `basePath` with a copy of it, and removes `basePath` once one in the store is recorded.
- `reloadPhase`: empty, for you to fill in ([below](#after-a-merge-that-changed-something-reloadphase)). It runs as the shell function `runReload`, unless `$changed` is empty.
- `releasePhase`: relaunching the apps `quitPhase` quit (Darwin, with `restartIfChanged`); empty otherwise. It runs when the run ends, after a failure too.

### At a service's start: who runs what

A NixOS reconciler tied to a service also holds that service's drop-in, `<service>.service.d/zz-config-graft-<format>-<BASE key>.conf`, with the `ExecStartPre=` that runs its `bin/reconcile` and the `X-ConfigGraft-Triggers` that [restarts the service](#what-restarts-a-service). systemd reads a service's drop-ins in file-name order, so its entries merge in the order of their format, then their name.

That `ExecStartPre=` runs as root, outside the service's sandbox but among its mounts and with its environment, under umask 0077 and before the app starts. Before any phase it checks that no mount [hides where BASE is recorded](nix-modules.md#what-fails-the-start), which no override drops. Then:

| As root | As the service's user |
|---|---|
| every phase and hook, `preGraft`, `postGraft` and `reloadPhase` included | `config-graft`, wherever a phase or hook calls it |
| reading DESIRED and BASE, and recording BASE | its `--decode` and `--encode` programs |
| | what a hook runs through `asServiceUser` |

`asServiceUser` is a helper only these entries have. It runs a command as the user the service runs as, `DynamicUser` or static, with the service's own groups, `SupplementaryGroups` included, and no capabilities:

```nix
reconciler = _: {
  postGraft = ''
    run asServiceUser cp -- "$target" "$target.last-merged"
  '';
};
```

- Put it in front of every command of a hook that reads or writes the app's files, or runs the app, so that what it creates belongs to the app. A redirection (`>"$target.log"`) is opened by the shell, so by root: pipe into `asServiceUser tee` instead.
- `$desired` and `$base` are copies only that user can read, so what is recorded is what was merged, whatever happens to a runtime `source` meanwhile. They are removed when the run ends, however it ends. A hook that sets `base` in `postBase` or later has to name a file that user can read.
- A service without `User=` runs as root, and so does everything here, with root's capabilities. A `Group=` or `SupplementaryGroups` it sets still applies to what the right column lists.
- The user gets none of the capabilities the service has (`AmbientCapabilities`), so it must be able to write the target's directory without them.
- When the start fails before the service's user is known (a mount that hides where BASE is recorded, or a `systemctl` that can't ask systemd), only `releasePhase` and its hooks still run. There `asServiceUser`, and so `config-graft`, runs nothing and fails with a warning that names the command.
- On [a dry run](#a-dry-run), which only you start, by hand, everything runs as you.

### Around the merge: `preGraft` and `postGraft`

```nix
home.managedJson.".config/app/config.json" = {
  settings.theme = "dark";
  reconciler = _: {
    postGraft = ''
      run install -D -m 600 -- "$target" "$HOME/.local/state/app/last-merged.json"
    '';
  };
};
```

This one keeps a copy of what each merge left, to compare with what the app writes later. What an app has to do after a change, such as reading its settings again, belongs in [`reloadPhase`](#after-a-merge-that-changed-something-reloadphase).

- Both run on every merge, whether or not it changes the file, and neither runs for an entry that is skipped (`skipIfRunning`, a missing target the app must create). They run on [a dry run](#a-dry-run) too.
- They run as the activating user, or, for a NixOS entry with `systemdService`, as root ([who runs what](#at-a-services-start-who-runs-what)).
- A `preGraft` that fails fails the entry before anything is merged. A `postGraft` that fails fails it after the merge, whose BASE is then not recorded, so the next merge prunes against what was applied before.
- `exit 0` in `preGraft` skips the entry: nothing is merged or recorded, the activation or the service's start goes on, and the next run tries again. By then `restartIfChanged` has quit its apps, which are relaunched, so put a check that skips such an entry in `preCheckTarget`, which runs before them. In `postGraft` it is no skip, since the merge is already written, but it leaves BASE unrecorded as a failure does.
- For a `cfprefsdDomain` entry, `postGraft` runs before the merged domain is imported.
- [AdGuard Home](#adguard-home-check-a-merge-before-it-is-written)'s `preGraft` lets the app refuse a merge before it is written.

### After a merge that changed something: `reloadPhase`

```nix
reconciler = _: { reloadPhase = "/usr/bin/killall Dock || true"; };
```

`reloadPhase` runs once the entry's merge is done, only when the merge changed the target, as home-manager's `home.file.<name>.onChange` does for a file. It holds any command, not only a reload. Use it to tell an app to read its settings again, as [the Dock's entry](#macos-dock-restart-it-only-when-its-settings-changed) does.

- It runs last: a `cfprefsdDomain` is imported by then, and the merge is recorded as applied.
- It isn't run when the merge itself, or a domain's import, fails or is interrupted, nor for an entry that is skipped. A dry run only says that it would run.
- A change is one of the document's values, not of its layout: a file that already has every value isn't written. For a `managedDirectory` it is a file's contents, or an attribute config-graft manages on it.
- An entry with one is compared first (`config-graft --check`), and merged only if that finds a change. An app that saves between the two can at most make `reloadPhase` run for a change the app has just made itself. When nothing would change, the hooks still run, `preGraft` and `postGraft` included, and BASE is recorded.
- One that fails fails the entry, but isn't run again: the merge is applied, so the next one changes nothing. Put `|| true` after a command that may fail.
- An entry with `systemdService` runs it as root, before the service starts, so there is nothing to reload there: the service reads the merged file as it starts. One that fails keeps the service from starting. The merge is recorded by then, so the next start finds nothing to change and starts the service, without running `reloadPhase` again.

### A `reloadPhase` the merge is owed

Once `graftPhase` (for a domain, `importPhase`) has changed the target, the run owes the entry its `reloadPhase`, since the next run will find nothing to change. `$reloadDue` says so until it starts. When the run ends before that, its exit trap runs `reloadPhase` first, before `releasePhase` relaunches any app. That is so after:

- a later phase or hook that failed (`postGraft`, `recordPhase`, `preReload`); the run keeps that first failure's status, whatever `reloadPhase` does;
- an `exit 0`;
- an interrupt (Ctrl-C, or a service manager's SIGTERM), after which the run still ends by that signal. One that comes during the merge itself owes nothing, even if the merge finished writing.

It runs in a subshell then, so what it sets is gone afterwards, and without `preReload` and `postReload`. It is never run twice: one that failed or was interrupted is not run again. A dry run owes nothing.

## The variables a phase reads

Every phase runs in one bash under errexit, nounset and pipefail. These are the shell variables it can read, by what sets them. An attribute you add is one too, whatever its name, but for `env`, `meta`, `passthru` and `buildCommand`, which stay the build's. A variable marked read-only is in `readonlyAttributes`: a phase or hook that assigns it fails the run.

| Variable | Set by | Read-only | What it holds |
|---|---|---|---|
| `format` | the base | yes | the config-graft subcommand: `json`, `yaml`, `toml`, `plist`, `xml` or `directory` |
| `target` | the base | yes | the file, the preference domain as `defaults` addresses it, or the directory |
| `desired` | the base | yes | DESIRED's path (with `systemdService`, a copy's) |
| `configGraftArgs` | the base | yes | an array of the flags the graft passes: the entry's `args`, and a `--keep` for each key handed to the app |
| `skipIfRunning` | the base | yes | an array of the apps in `skipIfRunning`: bundle ids on Darwin, process names on Linux |
| `baseLink` | the run | yes | the link `bin/reconcile` was given, or empty |
| `baseRecord` | the base | yes | the store directory the link points at once DESIRED has applied, or empty when nothing is applied |
| `base` | the run | no | the BASE `basePhase` chose; empty before it, unless a hook sets one |
| `changed` | the run | no | `1`, until `quitPhase` or `graftPhase` finds that the graft would change nothing and empties it. A `graftPhase` you replace should empty it too when it changes nothing, or `reloadPhase` runs every time; with `restartIfChanged`, `quitPhase` may have emptied it already, and yours should then merge nothing, since it runs [while the app is open](#what-an-override-can-break) |
| `reloads` | the run | no | `1` for an entry that has a `reloadPhase`, otherwise empty |
| `reloadDue` | the run | no | `1` from the moment the target is changed until `reloadPhase` starts, for an entry that has one ([above](#a-reloadphase-the-merge-is-owed)); a `graftPhase` you replace should set it to `$reloads` once it has written, but not a domain's: `importPhase` sets it, once the import has succeeded |
| `baseTarget` | the run | no | the target the BASE link was applied to, once `appliedToTarget` has looked |
| `checkStatus` | the run | no | what `merge check` exited with, the last time `detectChange` asked |
| `checkErrors` | the run | no | what it printed on stderr then |
| `dryRun` | the run | yes, from the start | `1` on a dry run, when `run` reports each command instead of running it |
| `dryRunPrefix` | the base | no | what `run` prints before a command on a dry run |
| `tempFiles` | the run | no | an array of files removed when the run ends |
| `CONFIG_GRAFT_DEBUG` | your environment | no | set to anything but empty, each program prints `config-graft: running <phase>` before each phase |
| `createIfMissing` | `fileFormat`, `cfprefsdExportImport` | no | `1` when a missing or empty target (or a domain that does not exist) is created, empty when it is left alone |
| `decodeEncodeFlags` | `fileFormat` | no | an array of `--decode` and `--encode`, each with its program, for the phases that are set |
| `cfprefsdDomain` | `cfprefsdExportImport` | no | the entry's `cfprefsdDomain` |
| `scratch` | `cfprefsdExportImport` | no | the export `checkTargetPhase` wrote, which the graft writes and `importPhase` imports |
| `removing` | `directoryTree` | no | `1` when `source = null` removes what was applied |
| `procDirectory` | `runningProcesses` (Linux) | no | where `skipIfRunning` finds the running processes, `/proc`: each one's name is in `<pid>/comm` |
| `restartIfChanged` | `runningApps` (Darwin) | yes | an array of the bundle ids in `restartIfChanged` |
| `quitTimeout` | `runningApps` (Darwin) | no | the seconds each app has to quit |
| `asUser` | `runningApps` (Darwin) | no | the user whose apps are asked about, quit and relaunched; empty under home-manager, which runs as that user |
| `quitApps` | `runningApps` (Darwin) | no | an array of the apps `quitPhase` quit |
| `unit` | `systemdService` (NixOS) | no | the entry's `systemdService` |
| `basePath` | `systemdService` (NixOS) | no | where a DESIRED outside the store keeps its BASE, `/var/lib/config-graft/base/<format>/<BASE key>` |
| `privateCopy` | `systemdService` (NixOS) | no | what the paths of the copies of DESIRED and BASE start with, `/run/config-graft-<format>-<BASE key>` |
| `hostRoot` | `systemdService` (NixOS) | no | the root of the system's own view of its files, `/proc/1/root` |
| `copyOwner` | `systemdService` (NixOS) | no | an array of the `install` flags that give a copy to the service's user; empty for a service that runs as root |
| `serviceUser` | `systemdService` (NixOS) | no | an array of the command `asServiceUser` puts before its own: one that refuses, until the service's user is known; empty for a service that runs as root in no group of its own, and on a dry run |
| `in` | decode and encode | no | the phase's input file, also `$1`: the target's bytes as read, or the encoded bytes a second decode checks (decode), or the merged document (encode) |
| `original` | decode and encode | no | the target's bytes as read, also `$2`; an empty file on a first apply; the encoded bytes when decode checks them |
| `out` | decode and encode | no | the file to write the phase's output to, in the program's temporary directory (not the build's `$out`) |
| `targetResolved` | decode and encode | no | the file the write lands on, under `followSymlinks` |
| `firstApply` | decode and encode | no | `1` when there is no target yet, otherwise `0` |

## The functions a phase may call

Each is defined by a builder, before the first phase runs:

- `info <text>` and `warn <text>`: print a line under the `config-graft:` prefix, `warn`'s to stderr.
- `run <command> ...`: run a command, or on [a dry run](#a-dry-run) print it.
- `merge`: graft DESIRED into the target (for a domain, into the export) through `run`. `merge check` only asks whether that would change it, with config-graft's `--check`, also on a dry run: 0 when nothing would, 3 when something would, anything else when it can't tell.
- `detectChange`: ask `merge check`, unless `$changed` is empty already, and empty it when nothing would change.
- `readTarget`: export a domain again; for any other entry it does nothing.
- `appliedToTarget`: whether the BASE link was applied to this `target`.
- `baseFromLink`: what `basePhase` does with the link.
- `asServiceUser <command> ...`: only for an entry with `systemdService`, run a command [as the service's user](#at-a-services-start-who-runs-what).
- `runAsUser <command> ...`: only on Darwin, run a command as `asUser`, in that user's session at the screen; under home-manager, as it is.

So a `graftPhase` of your own that does something about the merge can still leave the merge itself to `merge`. This one is for a file or a directory. A domain's merge only reaches its export, so its `graftPhase` leaves out the `reloadDue` line, which `importPhase` has:

```nix
reconciler = _: {
  graftPhase = ''
    if [[ -n $reloads ]]; then
      detectChange
    fi
    if [[ -n $changed ]]; then
      merge || { warn "$target was not merged"; exit 1; }
      reloadDue=$reloads
    fi
  '';
};
```

## What an override can break

An override may change anything but a dry run, including what the module's own rules rest on. It may not move the entry: `target`, `unit`, `baseKey`, `baseLinkPath` and `basePath` say where the entry lives, and a function that changes one fails the build. Change the entry's own options (`target`, `systemdService`) instead. One that replaces a phase, or takes it out of `phases`, can turn a safety step off, and nothing warns. Keep the default in your own text (`old.graftPhase + ...`), or use a hook, to keep the step. What each protects:

- `guardPhase` and `quitPhase` keep the merge from running under an app that would overwrite it.
- `checkTargetPhase` keeps a file only the app may create from being created, and a failed or empty `defaults export` from being imported over the whole domain ([#59](https://github.com/thanegill/config-graft/issues/59)).
- `basePhase` decides what is pruned. A BASE that is not what was last applied to this target prunes keys the app owns, or never prunes.
- `graftPhase` must fail when its graft fails: what follows imports a domain and records the next BASE, which only a merge that succeeded may. It must also merge nothing when `$changed` is empty: `quitPhase` has then found nothing to change and left the `restartIfChanged` apps open, and the phase runs all the same.
- `releasePhase` is the only thing that relaunches an app `quitPhase` quit.
- Under home-manager, `recordPhase` registers BASE's link with Nix. A link Nix does not know loses its BASE to a garbage collection, and what you drop from the entry afterwards is no longer pruned.

`runtimeInputs` replaced as a whole, rather than added to with `old.runtimeInputs ++ [ ... ]`, takes the platform's own tools away with it.

## A dry run

With `--dry-run` as its second argument, after the link, `bin/reconcile` prints each command it would run instead of running it, and writes, links and deletes nothing. Without a link, give an empty one: `bin/reconcile '' --dry-run`. An option in the link's place, a second argument other than `--dry-run`, or a third one is refused with exit status 2, before any phase runs. home-manager's dry run passes it, and `nixos-rebuild dry-activate`; a service's start never does, and nix-darwin has no dry run. Every reconciler takes it: it is read before any phase runs, and `$dryRun` is read-only from then on, so no override can lose it.

It covers the commands a phase runs through `run`, as the built-in phases do for each one that changes something. A hook you fill in or a phase you change runs on a dry run too, so put `run` in front of each command that changes something: `run systemctl reload app.service`. A command with a redirection needs a test of `$dryRun` instead, since the shell opens the file before `run` sees the command. The checks still run, so a dry run says when an entry would be skipped.

## What restarts a service

A NixOS service with an entry tied to it restarts on a switch that changes the entry's drop-in. That holds:

- a hash of what the entry says, worked out during evaluation: its `settings` with their `_keep` markers, or its `source`; its `args`, `target` and `format`; its `decode` and `encode`; and each attribute, phase and hook your `reconciler` changes. It is a hash of values, so the order of keys, comments and equal definitions merged from several files don't count, but `1` and `1.0` differ, as do two orders of a list. A store path counts as it is written.
  - So a `source` built by a derivation (`pkgs.runCommand`, `pkgs.formats.json`, ...) restarts the service whenever its store path changes, which most nixpkgs updates do, even when it holds the same document. A path literal (`source = ./app.json`) counts by its contents.
  - A default phase your `reconciler` extends (`old.graftPhase + ...`) counts as the text it then is, so a config-graft release that changes that phase restarts the service.
- where the merge runs from, `/etc/config-graft/start/<format>/<BASE key>` (with a `+` for each `\` in the key), a path that stays the same whatever it links to.

But for those two, a switch that only updates config-graft, or the tools it or the entry's `format` generator uses, restarts nothing: the next start of the service runs the new ones. A tool the entry itself names, by a store path in its text (`${pkgs.gzip}/bin/gzip`) or in `runtimeInputs`, is part of what the entry says, so an update of it does restart the service.

## A file in a wrapper: `decode` and `encode`

Some apps wrap a document that is otherwise plain JSON, YAML, TOML, plist or XML in something config-graft can't parse: compression, a comment banner, a version header. Set the entry's `decode` and `encode` options, and its reconciler, whose `decodePhase` and `encodePhase` they are, builds them into two programs, `bin/decode` and `bin/encode`, which its graft passes to config-graft as `--decode` and `--encode` ([formats.md](formats.md#a-file-in-a-wrapper---decode-and---encode)). The unwrap, the merge and the rewrap all happen inside config-graft's own pass, so an app that saves the file meanwhile is read and decoded again rather than overwritten.

```nix
home.managedJson.".mozilla/firefox/default/search.json.mozlz4" = {
  settings.engines = [ { id = "bing"; _metaData.hidden = true; } ];
  mergeKeys = [ "engines=id" ];
  decode = ''
    ${lib.getExe pkgs.mozlz4a} -d "$in" "$out"
  '';
  encode = ''
    ${lib.getExe pkgs.mozlz4a} "$in" "$out"
  '';
};
```

- Name each tool by its store path, as above. Only coreutils and the reconciler's own tools are on `PATH`, and nothing catches a bare `gzip` at build time: the merge fails when it runs, and leaves the target as it is.
- Both read their input from `$in`, which is also `$1`, and write their output to `$out`. The target's bytes as read are `$original`, also `$2`, in both.
- Decode runs on every merge of a target that holds something. Its input is the target's bytes as read, so `$in` and `$original` are one file, and it writes the document to merge.
- Decode runs once more after an encode, to check it: config-graft writes the encoded bytes only if they decode back to the merged document, and otherwise fails the merge and leaves the target as it is ([formats.md](formats.md#the-encode-check)). `$in` and `$original` are then the encoded bytes, while `$target` still holds the old ones, so a decode must read `$in`, never `$target`. `args = [ "--no-encode-check" ]` turns the check off, for a pair that is not meant to undo each other.
- Encode runs only for a merge that changes the file. Its input is the merged document, and it writes the bytes to write. It can put back what decode set aside from `$original`, which is an empty file on a first apply, when `$firstApply` is `1` (otherwise `0`).
- `$out` is a path in the program's own temporary directory, which does not exist until the shell writes it. It is not a derivation's output, which `$out` usually means in Nix: the two run when the reconciler does, not when it is built.
- Both also see `$target`, `$targetResolved` (the file the write lands on, under `followSymlinks`), `$format`, and the reconciler's `$desired`, `$base` and `$dryRun`. Each runs in a private temporary directory of its own, removed afterwards, under errexit, nounset and pipefail.
- What either prints to stdout goes to stderr, so a stray `echo` shows in the log instead of in the file. A program that fails, or leaves its output file missing or empty, fails the merge and leaves the target as it is.
- `decode` needs `encode`, or the build fails: a merge would otherwise replace the wrapped file with the plain document. To do that on purpose, set `encode` to `cat -- "$in" >"$out"` and add `--no-encode-check` to the entry's `args`; a decode that can't read the plain document then fails the next merge, so drop `decode`, `encode` and that flag after that one. `encode` alone is fine.
- Two files that set one entry's `decode` (or `encode`) differently fail the build.
- In a `reconciler`, each phase has `pre*` and `post*` hooks too (`preDecode`, `postEncode`, ...). A hook set without its phase fails the build, and a program whose phase is unset is not built.
- They run as the merge does: as the activating user, or, with `systemdService`, as the service's user. A directory entry has neither option, and a `cfprefsdDomain` entry that sets one, or either kind's `reconciler` that sets one of the phases, fails the build: there is no file to decode or encode.
- Only the target goes through them: DESIRED and BASE are plain documents. To change what DESIRED holds at build time, build it yourself and pass it as `source`.

A gzipped JSON file (NixOS):

```nix
environment.managedJson."/var/lib/app/config.json.gz" = {
  settings.theme = "dark";
  decode = ''
    ${lib.getExe pkgs.gzip} -dc "$in" >"$out"
  '';
  encode = ''
    ${lib.getExe pkgs.gzip} -cn "$in" >"$out"
  '';
};
```

JSON under a `//` banner the app writes, kept as it is, or defaulted on a first apply:

```nix
environment.managedJson."/var/lib/app/app.json" = {
  settings.theme = "dark";
  decode = ''
    if [[ $(head -c 2 -- "$in") == // ]]; then
      tail -n +2 -- "$in" >"$out"
    else
      cp -- "$in" "$out"
    fi
  '';
  encode = ''
    banner='// generated by example-app; do not edit'
    if [[ $firstApply == 0 && $(head -c 2 -- "$original") == // ]]; then
      banner=$(head -n 1 -- "$original")
    fi
    { printf '%s\n' "$banner"; cat -- "$in"; } >"$out"
  '';
};
```

Deluge's `core.conf` is the banner case with a JSON version header (`{"file": 1, "format": 1}`) in place of the comment line: decode drops the header object, and encode puts the original's back.

A gzipped TOML file whose DESIRED needs an unquoted datetime, which `pkgs.formats.toml` can't write: build DESIRED with `pkgs.runCommand` and pass it as `source`, and share the gzip pair, a plain attribute set, between the entries that need it.

```nix
let
  gzip = {
    decode = ''
      ${lib.getExe pkgs.gzip} -dc "$in" >"$out"
    '';
    encode = ''
      ${lib.getExe pkgs.gzip} -cn "$in" >"$out"
    '';
  };
in
{
  environment.managedToml."/var/lib/backup/backup.toml.gz" = gzip // {
    source = pkgs.runCommand "backup.toml" {
      generated = (pkgs.formats.toml { }).generate "backup.toml" {
        window.start = "2026-01-01T02:00:00Z";
      };
    } ''
      sed '/^\[window\]$/,/^\[/ s/^start = "\(.*\)"$/start = \1/' "$generated" > $out
    '';
  };
}
```

## Examples

Entries for real apps. Each is also in an [example flake](../examples/README.md), and the tests run it as written here.

### AdGuard Home: check a merge before it is written

A `preGraft` that has the app check the merge first, and leaves the file alone when the app refuses it.

```nix
services.adguardhome.enable = true;
environment.managedYaml."/var/lib/AdGuardHome/AdGuardHome.yaml" = {
  systemdService = "adguardhome";
  settings.dns.upstream_dns = [ "https://dns.quad9.net/dns-query" ];
  reconciler = _: {
    preGraft = ''
      # The merge as it will be written, in a private file of the service's user that
      # is removed when the run ends. AdGuard Home's check rewrites the file it reads,
      # so it never gets the real one.
      candidate=$(asServiceUser mktemp)
      tempFiles+=("$candidate")
      config-graft "$format" "$target" "$desired" "$base" "''${configGraftArgs[@]}" --stdout |
        asServiceUser tee -- "$candidate" >/dev/null

      # `exit 0` skips the entry, so DNS keeps running on the old settings. `exit 1`
      # would keep the service from starting instead.
      if ! asServiceUser ${lib.getExe config.services.adguardhome.package} --check-config -c "$candidate"; then
        warn "Leaving $target alone: AdGuard Home refuses the merged settings"
        exit 0
      fi
    '';
  };
};
```

- Leave `services.adguardhome.settings` unset. With it set, the NixOS module writes the file itself at each start, before this merge.
- A refusal is a warning in the service's journal (`journalctl -u adguardhome`). The service starts, so the switch reports nothing.
- AdGuard Home rewrites the file from its web interface, so it is merged when the service starts, and a change to the entry restarts it. The check runs there too, as the service's user.
- The check refuses a value of the wrong type (a `dns.port` that isn't a number) and a file from a newer AdGuard Home. It accepts an upstream address that doesn't work and a misspelt `upstream_mode`.
- Before the setup page has been finished there is no file, and nothing is merged. The first merge is at the next start after it.

### macOS Dock: restart it only when its settings changed

A `reloadPhase` that has an app read its preferences again, under home-manager.

```nix
home.managedPlist."com.apple.dock" = {
  cfprefsdDomain = "com.apple.dock";
  settings = {
    autohide = true;
    show-recents = false;
  };
  reconciler = _: { reloadPhase = "/usr/bin/killall Dock || true"; };
};
```

- The Dock reads these preferences as it starts, and macOS starts it again as soon as it quits. That is also why this isn't a `restartIfChanged`, which waits to see the app closed and could time out waiting.
- `|| true` is for a session with no Dock, over ssh say, where `killall` fails and would fail the activation.
- A setting changed in System Settings that the entry doesn't manage stays as it is.

### Obsidian: leave a vault that isn't there alone

A `preCheckTarget`, a hook only `reconciler` reaches, that skips the entry when the folder the app's file belongs in is missing: not synced yet, or on a disk that isn't mounted. Without it the merge would create the folders and the file, and leave something that looks like an empty vault.

```nix
home.managedJson."Vault/.obsidian/app.json" = {
  settings.alwaysUpdateLinks = true;
  skipIfRunning = [ "md.obsidian" ];
  reconciler = _: {
    preCheckTarget = ''
      vault=''${target%/.obsidian/*}
      if [[ ! -d $vault ]]; then
        warn "Leaving $target alone: there is no vault at $vault"
        exit 0
      fi
    '';
  };
};
```

- This entry is for macOS. On Linux `skipIfRunning` takes process names, and nixpkgs' Obsidian runs as `electron`, as many other apps do.
- `skipIfRunning` is asked first. Obsidian saves its settings while it is open, so the entry is merged by a switch made while it is closed.
- Obsidian counts as running whichever vault it has open.
- A vault made later is merged by the next switch, whether or not the entry changed.

### Chromium: ask the app's own lock whether it is running

A `postGuard` for an app that `skipIfRunning` is too coarse for. Every Chromium has the same process name, so it couldn't tell this profile, started with `chromium --user-data-dir="$HOME/.config/chromium-work"`, from another that is open. The lock Chromium keeps in each data directory can.

```nix
home.managedJson.".config/chromium-work/Default/Preferences" = {
  settings = {
    bookmark_bar.show_on_all_tabs = true;
    download.prompt_for_download = true;
  };
  reconciler = _: {
    postGuard = ''
      # A link to `<host>-<pid>`, which Chromium makes in the data directory it has
      # open and a crash leaves behind.
      lock=$(readlink "''${target%/Default/*}/SingletonLock" || true)
      host=''${lock%-*} pid=''${lock##*-}
      if [[ -n $lock && $host != "$(uname -n)" ]]; then
        warn "Leaving $target alone: Chromium on $host has the profile open"
        exit 0
      elif [[ -n $lock ]] && kill -0 "$pid" 2>/dev/null; then
        warn "Leaving $target alone: Chromium has the profile open, as process $pid"
        exit 0
      fi
    '';
  };
};
```

- A lock from another host, on a home directory they share, always skips: its process can't be looked for from here. If that Chromium crashed, open the profile once and let Chromium unlock it.
- After a crash or a reboot, another process may have the number in the lock. The entry is then skipped although Chromium is closed, until the profile is opened and closed again.
- A Chromium that starts right after the check can still overwrite the merge.
- On macOS and Windows, Chromium guards some preferences against changes from outside (the home page, startup pages, the search engine and extensions among them); on Linux it doesn't by default. Set those with a policy instead.
