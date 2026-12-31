# Nix modules

The flake ships modules for home-manager, NixOS and nix-darwin. Each format gets a `managed<Format>` option. Every entry reconciles its `settings` (or `source`) into a live file on each activation: keys the app wrote are kept, and keys you drop are pruned against BASE, what the entry applied last, which each entry keeps ([below](#where-base-is-kept)).

For a complete, working `flake.nix` per platform, start with [`examples/`](../examples).

With `inputs.config-graft.inputs.nixpkgs.follows = "nixpkgs"`, as the examples have it, config-graft is built with your nixpkgs, which must then be 26.05 or later: older releases' Rust can't build it, and the switch fails. On an older release leave that line out, and config-graft is built with the nixpkgs it pins.

## What the flake exposes

- `homeManagerModules.default`: `home.managed{Json,Plist,Yaml,Toml,Xml}` and `home.managedDirectory`. Targets are relative to `$HOME`: an absolute target under it is taken relative to it, as in `home.file`, and one outside it fails evaluation. The entries run after `linkGeneration`, so an entry moved from `home.file` finds its old store link already removed.
- `nixosModules.default` and `darwinModules.default`: `environment.managed*` with absolute targets, reconciled during system activation, after `/etc` is set up. On NixOS a file entry can be tied to a service, and merged only while it is stopped ([below](#entries-tied-to-a-service-nixos)).
- `overlays.default` (optional): adds the `config-graft` CLI to `pkgs`. The modules don't need it, since they run the flake's own build by store path.

## Every entry

- The attribute name is the target path; set `target` to use a different one. Under NixOS and nix-darwin the target must be an absolute path, or the build fails (a `cfprefsdDomain` entry, which ignores `target`, is exempt). A name may hold a space or other characters a store path can't, such as the space in `Application Support`.
- Two entries that reconcile one target, or one `cfprefsdDomain`, fail the build, even in different formats. Each would reconcile against its own BASE: a key both set flips on every activation, and a key moved between them is pruned by one and re-added by the other. Set the keys in one entry; the module system merges `settings` from several modules into it. Targets are compared as written, so `app.json` and `./app.json` are not caught, and neither is a file entry inside a managed directory, a home-manager domain spelled two ways (`-g` and `NSGlobalDomain`), or a cfprefsd entry beside a file entry on its domain's plist.
- Entries run in the order of their format's name, then their own, so directories run first. That matters for a file entry inside a managed directory: the tree writes or prunes its files, then the file entry merges into what is there. A file that is in the tree's `source` too is put back to the tree's copy on every activation, which loses what the app wrote in it, so keep it out of `source`. Under home-manager keep a file entry out of the subdirectories `source` declares, and with `manageRoot` out of the managed directory itself: they get the store's read-only mode (0555), so writing a file in one fails with "Permission denied".
- Each entry's BASE link is named from the entry's name with nixpkgs' `escapeSystemdPath`. Two names that simplify to the same path (once `.`, `//` and a leading or trailing `/` are resolved) fail the build, as does a name that is `.` or holds a `..` that can't be resolved. An entry with nothing to apply (`settings = { }`) counts too.
- An entry's `settings` or `source` may read `config.home.file` or `config.environment.etc`. The modules define nothing there but, on NixOS, `/etc/config-graft/start`, the programs that merge the [entries tied to a service](#entries-tied-to-a-service-nixos).
- `package` is the config-graft build for this entry. The default for every entry is `home.managed.package` (or `environment.managed.package`), which defaults to this flake's own build.
- `source` is a path literal (`./app.json`, which is copied into the store) or a path inside the Nix store, such as a derivation or a file in one. A string naming a path outside the store fails evaluation: BASE is a link to what was applied, and would be the live file itself, so nothing dropped from it would ever be pruned. A store symlink pointing out of the store, such as home-manager's `mkOutOfStoreSymlink` makes, has the same problem and is not caught. A NixOS entry with `systemdService` set is the exception: its BASE is then [a copy in `/var/lib/config-graft/base`](#a-source-outside-the-store), so it may name a runtime path.
- `skipIfRunning` and `restartIfChanged` handle an app that rewrites its own configuration while it runs, whose write between config-graft's read and its write would otherwise be lost. See below.
- `reconciler` changes the derivation that reconciles the entry, for what no other option does ([below](#what-activation-runs-the-reconciler), and [reconciler.md](reconciler.md)).

### An app that is running: `skipIfRunning` and `restartIfChanged`

An app that keeps its settings in memory writes them back over a merge made while it runs, or never reads it. Which option to set depends on the app:

- `restartIfChanged` (Darwin) for an app nothing is lost by quitting and opening again, such as MeetingBar.
- `skipIfRunning` for one you don't want closed, such as an editor or a browser, and for desktop apps on Linux. A skipped entry is merged only by a later switch made while the app is closed.
- Neither for an app that watches its file and loads what changes.
- A [`reloadPhase`](reconciler.md#after-a-merge-that-changed-something-reloadphase) in the entry's `reconciler` for one that reads its settings again when told to, or that something else starts again, such as the Dock.
- [`systemdService`](#entries-tied-to-a-service-nixos) for a service on NixOS.

Both options are for apps, and on Darwin a launchd service isn't one. For a service that only reads its settings, restart it in `reloadPhase`: `/bin/launchctl kickstart -k "gui/$UID/<label>"` under home-manager, or `system/<label>` for a daemon under nix-darwin. That isn't safe for a service that writes its settings as it stops, since it stops after the merge.

#### `skipIfRunning`

`skipIfRunning` is a list of apps, by bundle id on Darwin and by process name on Linux. While any of them is running, activation skips the entry with a warning and leaves it untouched until the next activation.

On Darwin:

- `osascript -e 'id of app "Obsidian"'` prints an app's bundle id. What no id holds, such as a quote or a slash, fails the build. The app's name in place of its id builds, and gets the warning below at activation.
- The check only reads macOS's list of running apps, so it opens none. Ids match in any case. Only the activating user's own apps are seen, and for a nix-darwin entry those of `system.primaryUser`, which must be set.
- An id macOS doesn't know gets a warning, and the entry goes on as if the app weren't running: the id is misspelt or is the app's name, the app isn't installed, or it is a launchd service's label, which looks like a bundle id and isn't one. `restartIfChanged` does the same.
- When there is no telling, the entry is skipped. That includes an activation over ssh or with nobody logged in at the screen, if it can't see any app, which the warning then says.
- A command-line program has no bundle id. Check for it in a hook set in the entry's [`reconciler`](#what-activation-runs-the-reconciler), such as `preCheckTarget`.

On Linux:

- Names are matched exactly, case included, against the names in `/proc/<pid>/comm`, every user's processes included. The kernel keeps 15 bytes of a name, so a longer one is cut to match.
- A name that nothing runs as goes unnoticed, so find it with `pgrep -l <part of the name>` while the app is open. Many Electron apps from nixpkgs share the name `electron`; for one of those, write a check of your own in a hook, as [this one for a Chromium profile](reconciler.md#chromium-ask-the-apps-own-lock-whether-it-is-running) does.
- When no process can be read there, the entry is skipped too.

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

The link points at a store directory whose `base` is that DESIRED (less the keys marked [`_keep`](#keys-config-graft-never-removes-_keep)) and whose `target` names the file, domain or directory it was applied to, and garbage collection keeps it. It belongs to no generation, so it says what the target last got whatever was activated in between: a `switch`, `nixos-rebuild test`, a reboot into a generation `nixos-rebuild boot` installed, or a rollback to a generation built with this release or later. An entry that has no link yet, on a first switch, merges with no BASE, which prunes nothing. A NixOS entry whose `source` is outside the store keeps a copy instead ([Entries tied to a service](#entries-tied-to-a-service-nixos)).

**BASE belongs to its target.** An entry you point at another `target` or `cfprefsdDomain` starts fresh there: that merge says so, takes no BASE and prunes nothing, and the one after prunes as usual. What the entry applied to the old target stays in it. Targets are compared as written, a home-manager file's under the home directory, so another spelling of the same path, or a home directory that moved, starts fresh too. The same goes for the BASE a NixOS entry with a runtime `source` keeps at its [`basePath`](#entries-tied-to-a-service-nixos).

Each activation removes the links of entries that are no longer declared. If a target outlives the disk its link is on (a home directory without its `~/.local/state`, say), the next merge has no BASE.

Earlier releases kept BASE in the generation, and nothing migrates it: the first switch after upgrading merges every entry with no BASE, so a key dropped from `settings` (or a file dropped from a `managedDirectory` `source`) in that switch is not pruned. Make it a switch that changes no managed settings, or remove what it drops by hand. A generation from an earlier release knows nothing of the links, so the switch forward after a rollback to one prunes against what this release last applied.

### When an entry fails, or is skipped

An entry that fails to reconcile fails the activation. Every other entry is still reconciled first, and the activation then names the ones that failed, each by its format and its name, escaped as in its [BASE link](#where-base-is-kept): `config-graft: failed: json/etc-app.json` for `managedJson."/etc/app.json"`.

Under home-manager all of it is one activation step, `configGraft`, after the files are linked (`linkGeneration`) and the packages and apps installed (`installPackages`, `copyApps`). A step of your own that needs the managed files goes after it, `lib.hm.dag.entryAfter [ "configGraft" ]`, and one that prepares for them before it, `lib.hm.dag.entryBefore [ "configGraft" ]`. home-manager ignores a name it doesn't know, so one that still names a step of an earlier release (`managedJson` and the like) may run on the wrong side of the entries.

An entry that fails, or that the activation skips with a warning (an app in `skipIfRunning` that is running, or no telling whether it is, a blocked `restartIfChanged`, a failed or empty `defaults export`), keeps its BASE as it was, and the entries that succeeded beside it record theirs. So the next activation that reconciles the entry still prunes what was dropped in the meantime.

On NixOS, an entry with a [`systemdService`](#entries-tied-to-a-service-nixos) is merged when that service starts, so one that fails fails the start instead of the activation.

### What activation runs: the reconciler

Each entry is reconciled by a derivation of its own, its reconciler, built with your nixpkgs. Activation runs its `bin/reconcile`, handing it the entry's BASE link, and on NixOS the service of an entry with `systemdService` runs it as an `ExecStartPre=`. The reconciler holds the entry's settings as derivation attributes, under the options' own names but for `configGraftArgs`, and its steps as shell phases, and the entry's `reconciler` option can change any of them.

The reconciler is its own part of config-graft, which the modules only build and run: [reconciler.md](reconciler.md) covers how it is built, its attributes and phases, the safety steps an override can turn off, and a file in a wrapper (`decode` and `encode`).

`reconciler = old: { ... }` is applied with `overrideAttrs` to the reconciler the module builds from the entry's other options, so `old` holds its attributes and phases (`old.encodePhase` is the `encode` option's text). Use it for what no option does, such as shell just before or after the merge ([`preGraft` and `postGraft`](reconciler.md#around-the-merge-pregraft-and-postgraft)), shell that runs once a merge that changed the target is done ([`reloadPhase`](reconciler.md#after-a-merge-that-changed-something-reloadphase)), or a check of your own that skips the entry: every phase has a `pre*` and a `post*` hook to fill in, and may be changed itself. It takes only a function, and one that changes where the entry lives (`target`, `unit`, `baseKey`, `baseLinkPath` or `basePath`) fails the build: those come from the entry's own options. An entry takes one `reconciler`: a second definition fails the build, naming both files.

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

This one, for macOS, skips an Obsidian vault that isn't there, which a merge would otherwise create. (On Linux `skipIfRunning` takes process names, and nixpkgs' Obsidian runs as `electron`.) `preCheckTarget` runs in every entry, and before `restartIfChanged` quits anything. [reconciler.md](reconciler.md#examples) has more entries for real apps.

Every message starts with `config-graft:`, under home-manager too, and warnings go to stderr.

### `nixos-rebuild dry-activate` (NixOS)

`nixos-rebuild dry-activate` runs config-graft's activation too, and it changes nothing: each entry is checked as a switch would check it, and every write, link or delete is reported instead, as `config-graft: would run ...` (the graft, the BASE it would record), and each link of a removed entry as `config-graft: would remove ...`. An entry with `systemdService` is not reported: its merge runs when its service starts. A command in a hook or a phase you set is reported only when it goes through `run` ([reconciler.md](reconciler.md#a-dry-run)). nix-darwin has no dry activation.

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
- `managedXml` refuses `settings = null` at evaluation, since an XML document needs a root element. Set the root to `null` instead, such as `settings.configuration = null;`, which writes `<configuration/>` and removes what the entry applied. A root with a namespace prefix keeps its declaration: `settings."x:r"."@xmlns:x" = "<namespace>";`. Unlike `null` for another format, that creates a file that doesn't exist, holding only the root element, unless `createIfMissing` is off (NixOS).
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
- The build fails, naming the entry and the key, for a marker with another field beside `_keep` and `value`, a `_keep` that isn't `true`, and a marker inside a list or inside another marker.
- In XML, an attribute (`gui."@theme"`), a list of elements and the `"!DOCTYPE"` are marked like any key. The build also fails for these, saying what to mark instead:
  - a `#text` handed to the app as its element's only key: mark the element, whose value the text is;
  - a prefix handed to the app inside `"@xmlns"`: mark `"@xmlns:x"`, beside it;
  - settings left with no root element once the marked keys are taken out, as `"!DOCTYPE"` beside a root element whose keys are all marked: mark the `"!DOCTYPE"` too;
  - the root element itself, or the text that is its value: remove the entry, and what it applied stays.
- In XML, an entry that only hands keys to the app declares the root element with nothing in it. So if the app has reduced the document to a root that holds only text, that text goes.
- A key of the app's that is really named `_keep` can't be set in `settings`. Use a `source`.
- A `source` is a finished file and holds no markers, a runtime one (a sops template) included. Pass `args = [ "--keep" "ui.theme" ]` instead: while it is there, that key is never pruned, whether `source` still holds it or not.

### Flags: `args`

Every entry passes its config-graft flags from one list, `args`, to its merge, in activation and at a NixOS service's start alike. The entry's other options put their flags there as ordinary definitions of that list:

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

An app that keeps its configuration in memory and rewrites the whole file (Music Assistant and Home Assistant do, on a timer and on shutdown) overwrites a merge made while it runs within seconds, and never reads one it didn't load at start. On NixOS, set `systemdService` to the systemd service that owns the file. The entry is then merged at every start of that service, before the app reads the file, and a change to the entry restarts the service:

```nix
environment.managedJson."/var/lib/hass/.storage/http" = {
  systemdService = "home-assistant";
  settings.data.trusted_proxies = [ "127.0.0.1" ];
};

# A secret rendered at runtime, which only root can read.
environment.managedJson."/var/lib/music-assistant/settings.json" = {
  systemdService = "music-assistant";
  source = config.sops.templates."music-assistant.json".path;
};
```

Everything the module adds to the service goes in a systemd drop-in of the entry's own, `<name>.service.d/zz-config-graft-<format>-<entry>.conf`, which its reconciler holds, and nothing into `systemd.services`, so an entry's `settings` or `source` may read anything in `config.systemd.services` or `config.systemd.units`, its own service's included.

### When it is merged

- At every start of the service: a boot, a restart by hand, and a restart after a crash. The merge comes after the service's own `preStart`, so it lands on what that left, a file the `preStart` seeds or rewrites included, and a service's entries merge in the order of their format, then their name.
- A switch that changes the entry (its `settings`, `args`, `reconciler`, ...) restarts the service. switch-to-configuration compares a service together with its drop-ins, so a changed drop-in stops or restarts the service as `restartTriggers` would. A service it only reloads (`reloadIfChanged`) or leaves running (`restartIfChanged = false`, `RefuseManualStop`, `X-OnlyManualStart`) applies the change at its next real start. An update of config-graft alone restarts nothing. [What restarts a service](reconciler.md#what-restarts-a-service) says what counts as a change.
- A failed merge fails the start: the service does not run on a file that could not be merged, and BASE stays as it was.
- Activation doesn't merge the entry, so a switch that starts nothing merges nothing.

### Who merges it

- An `ExecStartPre` runs the entry's reconciler as root, outside the service's sandbox, after systemd has set up the `StateDirectory`. It reads what to merge, starts config-graft as the service's user, and records what was merged. [At a service's start: who runs what](reconciler.md#at-a-services-start-who-runs-what) has the whole split, for a hook of your own.
- config-graft runs with the ids and groups the service has, `DynamicUser` and `SupplementaryGroups` included, and none of its capabilities, so a file the app owns stays its own, with its mode. That user must be able to write the directory holding the target. A service without `User=` runs as root, and so does its merge.
- The step runs as root with the service's environment. Keep an `EnvironmentFile` where the service's user can't change or replace it: whoever can write that file can run commands as root at the next start.
- The step sees the service's mounts, so a target that only exists there (under a `BindPaths`, say) is found. A mount that keeps the merge from recording what it applied [fails the start](#what-fails-the-start).

### A `source` outside the store

- Root reads DESIRED, so `source` may be a root-only file outside the store, such as a sops-nix template, whoever the service runs as. It is never copied into the store: the merge reads a copy in `/run` that only the service's user can read, removed when the merge ends. A change to such a file restarts nothing by itself: have its producer restart the service (sops-nix's `restartUnits`).
- It has no store path to link, so its BASE is a copy in `/var/lib/config-graft/base/<format>/`, its `basePath`, written only after the merge succeeds. It holds what DESIRED held, secrets included, and only root can read it. Because it is a copy of what was applied, a key dropped from a runtime `source` is pruned.
- **From a runtime `source` to one in the store, or to `settings`**, or back, with `systemdService` kept: the first merge takes what was applied last as BASE, and prunes what the switch dropped. A `basePath` no longer needed is deleted then.
- An entry you remove while it has a runtime `source` leaves its `basePath` behind, secrets included, and nothing reads or deletes it: delete it by hand.

### What fails the build

- A service that runs in a root of its own (`RootDirectory`, `RootImage` or `RootMStack`), where the merge's programs and what it recorded are missing. `RootDirectoryStartOnly = true`, which keeps the start's other steps in the system's root, is fine. nixpkgs' `confinement.enable` sets a `RootDirectory` and refuses that option, so a confined service can't have an entry.
- `skipIfRunning`, since the app is stopped whenever the entry is merged.
- A `systemdService` that ends in `.service`, or in `@`: a template never starts, so name an instance of it (`foo@bar`).

`systemdService` names a service NixOS defines. A name it does not define gets a drop-in for a service that doesn't exist, whose entries are never merged, and the build warns. A service from `systemd.packages` with only NixOS overrides has no `ExecStart` in the configuration either, and gets the same warning. An instance of a packaged template unit (`foo@bar`) that NixOS doesn't define is stopped, and not started again, when its last entry is removed, since switch-to-configuration then counts it as removed.

### What fails the start

The merge runs among the service's own mounts, so before anything is merged it compares what it sees with what the system sees. A mount (`TemporaryFileSystem`, `BindPaths`, `BindReadOnlyPaths`) fails the start, with a line in the journal naming the service and the path, when it

- hides `/nix/var/nix/gcroots/config-graft`, where BASE is recorded, or makes it read-only: a record written into the mount would be lost with it, and nothing you drop later would be pruned;
- does the same to `/var/lib/config-graft/base`, for a runtime `source`, or for an entry that had one until this start;
- hides `/proc`, or `/run`, or makes `/run` read-only: the merge asks systemd who the service runs as, and keeps its private copies in `/run`.

A mount that hides `/etc` fails the start too, but before the merge can say so: its program is in `/etc/config-graft/start`, and systemd reports `Unable to locate executable` with status 203/EXEC.

Narrow the mount so that it leaves these paths alone. Settings that only sandbox the service (`ProtectSystem`, `ReadOnlyPaths`, `InaccessiblePaths`, `PrivatePIDs`, a `SystemCallFilter`, ...) don't apply to the step.

### A missing target

`createIfMissing` is off by default for an entry with `systemdService`. A missing or empty target is then skipped, with a line in the service's journal, the app creates the file, and the entry is merged at the next start. Keep it off for a file only the app may create, such as Home Assistant's `.storage` files. Turn it on to create the target from DESIRED, as an entry without `systemdService` does: as the service's user, mode 0600, since the merge runs under umask 0077.

### Setting or dropping `systemdService`

A switch can give an entry a `systemdService` or take it away, and drop keys in the same switch: they are pruned, since the entry keeps its BASE.

The exception is an entry with a runtime `source`. Activation can't read its BASE, so if you drop `systemdService` in the switch that gives it `settings` or a `source` in the store, nothing is pruned, and the copy, secrets included, stays in `/var/lib/config-graft/base`. Move it in two switches instead: change the `source` first and let the service start once, then drop `systemdService`.

nix-darwin and home-manager have no `systemdService`: launchd has no start hook that runs before the job's program, so those entries are reconciled in activation as before.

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

`managedXml` writes `settings` with your nixpkgs' `pkgs.formats.xml`, and needs nixpkgs 25.11 or later (26.05 or later if config-graft [follows it](#nix-modules)). 25.05 has the generator, but its xmltodict (0.14) cannot write a number as `#text` and writes `#comment` as an element. `settings` hold the whole document, `{ root = ...; }`, in the shape config-graft reads XML as ([formats.md](formats.md#xml)):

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

**`lists`** names more paths for `--list`, written the same way (`lists = [ "configuration/folder" ];`). A `source` entry has no `settings` to read lists from, so `lists` is how it declares them. Without it, a list there is a list only where some input repeats it, or where every TARGET and DESIRED element there carries the field of a `mergeKeys` spec that applies to it. Beside `settings`, `lists` adds to the paths `settings` gives, for an element `settings` writes once as an attribute set that the app may repeat. A path that is the root element alone, that holds an empty name, or that starts with a name other than the root element `settings` declares, fails evaluation: config-graft would ignore the first and the last and refuse the second only at activation. A path naming an element none of TARGET, DESIRED and BASE holds yet, such as one the app has not written, is harmless but warns at each activation until one does. `lists` is passed with the root set to `null` too ([Removing an entry](#removing-an-entry)), while the lists `settings` held before are not.

**Fails evaluation.** `pkgs.formats.xml` writes these rather than failing, so the build stops with the attribute path of each in `settings`:

- a list directly inside a list, written as a Python repr (`<a>[1, 2]</a>`);
- a list, or an attribute set, as an attribute's value or as `#text`, also written as a repr. The one exception is `"@xmlns"` holding an attribute set of namespace prefixes, each mapped to a plain value, which `pkgs.formats.xml` writes as `xmlns:` attributes;
- a carriage return in text or in an attribute's value, which `pkgs.formats.xml` writes as itself and XML reads back as a line feed (in an attribute, as a space), so the file would never hold it;
- a namespace prefix that is `null` or empty (`"@xmlns".x = null`), which XML 1.0 cannot undeclare, so config-graft refuses it. The default namespace, under the empty prefix (`"@xmlns"."" = ""`), may be empty;
- a root element whose namespace prefix `settings` don't declare (`"x:r"` without `"@xmlns:x"`), which config-graft refuses at activation;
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
