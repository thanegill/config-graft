# Nix modules

The flake ships modules for home-manager, NixOS and nix-darwin. Each format gets a `managed<Format>` option. Every entry reconciles its `settings` (or `source`) into a live file on each activation: keys the app wrote are kept, and keys you drop are pruned against BASE, what the entry applied last, which is kept in the generation.

For a complete, working `flake.nix` per platform, start with [`examples/`](../examples).

## What the flake exposes

- `homeManagerModules.default`: `home.managed{Json,Plist,Yaml,Toml}` and `home.managedDirectory`. Targets are relative to `$HOME`: an absolute target under it is taken relative to it, as in `home.file`, and one outside it fails evaluation. The entries run after `linkGeneration`, so an entry moved from `home.file` finds its old store link already removed.
- `nixosModules.default` and `darwinModules.default`: `environment.managed*` with absolute targets, reconciled during system activation, after `/etc` is set up. On NixOS a file entry can be tied to a service, and merged only while it is stopped ([below](#entries-tied-to-a-service-nixos)).
- `overlays.default` (optional): adds the `config-graft` CLI to `pkgs`. The modules don't need it, since they run the flake's own build by store path.
- `lib.mkReconciler pkgs { ... }`: a finished `reconciler` for a file entry, built with the flake's own config-graft ([A file in a wrapper](#a-file-in-a-wrapper-reconciler)).

## Every entry

- The attribute name is the target path; set `target` to use a different one. Under NixOS and nix-darwin the target must be an absolute path, or the build fails (a `cfprefsdDomain` entry, which ignores `target`, is exempt). A name may hold a space or other characters a store path can't, such as the space in `Application Support`.
- Two entries that reconcile one target, or one `cfprefsdDomain`, fail the build, even in different formats. Each would reconcile against its own BASE: a key both set flips on every activation, and a key moved between them is pruned by one and re-added by the other. Set the keys in one entry; the module system merges `settings` from several modules into it. Targets are compared as written, so `app.json` and `./app.json` are not caught, and neither is a file entry inside a managed directory, a home-manager domain spelled two ways (`-g` and `NSGlobalDomain`), or a cfprefsd entry beside a file entry on its domain's plist.
- The path each entry's BASE is kept at in the generation is named from its name with nixpkgs' `escapeSystemdPath`. Two names that simplify to the same path (once `.`, `//` and a leading or trailing `/` are resolved) fail the build, as does a name that is `.` or holds a `..` that can't be resolved.
- Each generation keeps its entries' BASE. home-manager links it as one tree at `~/.local/state/config-graft/base`, even with no entries. Earlier releases linked one file per entry under `~/.local/state/home-manager/managed-*`, which the first switch after upgrading neither reads nor keeps. That switch reconciles every home-manager entry with no BASE, so a key dropped from `settings` (or a file dropped from a `managedDirectory` `source`) in it is not pruned: make it a switch that changes no managed settings, or remove what it drops by hand. The same holds for a rollback to a generation from an earlier release, and for the switch forward again after it. NixOS and nix-darwin keep it under `config-graft/` in the system generation. Neither `home.file`'s nor `environment.etc`'s names depend on any entry, so an entry's `settings` or `source` may read `config.home.file` (or `config.environment.etc`).
- `package` is the config-graft build for this entry. The default for every entry is `home.managed.package` (or `environment.managed.package`), which defaults to this flake's own build.
- `source` is a path literal (`./app.json`, which is copied into the store) or a path inside the Nix store, such as a derivation or a file in one. A string naming a path outside the store fails evaluation: on NixOS and nix-darwin the BASE kept in the generation would link the live file, so nothing dropped from it would ever be pruned, and under home-manager it would be a copy taken at evaluation while activation read the live file. A store symlink pointing out of the store, such as home-manager's `mkOutOfStoreSymlink` makes, has the same problem and is not caught. A NixOS entry with `systemdService` set and `mode = "startPath"` is the exception: its BASE is kept in a file beside the target, so it may name a runtime path.
- `whileRunning` handles an app that rewrites its own configuration while it runs, whose write between config-graft's read and its write would otherwise be lost. See below.

### `whileRunning`

`whileRunning.skip` is a list of process names. While any of them is running, activation skips the entry with a warning and leaves it untouched until the next activation.

- Names are matched exactly, as `pgrep -x` matches them, against every user's processes: on macOS the basename of `argv[0]` in full (normally the executable's file name), on Linux the kernel's 15-byte command name, so a longer name is cut to match.
- A `pgrep` that fails also skips the entry.
- The check narrows the race rather than closing it: an app that starts after the check, or writes while the reconcile runs, can still lose a write.

On macOS, `whileRunning.restart` takes bundle ids and quits the app instead of skipping:

- Each listed app that is running is asked to quit with an Apple Event and given `whileRunning.quitTimeout` seconds (default 10) to exit. The entry is reconciled, and the apps that were running are relaunched in the background, even when the reconcile fails.
- An app is never force-killed. If one doesn't exit in time, the quit fails, or the running check fails, the entry is skipped with a warning, and the apps it asked to quit that have exited are relaunched. One still running (behind a save dialog, say) is left alone, and isn't relaunched if it quits later. An app that isn't installed counts as not running.
- `skip` is checked first and skips without quitting anything. A home-manager dry run only reports what it would quit.
- The first quit asks for the Automation permission: macOS prompts, naming the app that runs the activation (your terminal, say) and the app being quit. Until it is allowed under System Settings > Privacy & Security > Automation, the entry is skipped.
- A nix-darwin entry quits and relaunches the app as `system.primaryUser`, which must be set. Setting `restart` on a non-macOS host fails the build.

### When an entry fails, or is skipped

An entry that fails to reconcile fails the activation. Under home-manager the activation stops there. Under NixOS and nix-darwin every other entry is still reconciled first, and the activation then reports the failure; nix-darwin stops before it swaps `/run/current-system`, so the next switch prunes against the generation before the failed one.

A skipped entry still advances BASE. When the activation warns about an entry and carries on, the new generation still records that entry's settings as the ones last applied. So a key you removed from `settings` in that generation is never pruned; it stays in the app's configuration until you remove it by hand. That happens for:

- a `skip` match or a failed `pgrep`, and a blocked `restart`;
- a failed or empty `defaults export`.

A failed graft or `defaults import` fails the activation (above), which under home-manager and nix-darwin ends it before BASE moves, so the next activation retries against the old one. On nix-darwin that holds only until a reboot: `darwin-rebuild` has already pointed the system profile at the failed generation, and boot re-links `/run/current-system` to it. It cuts both ways: entries that did succeed in a failed run are next reconciled against the older BASE too. NixOS never ends early: it records a failed snippet and carries on, so there every skip and failure advances BASE. This is deliberate: BASE comes from the previous generation, not from mutable state.

### What activation runs

Most entries are a short snippet in the activation script that calls helper scripts packaged with the modules and built with your nixpkgs; a `"startPath"` entry's merge runs when its service starts instead:

- `config-graft-activate-file`: a file entry's graft, then its `unprunedSettings`.
- `config-graft-activate-cfprefsd`: a `cfprefsdDomain` entry's `defaults export`, graft and `defaults import`.
- `config-graft-while-running`: `whileRunning`'s skip, quit and relaunch.
- `config-graft-start-path` (NixOS): a `"startPath"` entry's merge. Each such entry is an `ExecStartPre=` line of its own in the service's drop-in, so `systemctl cat` lists one per entry.
- `config-graft-start-path-seed` (NixOS): the copy of BASE an entry moving into `"startPath"` starts from.

A directory entry calls config-graft directly. The helpers' own messages start with `config-graft:`, under home-manager too, and warnings go to stderr; a home-manager dry run prints the commands it would run instead.

The helpers read `CONFIG_GRAFT_DEFAULTS`, `CONFIG_GRAFT_OSASCRIPT`, `CONFIG_GRAFT_OPEN`, `CONFIG_GRAFT_LAUNCHCTL`, `CONFIG_GRAFT_SUDO`, `CONFIG_GRAFT_ID` and `CONFIG_GRAFT_SLEEP` to locate the tools they run. home-manager's activation runs in your environment, so leave these unset: one set in your shell replaces that tool for the whole activation.

### BASE across reboots (NixOS)

NixOS runs activation at every boot (and under `nixos-enter` and `nixos-install`) where `/run/current-system` doesn't exist, and the generation it activates need not be the one last activated. So each BASE also goes into the etc tree, as `/etc/config-graft` (empty on a system with no entries), and a NixOS entry takes BASE from the first of these roots that applies:

1. The last activated generation, read through `/etc/static` as it pointed before this activation's `etc` step repointed it, when that generation has `/etc/config-graft`.
2. `/run/current-system`: the previous generation on a switch.
3. The system profile, `/nix/var/nix/profiles/system`.
4. The generation being activated.

With a classic, persistent `/etc` (the default), BASE is the last activated generation after a `switch`, a reboot, `nixos-rebuild boot`, `nixos-rebuild test` and a bootloader rollback, so keys you dropped are pruned and an element you removed from a `merge` array stays removed.

What remains:

- With an overlay `/etc` (`system.etc.overlay.enable`), or a tmpfs root that doesn't persist `/etc`, there is no `/etc/static` to read at boot, so BASE comes from the system profile. That covers a bootloader rollback, but after `nixos-rebuild boot` or `test` it is the booted generation itself, which never prunes what that generation dropped and never adds the `merge`-array elements it introduced. In one narrow case it is worse than no BASE: when the profile's generation was never activated (`nixos-rebuild boot` to N, then picking the previous generation in the bootloader), a key or `merge`-array element that N added and the booted generation lacks is pruned, even though no generation ever applied it, so a value that you or the app wrote there is removed.
- With `system.nixos-init.enable`, which requires an overlay `/etc`, nothing runs at boot, and nixos-init points `/run/current-system` at the booted generation. A generation installed with `nixos-rebuild boot` is therefore not applied until the next switch, which takes it as BASE: it never prunes what it dropped and never adds the `merge`-array elements it introduced.
- A fresh install, and the first boot after upgrading config-graft without a switch, find no `/etc/config-graft` under `/etc/static` and fall through to the later roots, at boot to the generation itself: a fresh install's target that already exists gets the managed keys but not the `merge`-array elements it lacks.

nix-darwin is unchanged and reads `/run/current-system` only. Its boot doesn't run the managed entries, and a failed `darwin-rebuild` stops before it repoints `/run/current-system`, so the next switch retries against the older BASE; nix-darwin repoints `/etc/static` earlier in activation, so reading it would lose that retry.

### Removing an entry

Removing an entry forgets it: what it applied stays where it is. To take it out, remove it by hand, or keep the entry for one more activation with `settings = null` (`source = null` for `managedDirectory`; for a file entry built from `source`, drop `source` and set `settings = null`):

```nix
# 1. declared:          home.managedJson.".config/app/config.json".settings = { theme = "dark"; };
# 2. one switch with:   home.managedJson.".config/app/config.json".settings = null;
# 3. then delete the entry; `theme` is gone from the file and the app's own keys stay.
```

- A `null` entry is reconciled against an empty document, with BASE kept in the previous generation, so every key or file still holding what the entry last applied is pruned, and whatever the app or user wrote stays.
- It goes through the normal reconcile, so `whileRunning`, `followSymlinks` and the cfprefsd round trip apply as usual; `manageRoot` is ignored.
- A target or domain that doesn't exist is left alone rather than created, and a YAML file left with no keys becomes `{}`.
- The generation keeps the empty document as the entry's BASE, so the next one has nothing left to remove, and the entry can then be deleted.
- On the first generation that declares an entry there is no BASE, so `settings = null` there removes nothing.
- If the entry is skipped or fails in the generation that sets `null` (a running `whileRunning` app, a failed `defaults export`, any failure on NixOS), that generation still keeps the empty document as BASE and the next has nothing to remove. Restore the previous `settings` and set `null` again.
- `settings = {}`, the default, is different: like removing the entry, it makes the entry inactive and forgets it.

## File entries

Each JSON, plist, YAML or TOML entry takes:

- `settings`: freeform data to reconcile into the target, or `null` to remove what the entry last applied ([Removing an entry](#removing-an-entry)).
- `source`: a pre-built file instead of `settings`, from any generator, template or derivation. The two are mutually exclusive, and an entry with neither is inert.
- `format`: a `pkgs.formats`-style generator used to build `settings`, for a validating or specially configured type. It defaults to `pkgs.formats.<format>`, except for YAML, which defaults to `pkgs.formats.yaml_1_2`: config-graft reads YAML 1.2, and nixpkgs' `yaml` writes 1.1, which leaves a string such as `"1e3"` or `"0o17"` unquoted, so it would reach the target as a number.
- `followSymlinks`: when the target is a symlink, write the file it resolves to (`--follow-symlinks`), for a target linked to a file kept elsewhere, such as a dotfiles checkout. Without it, an activation that would change a symlinked target fails rather than replacing the link; one with nothing to change still succeeds. A link into `/nix/store` can't be written through even with it set. It is ignored for a `cfprefsdDomain` entry.
- `mergeKeys`: a list of `--merge-key` specs, so the records of an array of objects are matched by a field and merged in place, rather than an edited record being kept beside DESIRED's copy ([Keyed lists](arrays.md#keyed-lists---merge-key)). `"name"` keys every array of objects that has one; `"servers=name"` only the array at that path, written with the format's separator (`:` for plist). A `cfprefsdDomain` entry passes them too.
- `reconciler`: decodes a target config-graft can't parse as it stands before the merge, and encodes it again after ([A file in a wrapper](#a-file-in-a-wrapper-reconciler)).

```nix
home.managedJson.".config/app/config.json".settings = {
  theme = "dark";
  editor.fontSize = 14;
};
```

A target the first activation creates (a `cfprefsdDomain` entry creates none) is a new file owned by the user the activation runs as: root under NixOS and nix-darwin, so a service running as another user can't write it. The new file and any missing parent directories get the activation's umask applied: under NixOS and nix-darwin, which set umask 0022, the file is mode 0644 and the directories 0755. The same holds for home-manager as a NixOS or nix-darwin module, which activates under umask 0022 too; standalone home-manager applies the umask of the shell that runs `home-manager switch`.

There is no owner or mode option. On NixOS and nix-darwin, which activate as root, a rewrite keeps the owner and mode the file already has, so set them once with `chown` and `chmod` after the first activation. On NixOS a `systemd.tmpfiles` `z` rule can do that, and puts them back at every boot.

### A file in a wrapper: `reconciler`

Some apps wrap a configuration that is otherwise plain JSON, YAML, TOML or plist in something config-graft can't parse: compression, a banner, a version header. Any file entry can take a `reconciler`, which decodes the file before the merge and encodes it again after, so the merge works on the document inside. DESIRED and BASE stay plain documents in the entry's format; only the target goes through it.

A reconciler is a derivation, built like a nixpkgs package from shell phases. Each merge copies the target into a private directory beside it and runs them there, in this order:

1. `preDecode`, `decodePhase` and `postDecode` write `$decoded` from `$original`, the target's bytes as read. They are skipped on a first apply, when the target is missing or holds only whitespace, so `$decoded` starts empty.
2. `preGraft`, `graftPhase` and `postGraft` merge DESIRED into `$decoded`.
3. Only when that changed `$decoded`: `preEncode`, `encodePhase` and `postEncode` write `$result`, the bytes to write, from `$decoded` and `$original`. On a first apply `$original` is empty (or holds the target's whitespace), so `encodePhase` decides what a new file looks like.
4. `$result` replaces the target with a rename, with the target's mode (and, as root, its owner), or the umask's mode for a new file.

The defaults are `cp -- "$original" "$decoded"`, `config-graft "$@"` and `cp -- "$decoded" "$result"`, and the hooks around them are empty. `$target` names the file itself, to read only. Each phase runs in the private directory under `set -euo pipefail`, with config-graft's own arguments as its positional parameters, the target replaced by `$decoded`, which is how `graftPhase` calls the merge. Each is shellchecked when the reconciler is built. Its `PATH` holds the reconciler's `runtimeInputs`, the entry's config-graft and coreutils.

An entry's `reconciler` takes one of three values:

- `null`, the default: the entry merges into the target directly.
- A function `old: { ... }`, applied with `overrideAttrs` to the module's default reconciler, which runs the entry's `package`. `old.decodePhase` and the rest are the defaults, so a phase can extend one rather than replace it.
- A finished derivation, used as it is. `config-graft.lib.mkReconciler pkgs { ... }` builds one from the same attributes, with the flake's own config-graft, so one reconciler can serve several entries.

The merge fails, and the file is left as it is, when a phase exits non-zero, when the decode phases leave `$decoded` empty for a target that holds something, when the encode phases leave `$result` empty for a document that holds something, when the merge refuses the decoded document (one that is not the entry's format, say), when the target changed between the read and the rename, which keeps the app's write, or, as root, when the target's owner can't be kept. A message from the merge itself names the decoded copy in the private directory, a path ending in `.bannered.json.config-graft.XXXXXX/document/bannered.json`, not the target. Nothing compares the result with anything else, so phases that lose something lose it from the file: they should split and rejoin the file's own bytes, not re-serialize it.

The phases run as the merge does, with its environment: as the activating user (root for a NixOS or nix-darwin entry), or as the service's user in a start path (`mode = "startPath"`, see [Entries tied to a service](#entries-tied-to-a-service-nixos)). For an entry with `systemdService`, a change to its reconciler restarts the service, as a change to `settings` does. In activation on NixOS and nix-darwin, the phases run as root, and their private directory sits inside the target's directory, where nothing checks who else can write. A user who can write that directory, such as an app's own user in its state directory, can swap the private directory for a symlink and redirect root's writes wherever it points. Give an entry in an app-owned directory its service's start path where it has one (NixOS: `systemdService` and `mode = "startPath"`, as the NixOS examples below do), which runs as the owner, and otherwise manage it from that user's home-manager. `whileRunning`, `createIfMissing`, `followSymlinks`, `settings = null` and `unprunedSettings` work as for any entry. A home-manager dry run prints the merge's command and runs no phase. A `cfprefsdDomain` entry can't take a reconciler, since a domain has no file.

Four examples follow, each tested through the real binary in the module tests.

**Firefox's search engines (home-manager).** Firefox keeps its search engines in `search.json.mozlz4`: JSON compressed with lz4 behind Mozilla's own header, which `mozlz4a` reads and writes. Firefox rewrites the file whenever its search settings change, and it sets aside a file it can't read, or one holding no engines, and starts over from its defaults. Its default engine is guarded: `metaData.defaultEngineId` counts for an engine the user added only with `defaultEngineIdHash`, a SHA-256 of the profile directory's name, the engine's id and a disclaimer naming the app, and Firefox drops a default whose hash doesn't match (it skips the check for its built-in engines). home-manager's own `programs.firefox.profiles.<name>.search` computes that hash and writes the whole file, replacing what Firefox saved. An entry here merges instead, so leave the default to Firefox and manage what needs no hash, such as which built-in engines are hidden. Engines are records keyed by `id`, so `mergeKeys` merges into Firefox's own:

```nix
home.managedJson.".mozilla/firefox/default/search.json.mozlz4" = {
  settings.engines = [
    {
      id = "bing";
      _metaData.hidden = true;
    }
  ];
  mergeKeys = [ "engines=id" ];
  whileRunning.skip = [ "firefox" ];
  reconciler = old: {
    runtimeInputs = [ pkgs.mozlz4a ];
    decodePhase = ''mozlz4a -d "$original" "$decoded"'';
    encodePhase = ''mozlz4a "$decoded" "$result"'';
  };
};
```

Replace `default` with the profile's directory, such as `xxxxxxxx.default-release` for a profile Firefox created, and `.mozilla/firefox` with where its profiles live: `.mozilla/firefox` on older Linux installs, `.config/mozilla/firefox` on newer ones (home-manager's `programs.firefox.profilesPath`), and `Library/Application Support/Firefox/Profiles` on macOS. `whileRunning.skip` leaves the file alone while Firefox runs, since Firefox writes it from memory. Don't also set that profile's `search` options in home-manager's Firefox module, which would replace the file. Each `id` must name an engine Firefox ships for the user's region: Firefox drops a record it doesn't know at its next save, and the next activation adds it back. On a profile Firefox has not started yet, the first activation creates the profile directory and a file holding only these records; Firefox hides the built-in engine, and logs an error for the bare record until it next saves a whole file. Start Firefox once first to avoid that.

**A gzipped file (NixOS).** An app that keeps its JSON gzipped, as `config.json.gz`, needs the plainest pair. `-n` leaves out gzip's name and time stamp, so the same document always compresses to the same bytes:

```nix
environment.managedJson."/var/lib/example-app/config.json.gz" = {
  systemdService = "example-app";
  mode = "startPath";
  settings.theme = "dark";
  reconciler = old: {
    runtimeInputs = [ pkgs.gzip ];
    decodePhase = ''gzip -dc "$original" > "$decoded"'';
    encodePhase = ''gzip -cn "$decoded" > "$result"'';
  };
};
```

**A comment banner (NixOS).** An app that writes a line such as `// generated by example-app; do not edit` above its JSON needs `decodePhase` to drop the line and `encodePhase` to put it back. `encodePhase` takes the banner from `$original`, byte for byte, and writes `banner`, a default, when the target has none: a file without a banner line, or a new one where `createIfMissing` is on. A file holding only a banner is refused, since the line stays in `$decoded` and doesn't parse. `createIfMissing` is off by default for an entry with `systemdService`, as here, so the app creates the file at its first start and the entry merges into it at the next:

```nix
environment.managedJson."/var/lib/example-app/bannered.json" = {
  systemdService = "example-app";
  mode = "startPath";
  settings.theme = "dark";
  reconciler = old: {
    decodePhase = ''
      text=$(cat -- "$original")
      if [[ $text == //* ]]; then text=''${text#*$'\n'}; fi
      printf '%s' "$text" > "$decoded"
    '';
    encodePhase = ''
      banner=$'// generated by example-app; do not edit\n'
      text=$(cat -- "$original")
      if [[ $text == //* ]]; then banner=''${text%%$'\n'*}$'\n'; fi
      { printf '%s' "$banner"; cat -- "$decoded"; } > "$result"
    '';
  };
};
```

Deluge's `core.conf` ([#227](https://github.com/thanegill/config-graft/issues/227)) is this case with a JSON object in place of the comment line: a version header object, `{"file": 1, "format": 1}`, then the settings object. Its `decodePhase` drops the header and its `encodePhase` puts the original's back before the settings, or Deluge's default for a file without one.

**A gzipped TOML file with a datetime (NixOS).** TOML has a datetime type, but Nix has none, so `pkgs.formats.toml` writes a datetime given in `settings` as a quoted string, and an app that reads the value as a datetime gets a string. Fix DESIRED where it is built: generate the file, edit it in a `pkgs.runCommand`, and hand the result to `source`. config-graft's TOML codec keeps a datetime a datetime, so it reaches the target as one. This app also gzips the file, and a reconciler from `config-graft.lib.mkReconciler` decodes and encodes it, one that any other gzipped entry can share:

```nix
let
  gzip = config-graft.lib.mkReconciler pkgs {
    runtimeInputs = [ pkgs.gzip ];
    decodePhase = ''gzip -dc "$original" > "$decoded"'';
    encodePhase = ''gzip -cn "$decoded" > "$result"'';
  };
in
{
  environment.managedToml."/var/lib/example-app/backup.toml.gz" = {
    source =
      pkgs.runCommand "backup.toml"
        {
          generated = (pkgs.formats.toml { }).generate "backup.toml" {
            window.start = "2026-01-01T02:00:00Z";
            job.start = "manual";
          };
        }
        ''
          sed '/^\[window\]$/,/^\[/ s/^start = "\(.*\)"$/start = \1/' "$generated" > $out
        '';
    reconciler = gzip;
  };
}
```

The `sed` relies on the generator's own output, `start = "..."` on a line of its own under `[window]`, and is kept to that table: unquoting a value that is not a datetime gives invalid TOML, which config-graft refuses at activation, not at build time. A change to the edit changes DESIRED's store path, so for an entry with `systemdService` it restarts the service, as a change to `settings` does.

## Entries tied to a service (NixOS)

An app that keeps its configuration in memory and rewrites the whole file (Music Assistant and Home Assistant do, on a timer and on shutdown) overwrites a merge made while it runs within seconds, and never reads one it didn't load at start. On NixOS, set `systemdService` to the systemd service that owns the file, and the entry is merged only while that service is stopped. A change to a DESIRED in the store restarts the service, and `mode` says where the merge runs:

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
  unprunedSettings.providers."spotify--abc" = {
    type = "music";
    domain = "spotify";
    instance_id = "spotify--abc";
  };
};
```

`mode` is set per entry; it is never worked out from the service.

Everything the module adds to the service, its restart trigger and a `"startPath"` entry's `ExecStartPre` and `LoadCredential`, goes in a systemd drop-in, `/etc/systemd/system/<name>.service.d/zz-config-graft.conf`, and nothing into `systemd.services`. switch-to-configuration compares a service together with its drop-ins, so a changed drop-in stops or restarts the service as `restartTriggers` would, under the service's own `stopIfChanged`, `restartIfChanged` and `reloadIfChanged`.

### `mode = "activation"` (the default)

- The entry is reconciled during activation, as root, with BASE kept in the generation, like an entry without `systemdService`. A rewrite keeps the file's owner and mode.
- switch-to-configuration stops a service whose DESIRED changed before activation and starts it after, so the app loads the merge at its start. That needs the service's `stopIfChanged` and `restartIfChanged` to stay true and `reloadIfChanged` false, which the build asserts: otherwise the service is restarted after activation, or only reloaded, and the app's own save overwrites the merge. A service with `RefuseManualStop` or `X-OnlyManualStart`, which a switch never stops, fails the build too.
- While the service runs, which on a switch means nothing it depends on changed, the entry is left alone, with a line in the switch's output. A boot activates before any service starts, so it merges every entry. A `systemctl restart` by hand merges nothing.
- A service with `DynamicUser`, or a target under the service's `StateDirectory`, `RuntimeDirectory`, `CacheDirectory` or `LogsDirectory`, fails the build: systemd sets those up only at the service's start, and removes a `RuntimeDirectory` at its stop. Use `"startPath"`.
- `source` must be in the store, as for any activation entry.

### `mode = "startPath"`

- The merge is an `ExecStartPre` after the service's own `preStart`, so it lands on what that left, a file the `preStart` seeds or rewrites included. It runs config-graft as the service's user, a `DynamicUser` included, after systemd has set up the `StateDirectory`, so a file the app owns stays its own, with its mode.
- With `PermissionsStartOnly = true` (deprecated, but still set by some nixpkgs modules), `ExecStartPre` runs as root instead. The merge still works, since a rewrite as root keeps the file's owner, but `basePath` is then root's, and a target `createIfMissing` creates is root's with mode 0600, which the app can't read.
- DESIRED reaches the service through `LoadCredential`, so `source` may be a root-only file outside the store, such as a sops-nix template; it is never copied into the store. A change to such a file restarts nothing by itself: have its producer restart the service (sops-nix's `restartUnits`).
- BASE is kept in a file beside the target, `basePath`, by default `.<name>.config-graft-base`, written as the service's user (mode 0600) only after the merge succeeds. It holds what DESIRED held, secrets included. Because BASE is the file last applied, not a copy kept in the generation, a key dropped from a runtime `source` is pruned.
- A failed merge fails the start, and BASE stays as it was.
- The merge runs only when the service starts. A switch that changes DESIRED restarts it, but one that only reloads it (`reloadIfChanged`) or leaves it running (`restartIfChanged = false`, `RefuseManualStop`, `X-OnlyManualStart`) applies the change at its next real restart.
- A `DynamicUser` service may get another UID at its next start; systemd hands its `StateDirectory` over to it, so the default `basePath` stays readable. A `basePath` outside that directory, or a service whose static `User=` changes, leaves BASE unreadable to the new user: config-graft warns and merges without pruning for that start, and the BASE it then writes replaces the old one.
- The service's sandbox must let its user write the directories holding the target and `basePath`. A service with `confinement.enable` fails the build: its chroot holds only what the service's own options name, not the drop-in's `ExecStartPre`.
- Each `ExecStartPre` names the config-graft package and its helper script, so upgrading config-graft, or a nixpkgs change that rebuilds the helper, changes every such service, and the next switch restarts it.

### In both modes

- `createIfMissing` is off by default for an entry with `systemdService`. A missing or empty target is then skipped, with a line in the switch's output or the service's journal, and the app creates the file. `"startPath"` merges at the next start; `"activation"` at the next activation that finds the service stopped, which is a switch that changes the entry's DESIRED, or a boot. Keep it off for a file only the app may create, such as Home Assistant's `.storage` files. Turn it on to create the target from DESIRED, as an entry without `systemdService` does: in `"activation"` as root, mode 0644 under activation's umask 0022; in `"startPath"` as the service's user, mode 0600, since the merge runs under umask 0077.
- `unprunedSettings` is written at every merge but never recorded in BASE, so it is never pruned: for keys the app can't load a record without, such as a provider's identity fields, which pruning the record's other fields must not take with them. It is merged second, after `settings` or `source`, with `--no-prune`. It is generated as `settings` is, so a plist entry with `binary = false` fails the build if it holds a character an XML plist can't carry. A key set in both `settings` and `unprunedSettings` fails the build; a runtime `source` can't be checked, and there `unprunedSettings` wins at every merge. Dropping a record from both leaves it holding only its `unprunedSettings` keys, so the app sees it with its defaults. With `settings = null` it is still written, so drop it as well to remove a record. It needs `systemdService`. `mergeKeys` applies to both merges, so a record in `unprunedSettings` lands on the same record `settings` merged.
- `systemdService` names a service NixOS defines, without `.service`. A name it does not define gets a drop-in for a service that doesn't exist, and the build warns: such a service never runs, so `"activation"` merges at every switch, under the running app the name was meant for, and `"startPath"` never merges. A service from `systemd.packages` with only NixOS overrides has no `ExecStart` in the configuration either, and gets the same warning. An instance of a packaged template unit (`foo@bar`) that NixOS doesn't define is stopped, and not started again, when its last entry is removed, since switch-to-configuration then counts it as removed.
- `whileRunning` does not apply, and setting `whileRunning.skip` fails the build.
- An entry's `settings` or `source` may read anything in `config.systemd.services` or `config.systemd.units`, its own service's included, since the module adds nothing there.

### Moving an entry into or out of `"startPath"`

`"startPath"` keeps BASE in a file beside the target, `basePath`, and every other entry keeps it in the generation. A switch can move an entry either way, and drop keys in the same switch: they are pruned. Adding or removing `systemdService` while the entry stays in `"activation"` keeps BASE in the generation, as before.

- **Out of `"startPath"`** (to `"activation"`, or by dropping `systemdService`): the previous generation keeps no BASE for the entry, so activation takes its leftover `basePath`, the DESIRED last applied, as BASE (never through a symlink). After both merges succeed it deletes the file, secrets from a runtime `source` included. After a failure, or while an `"activation"` entry's service is still running, it keeps the file for the next activation. With no `basePath` (the service never started in `"startPath"`), it takes the copy described below instead.
- **Into `"startPath"`**: the `ExecStartPre` can't reach the previous generation, so while the entry has no `basePath`, activation copies the BASE that generation keeps for the entry, root-only, to `/run/config-graft/seeds/`, and the service's drop-in loads it as a credential. The first start that finds no `basePath` takes it as BASE. Activation removes the copy once `basePath` exists, or once the entry is no longer in `"startPath"`, and a reboot clears it: a first start after a reboot prunes nothing. systemd caps a service's credentials at 1 MiB in total, and the copy counts once, so a service whose start-path DESIREDs come near half that fails its first start after such a move.

Removing a `"startPath"` entry altogether leaves `basePath` behind, holding the last DESIRED, secrets included: delete it by hand. If you don't, and an entry for the same target is declared again later, in either mode, its first merge takes that file as BASE: every key whose value still equals what the removed entry last applied is pruned, even if the app or you set it since. An `"activation"` entry then deletes the file. To declare the entry again without that, delete the old `basePath` first.

nix-darwin and home-manager have no `systemdService`: launchd neither stops a job around activation the way switch-to-configuration stops a service, nor has a start hook that runs as the job's user before the program, so those entries are reconciled in activation as before.

## plist entries

plist entries take two more options.

### `cfprefsdDomain`

Set it to a preference domain (`com.example.app`) to reconcile through `cfprefsd` with `defaults` instead of editing the file, so the change isn't lost to cfprefsd's in-memory cache. `target` is ignored in this mode.

- macOS only, asserted at build time.
- Per-user domains under home-manager; system-wide domains under nix-darwin. nix-darwin activates as root, so there a domain id is addressed by path as the any-user domain, `/Library/Preferences/<id>` (`NSGlobalDomain` as `/Library/Preferences/.GlobalPreferences`); anything holding a `/` must be an absolute path and is used as given (a build-time assertion says so). A user's own value for a key still overrides it for that user.
- The scratch file always goes through as a binary plist, because `defaults export` hands over binary and `defaults import` reads it back, so nothing a domain holds is squeezed through XML.
- The import replaces the whole domain, so when `defaults export` fails or writes nothing, the entry is skipped with a warning and the domain left untouched; the rest of the activation carries on. A domain that doesn't exist yet exports as an empty dictionary and is created.
- A graft that fails is never imported, and the failure fails the activation ([see above](#when-an-entry-fails-or-is-skipped)).
- A running app keeps its own copy of its preferences, so quit it before switching and relaunch it afterwards: `whileRunning.restart` does that for you, or `whileRunning.skip` leaves the domain alone while the app runs. Since the import replaces the whole domain, a write the app makes during the run is lost even under keys the entry doesn't manage.

### `binary`

`binary = true` builds a binary DESIRED (running the entry's `format` generator, then converting with libplist at build time) and forces the write with `--plist-format binary`. With `source`, it only forces the binary write.

- It defaults to `true` for a `cfprefsdDomain` entry and `false` otherwise.
- A file entry rarely needs it. At `false` the write follows the target's own encoding, so a binary Preferences file stays binary and keeps its dates and bytes.
- Set it when `settings` hold a character XML 1.0 forbids, such as the ESC (`0x1B`) separators in `NSUserKeyEquivalents`. If such a character appears while `binary` is false, a build-time assertion says so, rather than the reconcile refusing at activation.

See [formats.md](formats.md#plist) for what XML can and can't carry.

### Floats in `settings`

A float in plist `settings` goes through nixpkgs' `lib.generators.toPlist`, which writes six decimal places: `0.123456789` becomes `0.123457`, and `1.0e-7` becomes `0.000000`. That holds for `binary` and `cfprefsdDomain` entries too, since both are built from that XML. For more precision, build the entry from `source`, or give `format` a generator that keeps it.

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
