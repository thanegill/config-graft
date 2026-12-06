# Nix modules

The flake ships modules for home-manager, NixOS and nix-darwin. Each format gets a `managed<Format>` option. Every entry reconciles its `settings` (or `source`) into a live file on each activation: keys the app wrote are kept, and keys you drop are pruned, with the previous generation's snapshot as BASE.

For a complete, working `flake.nix` per platform, start with [`examples/`](../examples).

## What the flake exposes

- `homeManagerModules.default`: `home.managed{Json,Plist,Yaml,Toml}` and `home.managedDirectory`. Targets are relative to `$HOME`: an absolute target under it is taken relative to it, as in `home.file`, and one outside it fails evaluation. The entries run after `linkGeneration`, so an entry moved from `home.file` finds its old store link already removed.
- `nixosModules.default` and `darwinModules.default`: `environment.managed*` with absolute targets, reconciled during system activation, after `/etc` is set up. On NixOS a file entry can instead be merged in a service's start path ([below](#entries-merged-in-a-services-start-path-nixos)).
- `overlays.default` (optional): adds the `config-graft` CLI to `pkgs`. The modules don't need it, since they run the flake's own build by store path.

## Every entry

- The attribute name is the target path; set `target` to use a different one. Under NixOS and nix-darwin the target must be an absolute path, or the build fails (a `cfprefsdDomain` entry, which ignores `target`, is exempt). A name may hold a space or other characters a store path can't, such as the space in `Application Support`.
- Two entries that reconcile one target, or one `cfprefsdDomain`, fail the build, even in different formats. Each would reconcile against its own BASE: a key both set flips on every activation, and a key moved between them is pruned by one and re-added by the other. Set the keys in one entry; the module system merges `settings` from several modules into it. Targets are compared as written, so `app.json` and `./app.json` are not caught, and neither is a file entry inside a managed directory, a home-manager domain spelled two ways (`-g` and `NSGlobalDomain`), or a cfprefsd entry beside a file entry on its domain's plist.
- Each entry's BASE snapshot is named from its name with nixpkgs' `escapeSystemdPath`. Two names that simplify to the same path (once `.`, `//` and a leading or trailing `/` are resolved) fail the build, as does a name that is `.` or holds a `..` that can't be resolved.
- `package` is the config-graft build for this entry. The default for every entry is `home.managed.package` (or `environment.managed.package`), which defaults to this flake's own build.
- `source` is a path literal (`./app.json`, which is copied into the store) or a path inside the Nix store, such as a derivation or a file in one. A string naming a path outside the store fails evaluation: on NixOS and nix-darwin the snapshot would link the live file, so nothing dropped from it would ever be pruned, and under home-manager the snapshot would be a copy taken at evaluation while activation read the live file. A store symlink pointing out of the store, such as home-manager's `mkOutOfStoreSymlink` makes, has the same problem and is not caught. A NixOS entry with `unit` set is the exception: its BASE is a file, not a snapshot, so it may name a runtime path.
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

### BASE across reboots (NixOS)

NixOS runs activation at every boot (and under `nixos-enter` and `nixos-install`) where `/run/current-system` doesn't exist, and the generation it activates need not be the one last activated. So the snapshots also go into the etc tree, as `/etc/config-graft` (empty on a system with no entries), and a NixOS entry takes BASE from the first of these roots that applies:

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

- A `null` entry is reconciled against an empty document, with the previous generation's snapshot as BASE, so every key or file still holding what the entry last applied is pruned, and whatever the app or user wrote stays.
- It goes through the normal reconcile, so `whileRunning`, `followSymlinks` and the cfprefsd round trip apply as usual; `manageRoot` is ignored.
- A target or domain that doesn't exist is left alone rather than created, and a YAML file left with no keys becomes `{}`.
- The generation records the empty document as the entry's snapshot, so the next one has nothing left to remove, and the entry can then be deleted.
- On the first generation that declares an entry there is no BASE, so `settings = null` there removes nothing.
- If the entry is skipped or fails in the generation that sets `null` (a running `whileRunning` app, a failed `defaults export`, any failure on NixOS), that generation still records the empty snapshot and the next has nothing to remove. Restore the previous `settings` and set `null` again.
- `settings = {}`, the default, is different: like removing the entry, it makes the entry inactive and forgets it.

## File entries

Each JSON, plist, YAML or TOML entry takes:

- `settings`: freeform data to reconcile into the target, or `null` to remove what the entry last applied ([Removing an entry](#removing-an-entry)).
- `source`: a pre-built file instead of `settings`, from any generator, template or derivation. The two are mutually exclusive, and an entry with neither is inert.
- `format`: a `pkgs.formats`-style generator used to build `settings`, for a validating or specially configured type. It defaults to `pkgs.formats.<format>`, except for YAML, which defaults to `pkgs.formats.yaml_1_2`: config-graft reads YAML 1.2, and nixpkgs' `yaml` writes 1.1, which leaves a string such as `"1e3"` or `"0o17"` unquoted, so it would reach the target as a number.
- `followSymlinks`: when the target is a symlink, write the file it resolves to (`--follow-symlinks`), for a target linked to a file kept elsewhere, such as a dotfiles checkout. Without it, an activation that would change a symlinked target fails rather than replacing the link; one with nothing to change still succeeds. A link into `/nix/store` can't be written through even with it set. It is ignored for a `cfprefsdDomain` entry.

```nix
home.managedJson.".config/app/config.json".settings = {
  theme = "dark";
  editor.fontSize = 14;
};
```

A target the first activation creates (a `cfprefsdDomain` entry creates none) is a new file with mode 0644 whatever the umask, owned by the user the activation runs as: root under NixOS and nix-darwin, so a service running as another user can't write it. Missing parent directories get the activation's umask applied: mode 0755 under NixOS and nix-darwin, which set umask 0022, and your own umask under home-manager.

There is no owner or mode option. On NixOS and nix-darwin, which activate as root, a rewrite keeps the owner and mode the file already has, so set them once with `chown` and `chmod` after the first activation. On NixOS a `systemd.tmpfiles` `z` rule can do that, and puts them back at every boot.

## Entries merged in a service's start path (NixOS)

An app that keeps its configuration in memory and rewrites the whole file (Music Assistant and Home Assistant do, on a timer and on shutdown) overwrites a merge made during activation within seconds, and never reads it without a restart. On NixOS, set `unit` to the systemd service that owns the file, and the entry is merged at every start of that service instead, while the app is stopped:

```nix
environment.managedJson."/var/lib/music-assistant/settings.json" = {
  unit = "music-assistant";
  source = config.sops.templates."music-assistant.json".path;
  unprunedSettings.providers."spotify--abc" = {
    type = "music";
    domain = "spotify";
    instance_id = "spotify--abc";
  };
};
```

- The merge is an `ExecStartPre`, placed before the unit's own, that runs config-graft as the unit's user, a `DynamicUser` included, after systemd has set up its `StateDirectory`. A file the app owns stays its own, with its mode.
- DESIRED reaches the unit through `LoadCredential`, so `source` may be a root-only file outside the store, such as a sops-nix template; it is never copied into the store. Only a `unit` entry may name such a path.
- BASE is `baseFile`, by default `.<name>.config-graft-base` beside the target, written as the unit's user (mode 0600) only after the merge succeeds. It holds what DESIRED held, secrets included. Because BASE is the file last applied, not a generation snapshot, a key dropped from a runtime `source` is pruned.
- A change to a DESIRED in the store changes the unit, so a switch restarts it, as the unit's `restartIfChanged` and `stopIfChanged` say; a switch that changes nothing leaves the running service alone. A runtime `source` is not watched: have its producer restart the unit (sops-nix's `restartUnits`).
- While the target is missing or empty, on a fresh install before the app has written it, the merge is skipped with a line in the unit's journal and the app creates the file. The next start merges.
- A failed merge fails the start, and BASE stays as it was.
- `unprunedSettings` is written at every start but never recorded in BASE, so it is never pruned: for keys the app can't load a record without, such as a provider's identity fields, which pruning the record's other fields must not take with them. It is merged second, after `settings` or `source`, with `--no-prune`. A key set in both `settings` and `unprunedSettings` fails the build; a runtime `source` can't be checked, and there `unprunedSettings` wins at every start. Dropping a record from both leaves it holding only its `unprunedSettings` keys, so the app sees it with its defaults.
- The unit's sandbox must let its user write the directories holding the target and `baseFile`. `whileRunning` does not apply, and setting `whileRunning.skip` fails the build.
- Activation skips a `unit` entry, and it has no snapshot in the generation.

nix-darwin and home-manager have no `unit`: launchd has no start hook that runs as the job's user before the program, so those entries are reconciled in activation as before.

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
