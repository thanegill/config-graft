# Nix modules

The flake ships modules for home-manager, NixOS and nix-darwin. Each format gets a `managed<Format>` option. Every entry reconciles its `settings` (or `source`) into a live file on each activation: keys the app wrote are kept, and keys you drop are pruned against BASE, what the entry applied last, which each entry keeps ([below](#where-base-is-kept)).

For a complete, working `flake.nix` per platform, start with [`examples/`](../examples).

## What the flake exposes

- `homeManagerModules.default`: `home.managed{Json,Plist,Yaml,Toml,Xml}` and `home.managedDirectory`. Targets are relative to `$HOME`: an absolute target under it is taken relative to it, as in `home.file`, and one outside it fails evaluation. The entries run after `linkGeneration`, so an entry moved from `home.file` finds its old store link already removed.
- `nixosModules.default` and `darwinModules.default`: `environment.managed*` with absolute targets, reconciled during system activation, after `/etc` is set up. On NixOS a file entry can be tied to a service, and merged only while it is stopped ([below](#entries-tied-to-a-service-nixos)).
- `overlays.default` (optional): adds the `config-graft` CLI to `pkgs`. The modules don't need it, since they run the flake's own build by store path.

## Every entry

- The attribute name is the target path; set `target` to use a different one. Under NixOS and nix-darwin the target must be an absolute path, or the build fails (a `cfprefsdDomain` entry, which ignores `target`, is exempt). A name may hold a space or other characters a store path can't, such as the space in `Application Support`.
- Two entries that reconcile one target, or one `cfprefsdDomain`, fail the build, even in different formats. Each would reconcile against its own BASE: a key both set flips on every activation, and a key moved between them is pruned by one and re-added by the other. Set the keys in one entry; the module system merges `settings` from several modules into it. Targets are compared as written, so `app.json` and `./app.json` are not caught, and neither is a file entry inside a managed directory, a home-manager domain spelled two ways (`-g` and `NSGlobalDomain`), or a cfprefsd entry beside a file entry on its domain's plist.
- Each entry's BASE link is named from the entry's name with nixpkgs' `escapeSystemdPath`. Two names that simplify to the same path (once `.`, `//` and a leading or trailing `/` are resolved) fail the build, as does a name that is `.` or holds a `..` that can't be resolved.
- The modules define nothing in `home.file` or `environment.etc`, so an entry's `settings` or `source` may read `config.home.file` (or `config.environment.etc`).
- `package` is the config-graft build for this entry. The default for every entry is `home.managed.package` (or `environment.managed.package`), which defaults to this flake's own build.
- `source` is a path literal (`./app.json`, which is copied into the store) or a path inside the Nix store, such as a derivation or a file in one. A string naming a path outside the store fails evaluation: BASE is a link to what was applied, and would be the live file itself, so nothing dropped from it would ever be pruned. A store symlink pointing out of the store, such as home-manager's `mkOutOfStoreSymlink` makes, has the same problem and is not caught. A NixOS entry with `systemdService` set and `mode = "startPath"` is the exception: its BASE is then a copy in a file beside the target, so it may name a runtime path.
- `skipIfRunning` and `restartIfChanged` handle an app that rewrites its own configuration while it runs, whose write between config-graft's read and its write would otherwise be lost. See below.
- `preGraft` and `postGraft` are shell run just before and just after the entry's merge ([below](#hooks-around-the-merge-pregraft-and-postgraft)), and `onChange` is shell run once a merge that changed the target is done ([below](#after-a-merge-that-changed-something-onchange)).
- `reconciler` changes the derivation that reconciles the entry, for what no other option does ([below](#what-activation-runs-the-reconciler), and [reconciler.md](reconciler.md)).

### An app that is running: `skipIfRunning` and `restartIfChanged`

An app that keeps its settings in memory writes them back over a merge made while it runs, or never reads it. Which option to set depends on the app:

- `restartIfChanged` (Darwin) for an app nothing is lost by quitting and opening again, such as MeetingBar.
- `skipIfRunning` for one you don't want closed, such as an editor or a browser, and for desktop apps on Linux. A skipped entry is merged only by a later switch made while the app is closed.
- Neither for an app that watches its file and loads what changes.
- [`onChange`](#after-a-merge-that-changed-something-onchange) for one that reads its settings again when told to, or that something else starts again, such as the Dock.
- [`systemdService`](#entries-tied-to-a-service-nixos) for a service on NixOS.

Both options are for apps, and on Darwin a launchd service isn't one. For a service that only reads its settings, restart it in `onChange`: `/bin/launchctl kickstart -k "gui/$UID/<label>"` under home-manager, or `system/<label>` for a daemon under nix-darwin. That isn't safe for a service that writes its settings as it stops, since it stops after the merge.

#### `skipIfRunning`

`skipIfRunning` is a list of apps, by bundle id on Darwin and by process name on Linux. While any of them is running, activation skips the entry with a warning and leaves it untouched until the next activation.

On Darwin:

- `osascript -e 'id of app "Obsidian"'` prints an app's bundle id. What no id holds, such as a quote or a slash, fails the build. The app's name in place of its id builds, and gets the warning below at activation.
- Each app is asked about through AppleScript, which never opens it. Only the activating user's own apps are seen, and for a nix-darwin entry those of `system.primaryUser`, which must be set.
- An id macOS doesn't know gets a warning, and the entry goes on as if the app weren't running: the id is misspelt or is the app's name, the app isn't installed, or it is a launchd service's label, which looks like a bundle id and isn't one. `restartIfChanged` does the same.
- When there is no telling, the entry is skipped. That includes an activation over ssh or with nobody logged in at the screen, if it can't see any app.
- A command-line program has no bundle id. Check for it in a [hook](#hooks-around-the-merge-pregraft-and-postgraft).

On Linux:

- Names are matched exactly, case included, as `pgrep -x` matches them, against every user's processes. The kernel keeps 15 bytes of a name, so a longer one is cut to match.
- A name that nothing runs as goes unnoticed, so find it with `pgrep -l <part of the name>` while the app is open. Many Electron apps from nixpkgs share the name `electron`; for one of those, write a check of your own in a hook, as [this one for a Chromium profile](reconciler.md#chromium-ask-the-apps-own-lock-whether-it-is-running) does.
- A `pgrep` that fails also skips the entry.

On both:

- A skip is checked for on every activation, whether or not the merge would change anything.
- The check narrows the race rather than closing it: an app that starts after the check, or writes while the reconcile runs, can still lose a write.

#### `restartIfChanged`

`restartIfChanged` takes bundle ids and quits the app instead of skipping, when the merge would change something. It is Darwin only: macOS has one way to ask any app to quit and to open it again, and Linux has none that every app supports.

- Each listed app that is running is asked to quit through AppleScript (`osascript`) and given `quitTimeout` seconds (default 10) to exit. The entry is reconciled, and the apps that were running are relaunched in the background, even when the reconcile fails.
- The merge is tried first (`config-graft --check`). If it would change nothing, no app is quit and nothing is written, and the entry is recorded as applied. If the merge can't succeed (a target that doesn't parse, say), the entry fails there with config-graft's error, and no app is quit.
- Only what the app has saved is compared. A setting changed in the app and not yet written to its file is put back by a later switch.
- An app is never force-killed. If one doesn't exit in time, the quit fails, or the running check fails, the entry is skipped with a warning, and the apps it asked to quit that have exited are relaunched. One still running (behind a save dialog, say) is left alone, and isn't relaunched if it quits later.
- `skipIfRunning` is checked first and skips without quitting anything. A home-manager dry run only reports what it would quit, and only when the merge would change something.
- The first quit asks for the Automation permission: Darwin prompts, naming the app that runs the activation (your terminal, say) and the app being quit. Until it is allowed under System Settings > Privacy & Security > Automation, the entry is skipped.
- A nix-darwin entry quits and relaunches the app as `system.primaryUser`, which must be set. Setting `restartIfChanged` on a non-Darwin host fails the build.

### Where BASE is kept

BASE is the DESIRED an entry last applied successfully. Each entry keeps its own, as a link into the Nix store that its reconciler replaces once every part of a merge has succeeded:

- on NixOS and nix-darwin, `/nix/var/nix/gcroots/config-graft/<format>/<entry>`, which root owns;
- under home-manager, `~/.local/state/config-graft/base/<format>/<entry>` (or under `$XDG_STATE_HOME`), registered with Nix as a garbage collector root.

The link points at a store directory whose `base` is that DESIRED (less the keys marked [`_keep`](#keys-config-graft-never-removes-_keep)) and whose `target` names the file, domain or directory it was applied to, and garbage collection keeps it. It belongs to no generation, so it says what the target last got whatever was activated in between: a `switch`, `nixos-rebuild test`, a reboot into a generation `nixos-rebuild boot` installed, or a rollback to a generation built with this release or later. An entry that has no link yet, on a first switch, merges with no BASE, which prunes nothing. A NixOS entry whose `source` is outside the store keeps a copy instead ([`mode = "startPath"`](#mode--startpath)).

**BASE belongs to its target.** An entry you point at another `target` or `cfprefsdDomain` starts fresh there: that merge says so, takes no BASE and prunes nothing, and the one after prunes as usual. What the entry applied to the old target stays in it. Targets are compared as written, a home-manager file's under the home directory, so another spelling of the same path, or a home directory that moved, starts fresh too. The same goes for the BASE a NixOS entry with a runtime `source` keeps at its [`basePath`](#mode--startpath).

Each activation removes the links of entries that are no longer declared. If a target outlives the disk its link is on (a home directory without its `~/.local/state`, say), the next merge has no BASE.

Earlier releases kept BASE in the generation, and nothing migrates it: the first switch after upgrading merges every entry with no BASE, so a key dropped from `settings` (or a file dropped from a `managedDirectory` `source`) in that switch is not pruned. Make it a switch that changes no managed settings, or remove what it drops by hand. A generation from an earlier release knows nothing of the links, so the switch forward after a rollback to one prunes against what this release last applied.

### When an entry fails, or is skipped

An entry that fails to reconcile fails the activation. Under home-manager the activation stops there. Under NixOS and nix-darwin every other entry is still reconciled first, and the activation then reports the failure.

An entry that fails, or that the activation skips with a warning (an app in `skipIfRunning` that is running, or no telling whether it is, a blocked `restartIfChanged`, a failed or empty `defaults export`), keeps its BASE as it was, and the entries that succeeded beside it record theirs. So the next activation that reconciles the entry still prunes what was dropped in the meantime.

On NixOS, an `"activation"` entry with a `systemdService` that failed, or was skipped, while the switch had its service stopped is left alone again at later switches, since nothing restarts the service for an entry that did not change. Those switches warn that it is still not applied and exit 0. Stop the service and switch again to apply it. The warning compares the entry with what its BASE link says was last applied, `args`, `reconciler` and `_keep` markers included, by [the hash that restarts the service](reconciler.md#what-restarts-a-service), so an update that restarts nothing brings none, and neither does an entry whose missing target its app has yet to create. It also shows, wrongly, for an entry with nothing to write (`settings = null`, or `settings` that only hand keys over) whose target was missing at its first switch: once the app creates the file, every switch warns until one finds the service stopped.

### What activation runs: the reconciler

Each entry is reconciled by a derivation of its own, its reconciler, built with your nixpkgs. Activation runs its `bin/reconcile`, handing it the entry's BASE link, and a `"startPath"` entry's service runs it as an `ExecStartPre=`. The reconciler holds the entry's settings as derivation attributes, under the options' own names but for `configGraftArgs`, and its steps as shell phases, and the entry's `reconciler` option can change any of them.

The reconciler is its own part of config-graft, which the modules only build and run: [reconciler.md](reconciler.md) covers how it is built, its attributes and phases, the safety steps an override can turn off, and a file in a wrapper (`decode` and `encode`).

`reconciler = old: { ... }` is applied with `overrideAttrs` to the reconciler the module builds from the entry's other options, so `old` holds its attributes and phases (`old.postGraft` is the `postGraft` option's text). Use it for what no option does, such as a check of your own that skips the entry: every phase has a `pre*` and a `post*` hook to fill in, and may be changed itself. It takes only a function, and one that changes where the entry lives (`target`, `unit`, `startPath`, `baseKey`, `baseLinkPath` or `basePath`) fails the build: those come from the entry's own options. An entry takes one `reconciler`: a second definition fails the build, naming both files.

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

This one, for macOS, skips an Obsidian vault that isn't there, which a merge would otherwise create. (On Linux `skipIfRunning` takes process names, and nixpkgs' Obsidian runs as `electron`.) `preCheckTarget` runs in every entry, a `"startPath"` one included, and before `restartIfChanged` quits anything. [reconciler.md](reconciler.md#examples) has more entries for real apps.

The guard reads `CONFIG_GRAFT_OSASCRIPT`, `CONFIG_GRAFT_OPEN`, `CONFIG_GRAFT_LAUNCHCTL`, `CONFIG_GRAFT_SUDO`, `CONFIG_GRAFT_ID` and `CONFIG_GRAFT_SLEEP` to locate the tools it runs. home-manager's activation runs in your environment, so leave these unset: one set in your shell replaces that tool for the whole activation. Every message starts with `config-graft:`, under home-manager too, and warnings go to stderr.

### Hooks around the merge: `preGraft` and `postGraft`

```nix
home.managedJson.".config/app/config.json" = {
  settings.theme = "dark";
  postGraft = ''
    run install -D -m 600 -- "$target" "$HOME/.local/state/app/last-merged.json"
  '';
};
```

This one keeps a copy of what each merge left, to compare with what the app writes later. What an app has to do after a change, such as reading its settings again, belongs in [`onChange`](#after-a-merge-that-changed-something-onchange).

- Both run on every merge, whether or not it changes the file, and neither runs for an entry that is skipped (`skipIfRunning`, a running service, a missing target the app must create).
- They run in the merge's own shell, under errexit, as the user the merge runs as: the activating user, or a `"startPath"` entry's service's. They can read `$target` and the other variables listed in [reconciler.md](reconciler.md#the-variables-a-phase-reads).
- A `preGraft` that fails fails the entry before anything is merged. A `postGraft` that fails fails it after the merge, whose BASE is then not recorded, so the next merge prunes against what was applied before.
- `exit 0` in `preGraft` skips the entry: nothing is merged or recorded, the activation or the service's start goes on, and the next run tries again. By then `restartIfChanged` has quit its apps, which are relaunched, so put a check that skips such an entry in `preCheckTarget`, a [`reconciler`](#what-activation-runs-the-reconciler) hook that runs before them. In `postGraft` it is no skip, since the merge is already written, but it leaves BASE unrecorded as a failure does.
- They run on a dry run too, so put `run` in front of each command that changes something: a dry run then only reports it.
- For a `cfprefsdDomain` entry, `postGraft` runs before the merged domain is imported.
- Name each tool by its store path, as above. Only coreutils and the entry's own tools are on `PATH`, and a tool that is missing there is found out only when the hook runs, not when it is built.
- [reconciler.md](reconciler.md#examples) has a `preGraft` that lets AdGuard Home refuse a merge before it is written.
- The hooks of an entry set in several files all run, in the order the module system merges them.

### After a merge that changed something: `onChange`

`onChange` is shell that runs once the entry's merge is done, only when the merge changed the target, as home-manager's `home.file.<name>.onChange` does for a file. Use it to tell an app to read its settings again.

- It runs last: a `cfprefsdDomain` is imported by then, and the merge is recorded as applied.
- If a step between the merge and `onChange` fails (your `postGraft`, or recording the merge), it still runs, since the next merge would find nothing to change. It runs before the apps `restartIfChanged` quit are relaunched, and the entry fails with that first failure. An `exit 0` in `postGraft`, or an interrupt after the merge, doesn't lose it either.
- It isn't run when the merge itself, or a domain's import, fails or is interrupted, nor for an entry that is skipped. A dry run only says that it would run.
- A change is one of the document's values, not of its layout: a file that already has every value isn't written. For a `managedDirectory` it is a file's contents, or an attribute config-graft manages on it.
- An entry with `onChange` is compared first (`config-graft --check`), and merged only if that finds a change. An app that saves between the two can at most make `onChange` run for a change the app has just made itself. When nothing would change, `preGraft` and `postGraft` still run, and BASE is recorded.
- One that fails fails the entry, but isn't run again: the merge is applied, so the next one changes nothing. Put `|| true` after a command that may fail.
- A `"startPath"` entry's runs as the service's user, before root records the merge as applied and before the service starts. One that fails keeps the service from starting and BASE as it was. The next start finds nothing to change, so it records the merge, without running `onChange`, and starts the service.

### `nixos-rebuild dry-activate` (NixOS)

`nixos-rebuild dry-activate` runs config-graft's activation too, and it changes nothing: each entry is checked as a switch would check it, and every write, link or delete is reported instead, as `config-graft: would run ...` (the graft, the BASE it would record), and each link of a removed entry as `config-graft: would remove ...`. An entry whose service is running is reported as left alone, and as not applied yet if BASE says so; a real switch stops the service first if the entry changed, and merges it. A command in a hook or a phase you set is reported only when it goes through `run` ([reconciler.md](reconciler.md#a-dry-run)). nix-darwin has no dry activation, and a `"startPath"` entry's merge runs only when its service starts.

### Removing an entry

Removing an entry forgets it: what it applied stays where it is. To take it out, remove it by hand, or keep the entry for one more activation with `settings = null` (`source = null` for `managedDirectory`; for a file entry built from `source`, drop `source` and set `settings = null`):

```nix
# 1. declared:          home.managedJson.".config/app/config.json".settings = { theme = "dark"; };
# 2. one switch with:   home.managedJson.".config/app/config.json".settings = null;
# 3. then delete the entry; `theme` is gone from the file and the app's own keys stay.
```

- A `null` entry is reconciled against an empty document, so every key or file still holding what the entry last applied is pruned, and whatever the app or user wrote stays.
- It goes through the normal reconcile, so `skipIfRunning`, `restartIfChanged`, `followSymlinks` and the cfprefsd export and import apply as usual; `manageRoot` is ignored.
- A target or domain that doesn't exist is left alone rather than created, and a YAML file left with no keys becomes `{}`.
- The empty document is then the entry's BASE, so the next activation has nothing left to remove, and the entry can be deleted.
- An entry declared for the first time has no BASE, so `settings = null` there removes nothing.
- If the entry is skipped or fails, it keeps its BASE and the next activation tries again, so delete the entry only once an activation has reconciled it.
- `settings = {}`, the default, is different: it makes the entry inactive, so nothing is merged or removed. Unlike removing the entry, it keeps BASE: settings you add back later prune what the entry applied before.

## File entries

Each JSON, plist, YAML, TOML or XML entry takes:

- `settings`: freeform data to reconcile into the target, or `null` to remove what the entry last applied ([Removing an entry](#removing-an-entry)).
- `source`: a pre-built file instead of `settings`, from any generator, template or derivation. The two are mutually exclusive, and an entry with neither is inert.
- `format`: a `pkgs.formats`-style generator used to build `settings`, for a validating or specially configured type. It defaults to `pkgs.formats.<format>`, except for YAML, which defaults to `pkgs.formats.yaml_1_2`: config-graft reads YAML 1.2, and nixpkgs' `yaml` writes 1.1, which leaves a string such as `"1e3"` or `"0o17"` unquoted, so it would reach the target as a number.
- `followSymlinks`: when the target is a symlink, write the file it resolves to (`--follow-symlinks`), for a target linked to a file kept elsewhere, such as a dotfiles checkout. Without it, an activation that would change a symlinked target fails rather than replacing the link; one with nothing to change still succeeds. A link into `/nix/store` can't be written through even with it set. It is ignored for a `cfprefsdDomain` entry.
- `mergeKeys`: a list of `--merge-key` specs, so the records of an array of objects are matched by a field and merged in place, rather than an edited record being kept beside DESIRED's copy ([Keyed lists](arrays.md#keyed-lists---merge-key)). `"name"` keys every array of objects that has one; `"servers=name"` only the array at that path, written with the format's separator (`:` for plist, `/` for XML). A `cfprefsdDomain` entry passes them too.
- `decode` and `encode`: shell that unwraps the file before the merge and wraps it again after, for an app that compresses its file or writes a banner or header config-graft can't parse ([reconciler.md](reconciler.md#a-file-in-a-wrapper-decode-and-encode)). A `cfprefsdDomain` entry takes neither.
- `args`: the config-graft flags every merge of the entry passes, one argument per element, as `config-graft <format> --help` lists them ([Flags: `args`](#flags-args)).

```nix
home.managedJson.".config/app/config.json".settings = {
  theme = "dark";
  editor.fontSize = 14;
};
```

A target the first activation creates (a `cfprefsdDomain` entry creates none) is a new file owned by the user the activation runs as: root under NixOS and nix-darwin, so a service running as another user can't write it. The new file and any missing parent directories get the activation's umask applied: under NixOS and nix-darwin, which set umask 0022, the file is mode 0644 and the directories 0755. The same holds for home-manager as a NixOS or nix-darwin module, which activates under umask 0022 too; standalone home-manager applies the umask of the shell that runs `home-manager switch`.

There is no owner or mode option. On NixOS and nix-darwin, which activate as root, a rewrite keeps the owner and mode the file already has, so set them once with `chown` and `chmod` after the first activation. On NixOS a `systemd.tmpfiles` `z` rule can do that, and puts them back at every boot.

### Keys config-graft never removes: `_keep`

A key you delete from `settings` is pruned at the next activation, while the file still holds the value applied last. A `_keep` marker, written in place of a key's value, stops that for one key:

```nix
environment.managedJson."/var/lib/music-assistant/settings.json" = {
  systemdService = "music-assistant";
  mode = "startPath";
  settings = {
    # Written on every run, and never removed: deleting this line leaves the key.
    providers."spotify--abc".domain = { _keep = true; value = "spotify"; };
    providers."spotify--abc".config.quality = "high";

    # Handed to the app: no longer written, and whatever the file holds stays.
    ui.theme = { _keep = true; };
  };
};
```

`_keep` protects a key from being removed, not from being overwritten. With a `value`, the value is still written on every run, over any change the app made. Use it for a key the app can't load a record without, such as a provider's identity fields, which removing the record's other settings must not take along. Without a `value`, the key is the app's from then on, everything under it included; the marker can be deleted once an activation has reconciled it.

- It works in the `settings` of every format and platform, `cfprefsdDomain` entries included. Two modules can set the same marker, and `lib.mkForce` works on its `value`.
- A marker takes effect when an activation reconciles the entry. If you delete the line before one has (every run since was skipped or failed), the key is still pruned, since BASE is what last applied.
- Nothing under a kept key is removed either, so what you drop from a list or an object kept with a `value` stays in the file. What you drop from it in the switch that adds the marker is still pruned.
- If an array is found where a key handed to the app has an object, nothing in that array is removed, and a warning names the key and the array. In XML that happens when the app repeats the element that holds the key.
- Taking the marker off and leaving the plain value makes the key an ordinary one again: deleting it after the next activation prunes it.
- An entry whose `settings` only hand keys to the app writes nothing, so it leaves a target that doesn't exist alone.
- The build fails, naming the entry and the key, for a marker with another field beside `_keep` and `value`, a `_keep` that isn't `true`, a marker inside a list or inside another marker, and a key handed to the app that is empty or holds the format's path separator (`.`, `:` for plist or `/` for XML), which config-graft's `--keep` can't name; one with a `value` may.
- In XML, an attribute (`gui."@theme"`), a list of elements and the `"!DOCTYPE"` are marked like any key. The build also fails for these, saying what to mark instead:
  - a `#text` handed to the app as its element's only key: mark the element, whose value the text is;
  - a prefix handed to the app inside `"@xmlns"`: mark `"@xmlns:x"`, beside it;
  - settings left with no root element once the marked keys are taken out, as `"!DOCTYPE"` beside a root element whose keys are all marked: mark the `"!DOCTYPE"` too.
- A key of the app's that is really named `_keep` can't be set in `settings`. Use a `source`.
- A `source` is a finished file and holds no markers, a runtime one (a sops template) included. Pass `args = [ "--keep" "ui.theme" ]` instead: while it is there, that key is never pruned, whether `source` still holds it or not.

### Flags: `args`

Every entry passes its config-graft flags from one list, `args`, to its merge, in activation and in a NixOS start path alike. The entry's other options put their flags there as ordinary definitions of that list:

- `mergeKeys`: one `--merge-key=<spec>` per spec;
- `followSymlinks`: `--follow-symlinks` (not for a `cfprefsdDomain` entry);
- `binary` (plist, not for a `cfprefsdDomain` entry): `--plist-format binary`;
- `lists`, and each list in `settings` (XML): one `--list=<path>` per list;
- `manageRoot`, `noOwner` and `xattrs` (`managedDirectory`): `--manage-root`, `--no-owner` and `--xattrs <value>`.

A list of your own is added to theirs, after them, so `args` takes any flag those options don't, such as JSON's `--indent`:

```nix
home.managedJson.".config/app/config.json" = {
  settings.theme = "dark";
  mergeKeys = [ "plugins=name" ];
  args = [ "--indent" "4" ];
};
```

That entry passes `--merge-key=plugins=name --indent 4`; its reconciler holds the list as `configGraftArgs`. `lib.mkForce [ ... ]` replaces the whole list, the options' flags included, but not the `--keep` of each key `settings` hands to the app ([Keys config-graft never removes](#keys-config-graft-never-removes-_keep)), which is passed beside it. The module passes `--base`, `--check`, `--diff`, `--no-prune` and `--stdout` itself where it needs them, and `--decode` and `--encode` for the `decode` and `encode` options; `--help`, `-h`, `--version` and `-V` would print instead of merging. An entry whose `args` holds one of these fails the build. A `cfprefsdDomain` entry gets no flag from `binary` or `followSymlinks`, since its merge writes a scratch file the module exports and imports as a binary plist and passes `--plist-format binary` itself; `--plist-format` or `--follow-symlinks` in its `args` fails the build.

## Entries tied to a service (NixOS)

An app that keeps its configuration in memory and rewrites the whole file (Music Assistant and Home Assistant do, on a timer and on shutdown) overwrites a merge made while it runs within seconds, and never reads one it didn't load at start. On NixOS, set `systemdService` to the systemd service that owns the file, and the entry is merged only while that service is stopped. A change to the entry restarts the service, and `mode` says where the merge runs:

```nix
# A static user: activation merges it while switch-to-configuration has the service stopped.
environment.managedJson."/var/lib/hass/.storage/http" = {
  systemdService = "home-assistant";
  settings.data.trusted_proxies = [ "127.0.0.1" ];
};

# A DynamicUser and a secret rendered at runtime: the service's start path merges it.
environment.managedJson."/var/lib/music-assistant/settings.json" = {
  systemdService = "music-assistant";
  mode = "startPath";
  source = config.sops.templates."music-assistant.json".path;
};
```

`mode` is set per entry; it is never worked out from the service.

Everything the module adds to the service, its restart trigger and a `"startPath"` entry's `ExecStartPre` lines and `LoadCredential`, goes in a systemd drop-in of the entry's own, `<name>.service.d/zz-config-graft-<format>-<entry>.conf`, which its reconciler holds, and nothing into `systemd.services`. switch-to-configuration compares a service together with its drop-ins, so a changed drop-in stops or restarts the service as `restartTriggers` would, under the service's own `stopIfChanged`, `restartIfChanged` and `reloadIfChanged`.

### `mode = "activation"` (the default)

- The entry is reconciled during activation, as root, like an entry without `systemdService`. A rewrite keeps the file's owner and mode.
- switch-to-configuration stops a service whose entry changed (its `settings`, `args`, `reconciler`, ...) before activation and starts it after, so the app loads the merge at its start. Updating config-graft or nixpkgs alone, or changing the entry's `package`, doesn't restart it, unless the entry names a store path that changes with it, such as a `source` built by a derivation or a tool its `decode` calls ([reconciler.md](reconciler.md#what-restarts-a-service)). That needs the service's `stopIfChanged` and `restartIfChanged` to stay true and `reloadIfChanged` false, which the build asserts: otherwise the service is restarted after activation, or only reloaded, and the app's own save overwrites the merge. A service with `RefuseManualStop` or `X-OnlyManualStart`, which a switch never stops, fails the build too.
- While the service runs, which on a switch means the entry did not change, the entry is left alone, with a line in the switch's output, or a warning if it is [still not applied](#when-an-entry-fails-or-is-skipped). A boot activates before any service starts, so it merges every entry. A `systemctl restart` by hand merges nothing.
- A service with `DynamicUser`, or a target under the service's `StateDirectory`, `RuntimeDirectory`, `CacheDirectory` or `LogsDirectory`, fails the build: systemd sets those up only at the service's start, and removes a `RuntimeDirectory` at its stop. Use `"startPath"`.
- `source` must be in the store, as for any activation entry.

### `mode = "startPath"`

- The merge is an `ExecStartPre` after the service's own `preStart`, so it lands on what that left, a file the `preStart` seeds or rewrites included. It runs config-graft as the service's user, a `DynamicUser` included, after systemd has set up the `StateDirectory`, so a file the app owns stays its own, with its mode.
- With `PermissionsStartOnly = true` (deprecated, but still set by some nixpkgs modules), `ExecStartPre` runs as root instead. The merge still works, since a rewrite as root keeps the file's owner, but `basePath` is then root's, and a target `createIfMissing` creates is root's with mode 0600, which the app can't read.
- DESIRED reaches the service through `LoadCredential`, so `source` may be a root-only file outside the store, such as a sops-nix template; it is never copied into the store. A change to such a file restarts nothing by itself: have its producer restart the service (sops-nix's `restartUnits`).
- A second `ExecStartPre` then runs as root (`+`) and points the entry's BASE link at what was merged; after a merge that skipped itself or failed it does not. The merge reads BASE through the link, so it needs no copy.
- A DESIRED outside the store has no store path to link, so its BASE is a copy beside the target, its `basePath`, named `.<name>.config-graft-base` and written as the service's user (mode 0600) only after the merge succeeds. It holds what DESIRED held, secrets included. Because it is a copy of what was applied, a key dropped from a runtime `source` is pruned. The link then says only that such a DESIRED was applied last, which is what makes the copy BASE. It is not an option: it follows `target`, so an entry given another target starts fresh there. No other entry reads or writes one.
- A service that hides or replaces `/nix/var/nix/gcroots/config-graft` for its processes fails the build, since BASE could then never be read or recorded: one with a `RootDirectory` or `RootImage`, with that path under an `InaccessiblePaths`, or with a `TemporaryFileSystem`, `BindPaths` or `BindReadOnlyPaths` over it. For a mount over it, `BindPaths = [ "/nix/var/nix/gcroots/config-graft" ]` gives it back. That holds for an entry whose `source` is outside the store too, since the link says whether its `basePath` is BASE.
- A failed merge fails the start, and BASE stays as it was.
- The merge runs only when the service starts. A switch that changes the entry restarts it, but one that only reloads it (`reloadIfChanged`) or leaves it running (`restartIfChanged = false`, `RefuseManualStop`, `X-OnlyManualStart`) applies the change at its next real restart.
- For a `basePath`, a `DynamicUser` service may get another UID at its next start; systemd hands its `StateDirectory` over to it, so a `basePath` in it stays readable. A target outside that directory, or a service whose static `User=` changes, leaves BASE unreadable to the new user: config-graft warns and merges without pruning for that start, and the BASE it then writes replaces the old one.
- The service's sandbox must let its user write the directory holding the target, where the merge also keeps `basePath` and leaves the marker (`.<name>.config-graft-applied`) the second `ExecStartPre` goes by and removes. A service with `confinement.enable` fails the build: its chroot holds only what the service's own options name, not the drop-in's `ExecStartPre`.
- Each `ExecStartPre` runs the entry's reconciler, which names the config-graft package, so upgrading config-graft, or a nixpkgs change that rebuilds the reconciler, changes every such service, and the next switch restarts it.

### In both modes

- `createIfMissing` is off by default for an entry with `systemdService`. A missing or empty target is then skipped, with a line in the switch's output or the service's journal, and the app creates the file. `"startPath"` merges at the next start; `"activation"` at the next activation that finds the service stopped, which is a switch that changes the entry, or a boot. Keep it off for a file only the app may create, such as Home Assistant's `.storage` files. Turn it on to create the target from DESIRED, as an entry without `systemdService` does: in `"activation"` as root, mode 0644 under activation's umask 0022; in `"startPath"` as the service's user, mode 0600, since the merge runs under umask 0077.
- `systemdService` names a service NixOS defines, without `.service`. A name it does not define gets a drop-in for a service that doesn't exist, and the build warns: such a service never runs, so `"activation"` merges at every switch, under the running app the name was meant for, and `"startPath"` never merges. A service from `systemd.packages` with only NixOS overrides has no `ExecStart` in the configuration either, and gets the same warning. An instance of a packaged template unit (`foo@bar`) that NixOS doesn't define is stopped, and not started again, when its last entry is removed, since switch-to-configuration then counts it as removed.
- `skipIfRunning` does not apply, and setting it fails the build.
- An entry's `settings` or `source` may read anything in `config.systemd.services` or `config.systemd.units`, its own service's included, since the module adds nothing there.

### Moving an entry into or out of `"startPath"`

A switch can move an entry either way, or add or remove its `systemdService`, and drop keys in the same switch: they are pruned, since the BASE link stays the entry's. Moving its DESIRED into or out of the store differs:

- **From a runtime `source` to one in the store, or to `settings`**: the first merge has no BASE, says so and prunes nothing, so a key you drop in the same switch stays in the file until you remove it by hand. To have it pruned, drop it from the runtime `source` first and let the service start once. The merges after it prune as usual.
- **To a runtime `source`**: the first merge takes the link as BASE, and prunes what the switch dropped. A `basePath` left from an earlier runtime `source` is never BASE again: that merge replaces it.

An entry that leaves a runtime `source`, or is removed, leaves its `basePath` (`.<name>.config-graft-base` beside the target) behind. It holds what was last applied from that `source`, secrets included, and nothing reads or deletes it: delete it by hand.

nix-darwin and home-manager have no `systemdService`: launchd neither stops a job around activation the way switch-to-configuration stops a service, nor has a start hook that runs as the job's user before the program, so those entries are reconciled in activation as before.

## plist entries

plist entries take two more options.

### `cfprefsdDomain`

Set it to a preference domain (`com.example.app`) to reconcile through `cfprefsd` with `defaults` instead of editing the file, so the change isn't lost to cfprefsd's in-memory cache. `target` is ignored in this mode.

- Darwin only, asserted at build time.
- Per-user domains under home-manager; system-wide domains under nix-darwin. nix-darwin activates as root, so there a domain id is addressed by path as the any-user domain, `/Library/Preferences/<id>` (`NSGlobalDomain` as `/Library/Preferences/.GlobalPreferences`); anything holding a `/` must be an absolute path and is used as given (a build-time assertion says so). A user's own value for a key still overrides it for that user.
- The scratch file always goes through as a binary plist, because `defaults export` hands over binary and `defaults import` reads it back, so nothing a domain holds is squeezed through XML.
- The import replaces the whole domain, so when `defaults export` fails or writes nothing, the entry is skipped with a warning and the domain left untouched; the rest of the activation carries on. A domain that doesn't exist yet exports as an empty dictionary and is created.
- A graft that fails is never imported, and the failure fails the activation ([see above](#when-an-entry-fails-or-is-skipped)).
- A running app keeps its own copy of its preferences, so quit it before switching and relaunch it afterwards: `restartIfChanged` does that for you, or `skipIfRunning` leaves the domain alone while the app runs. Since the import replaces the whole domain, a write the app makes during the run is lost even under keys the entry doesn't manage.

MeetingBar under nix-darwin, quit and relaunched as `system.primaryUser` around the reconcile of its system-wide domain (`/Library/Preferences/leits.MeetingBar`), as in [`examples/nix-darwin`](../examples/nix-darwin/flake.nix):

```nix
system.primaryUser = "alice";
environment.managedPlist."/Library/Preferences/leits.MeetingBar.plist" = {
  cfprefsdDomain = "leits.MeetingBar";
  settings = {
    showEventDetails = true;
    menuEventTitleLength = 60;
  };
  restartIfChanged = [ "leits.MeetingBar" ];
};
```

The same entry under `home.managedPlist`, with a `target` in the home directory, reconciles the user's own domain instead, which is where the app saves what is changed in its settings window.

### `binary`

`binary = true` builds a binary DESIRED (running the entry's `format` generator, then converting with libplist at build time) and forces the write with `--plist-format binary`. With `source`, it only forces the binary write.

- It defaults to `true` for a `cfprefsdDomain` entry and `false` otherwise.
- A file entry rarely needs it. At `false` the write follows the target's own encoding, so a binary Preferences file stays binary and keeps its dates and bytes.
- Set it when `settings` hold a character XML 1.0 forbids, such as the ESC (`0x1B`) separators in `NSUserKeyEquivalents`. If such a character appears while `binary` is false, a build-time assertion says so, rather than the reconcile refusing at activation.

See [formats.md](formats.md#plist) for what XML can and can't carry.

### Floats in `settings`

A float in plist `settings` goes through nixpkgs' `lib.generators.toPlist`, which writes six decimal places: `0.123456789` becomes `0.123457`, and `1.0e-7` becomes `0.000000`. That holds for `binary` and `cfprefsdDomain` entries too, since both are built from that XML. For more precision, build the entry from `source`, or give `format` a generator that keeps it.

## XML entries

`managedXml` writes `settings` with `pkgs.formats.xml`, and needs nixpkgs 25.11 or later. 25.05 has the generator, but its xmltodict (0.14) cannot write a number as `#text` and writes `#comment` as an element. `settings` hold the whole document, `{ root = ...; }`, in the shape config-graft reads XML as ([formats.md](formats.md#xml)):

- A `@name` key is an attribute, and `#text` is the text of an element that also has attributes. Any other key is a child element, and a list repeats its element.
- `null` is an empty element.
- `"!DOCTYPE"`, beside the root element's key, is the document type, as one string: `name`, `name SYSTEM "sys"` or `name PUBLIC "pub" "sys"` (`"!DOCTYPE" = ''fontconfig SYSTEM "urn:fontconfig:fonts.dtd"'';`). It is reconciled like any value, so a changed one replaces the app's and one dropped from `settings` is pruned. The module writes it after the XML declaration itself, since `pkgs.formats.xml` would take it for a second root. One that is not a string, or that holds an internal subset (`[`), which config-graft refuses, fails evaluation.
- An attribute's bool is written `true` or `false`, and its `null` as an empty value, as an element's text is. `pkgs.formats.xml` alone writes them as Python spells them (`True`, `False`, `None`), so the module converts them first, under a `format` override too. A DESIRED built from the same `settings` with `pkgs.formats.xml` directly differs there.
- A float is written as Python prints it (`1e+20`, `0.1`). Use a string for exact text.
- Siblings and attributes come out in Nix's attribute order, which is sorted, so a first apply writes them alphabetically, uppercase first. Order is not part of the value, so an app's own order is kept.
- `#comment` writes a comment, which config-graft does not reconcile. An element holding only comments, with no attributes and no `#text`, is an empty element to config-graft, so `r."#comment" = "c"` manages `r` as `r = ""` does and replaces the app's text in it. Beside an attribute, a comment manages no text, and the app's text is kept.

```nix
home.managedXml.".local/state/syncthing/config.xml" = {
  settings.configuration = {
    gui."@enabled" = true;
    options.minHomeDiskFree = {
      "@unit" = "%";
      "#text" = 1;
    };
    options.listenAddress = [ "default" ];
    folder = [ { "@id" = "music"; "@path" = "~/Music"; } ];
  };
  mergeKeys = [ "configuration/folder=@id" ];
};
```

**Lists.** Every Nix list below the root element is passed as `--list`, its path joined with `/` from the root element, list items adding no segment: `configuration/options/listenAddress` and `configuration/folder` above, and `configuration/folder/device` for a `device` list inside a folder. A list therefore stays a list in the merge even while it holds one item, and the app's own siblings beside it are kept rather than replaced. To keep a single record a list whatever the app's copy holds, declare it as a one-element list (`folder = [ { ... } ]`). `mergeKeys` doesn't do that on its own: it makes a list only where every TARGET and DESIRED element there carries the field. Still give such a list a `mergeKeys` field that every element carries: without one its records merge by whole value, and a record the app edits is kept beside DESIRED's copy. Three things are not passed:

- an empty list, which writes no element;
- a list as the root element's value: one item is the root element itself, and more than one fails the build;
- a list whose path holds an empty name or a `/`, which `--list` cannot name. Neither is an XML name, so evaluation fails on it.

**`lists`** names more paths for `--list`, written the same way (`lists = [ "configuration/folder" ];`). A `source` entry has no `settings` to read lists from, so `lists` is how it declares them. Without it, a list there is a list only where some input repeats it, or where every TARGET and DESIRED element there carries the field of a `mergeKeys` spec that applies to it. Beside `settings`, `lists` adds to the paths `settings` gives, for an element `settings` writes once as an attribute set that the app may repeat. A path that is the root element alone, that holds an empty name, or that starts with a name other than the root element `settings` declares, fails evaluation: config-graft would ignore the first and the last and refuse the second only at activation. A path naming an element none of TARGET, DESIRED and BASE holds yet, such as one the app has not written, is harmless but warns at each activation until one does. `lists` is passed with `settings = null` too, while the lists in `settings` are not.

**Fails evaluation.** `pkgs.formats.xml` writes these rather than failing, so the build stops with the attribute path of each in `settings`:

- a list directly inside a list, written as a Python repr (`<a>[1, 2]</a>`);
- a list, or an attribute set, as an attribute's value or as `#text`, also written as a repr. The one exception is `"@xmlns"` holding an attribute set of namespace prefixes, each mapped to a plain value, which `pkgs.formats.xml` writes as `xmlns:` attributes;
- a carriage return in text or in an attribute's value, which `pkgs.formats.xml` writes as itself and XML reads back as a line feed (in an attribute, as a space), so the file would never hold it;
- a namespace prefix that is `null` or empty (`"@xmlns".x = null`), which XML 1.0 cannot undeclare, so config-graft refuses it. The default namespace, under the empty prefix (`"@xmlns"."" = ""`), may be empty;
- `#text` beside a child element: mixed content, which config-graft refuses at activation. A bool or a number is text once written, and an empty attribute set is an empty child element. Text that is empty, `null` or only whitespace passes, since config-graft reads whitespace beside children as layout, and so does `#text` beside only attributes or an empty list.

A character XML 1.0 forbids, such as ESC (`0x1B`), an element or attribute name that isn't an XML name, and more than one root element fail the build inside `pkgs.formats.xml`, in xmltodict's own checks or its `xmllint` run.

## Directory entries

`managedDirectory` wraps the `directory` subcommand. Each entry reconciles a `source` directory tree into its target, keeping files the app created and pruning files dropped from `source`. In place of `settings` it takes:

- `manageRoot`: also reconcile the target directory's own mode, owner and xattrs.
- `noOwner`: leave uid/gid alone. It defaults to `true` under home-manager, whose non-root activation can't chown to the root owner of a store-built `source`, and to `false` under NixOS and nix-darwin, which activate as root.
- `xattrs`: `all` (default), `safe` or `none`.

```nix
home.managedDirectory.".config/app/plugins".source = ./plugins;
```

See [directory.md](directory.md) for how a tree is reconciled.

## A home-manager flake

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    config-graft = {
      url = "github:thanegill/config-graft";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      home-manager,
      config-graft,
      ...
    }:
    {
      homeConfigurations."me" = home-manager.lib.homeManagerConfiguration {
        pkgs = import nixpkgs { system = "x86_64-linux"; };
        modules = [
          config-graft.homeManagerModules.default

          # your home identity
          {
            home.username = "me";
            home.homeDirectory = "/home/me";
            home.stateVersion = "24.05";
          }

          # Graft a few keys into a JSON file the app rewrites; the attribute name
          # is the target path, relative to $HOME.
          {
            home.managedJson.".config/app/config.json".settings = {
              theme = "dark";
              editor.fontSize = 14;
            };
          }

          # comments in the live file are preserved
          {
            home.managedYaml.".config/tool/config.yaml".settings.plugins = [ "git" ];
          }
        ];
      };
    };
}
```
