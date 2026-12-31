# config-graft

> **AI Disclosure:** This project falls under [Level 5: Bots coded, human understands completely](https://www.visidata.org/blog/2026/ai/). Exact model used varies by commit and is in the commit message. This is disclosed as useful context for anyone depending on, auditing, or forking this code, not because I think it lowers the bar on the quality. Reach out or report bugs the way you would for any other project.

Three-way reconcile/merge for **JSON, plist, YAML, TOML, and XML files** or a **directory tree**.

It deep-merges a *managed subset* (DESIRED) into a file the application also writes to (TARGET), while:

- **preserving** keys the app/user wrote that you don't manage,
- **pruning** keys you used to manage but dropped — but only if the user hasn't changed them, using **BASE** (the previously-applied config) as the merge ancestor.

```
TARGET  {"a":1,"b":5,"appOnly":true}
DESIRED {"c":3}
BASE    {"a":1,"b":2}
RESULT  {"b":5,"appOnly":true,"c":3}
```

`c` is added and `appOnly`, which you never managed, is left alone. `a` and `b` were dropped from DESIRED: `a` still holds its BASE value, so it is pruned, while `b` was edited since, so the edit survives.

## Install

With Nix, use the [modules](#nix-modules), or run the program from the flake: `nix run github:thanegill/config-graft -- --help`.

Without Nix, download the archive for your system from a [release](https://github.com/thanegill/config-graft/releases) after 0.1.1 (Linux on x86_64 or aarch64, macOS on Apple silicon) and unpack the program and its man pages into a prefix:

```sh
mkdir -p ~/.local && tar -xzf config-graft-v*.tar.gz -C ~/.local   # ~/.local/bin/config-graft
```

The macOS program needs macOS 14 or later. It isn't signed with an Apple certificate, so macOS blocks it after a download in a browser, until you run `xattr -d com.apple.quarantine ~/.local/bin/config-graft`.

## Usage

```sh
config-graft <FORMAT> <TARGET> <DESIRED> [BASE]   # FORMAT: json | yaml | toml | plist | xml | directory

config-graft json config.json desired.json .state/last-applied.json
config-graft json --check config.json desired.json base.json    # exit 3 if it would change
config-graft json --stdout --diff config.json desired.json       # preview without writing
config-graft json --merge-key name config.json desired.json          # match list-of-objects by `name`
config-graft json --keep ui.theme config.json desired.json base.json  # leave `ui.theme` to the app

config-graft plist app.plist desired.plist base.plist        # same merge, plist files
config-graft plist config desired                            # plist on any name (the subcommand names the format)
config-graft plist --plist-format binary app.plist desired.plist  # force a binary plist

config-graft yaml config.yaml desired.yaml                  # YAML, keeping comments
config-graft toml config.toml desired.toml                  # TOML, keeping comments
config-graft xml --merge-key configuration/folder=@id config.xml desired.xml  # XML, records keyed by an attribute

config-graft directory dest/ desired/                       # reconcile a directory tree
```

The format is a required **subcommand** (`json`, `yaml`, `toml`, `plist`, `xml`, or `directory`); each subcommand exposes only the flags that apply to it, so an unsupported flag/format pairing is a usage error rather than a runtime one. `config-graft <format> --help` lists them. Exit codes: 0 success, 1 error, 2 usage error, 3 change pending under `--check`.

Arrays are always merged three-way against BASE; [`docs/arrays.md`](docs/arrays.md) covers how, and `--merge-key` for lists of records.

## What it looks like

### Lists of records

An app keeps a list of servers, adds its own `cache` entry and records each server's `status`. You manage the replica counts:

<table>
<tr><th>servers.yaml (TARGET)</th><th>desired.yaml (DESIRED)</th></tr>
<tr>
<td valign="top">

```yaml
servers:
  - name: web
    replicas: 2
    status: healthy
  - name: db
    replicas: 1
  - name: cache
    replicas: 1
```

</td>
<td valign="top">

```yaml
servers:
  - name: web
    replicas: 3
  - name: db
    replicas: 1
```

</td>
</tr>
</table>

With `--merge-key name`, records are matched by name, so `web` is updated in place and the app's `status` and `cache` survive:

<table>
<tr><th>Command</th><th>servers.yaml after</th></tr>
<tr>
<td valign="top">

```console
$ config-graft yaml \
    --merge-key name \
    servers.yaml desired.yaml
```

</td>
<td valign="top">

```yaml
servers:
  - name: web
    replicas: 3
    status: healthy
  - name: db
    replicas: 1
  - name: cache
    replicas: 1
```

</td>
</tr>
</table>

Without a key, the edited `web` would count as a new record and appear twice. See [`docs/arrays.md`](docs/arrays.md) for how arrays merge.

### Drift checks

`--check` writes nothing and exits 3 when applying would change the file, so CI or an activation script can catch drift, and `--diff` shows what would change. Here someone switched the theme by hand, and `wordWrap` was dropped from DESIRED since the last apply:

<table>
<tr><th>settings.json (TARGET)</th><th>DESIRED and BASE</th></tr>
<tr>
<td valign="top">

```json
{
  "theme": "light",
  "fontSize": 14,
  "wordWrap": true,
  "recentFiles": ["notes.md"]
}
```

</td>
<td valign="top">

desired.json (DESIRED):

```json
{
  "theme": "dark",
  "fontSize": 14
}
```

last-applied.json (BASE):

```json
{
  "theme": "dark",
  "fontSize": 14,
  "wordWrap": true
}
```

</td>
</tr>
</table>

```console
$ config-graft json --check --diff settings.json desired.json last-applied.json
~ theme: "light" => "dark"
- wordWrap = true
$ echo $?
3
```

The app's `recentFiles` key isn't in the diff, because it was never managed.

### Directory trees

`config-graft directory` manages the files you declare in a directory, with their mode and owner, and leaves the files the app keeps there alone. Here `desired/` holds an executable hook and a private settings file, and the app's own `app/cache.db` isn't declared:

<table>
<tr><th>app/ (TARGET)</th><th>desired/ (DESIRED)</th></tr>
<tr>
<td valign="top">

```
-rw-r--r--  10  cache.db
-rw-r--r--  19  hooks/pre-commit
```

</td>
<td valign="top">

```
-rwxr-xr-x  24  hooks/pre-commit
-rw-------  15  settings.toml
```

</td>
</tr>
</table>

```console
$ config-graft directory --check --diff app desired
~ hooks/pre-commit: file(19 bytes, 0644, 501:0) => file(24 bytes, 0755, 501:0)
+ settings.toml = file(15 bytes, 0600, 501:0)
$ echo $?
3
```

Applying it rewrites the hook as `0755`, adds `settings.toml` as `0600` and doesn't touch `cache.db`. See [`docs/directory.md`](docs/directory.md) for metadata and what is refused.

## Nix modules

The flake ships modules for home-manager, NixOS and nix-darwin. Each entry reconciles its `settings` (or a `source` file) into a live file on every activation, and keeps what it applied as the next BASE:

```nix
# with config-graft.homeManagerModules.default in your modules
home.managedJson.".config/app/config.json".settings = {
  theme = "dark";
  editor.fontSize = 14;
};
```

On NixOS, an entry with `systemdService` set is merged each time that systemd service starts, before its app reads the file, for an app that keeps its configuration in memory and rewrites the whole file ([docs/nix-modules.md](docs/nix-modules.md#entries-tied-to-a-service-nixos)).

[`examples/`](examples) has a complete `flake.nix` for home-manager, NixOS and nix-darwin.

## Documentation

- [`docs/formats.md`](docs/formats.md): how each format reads and writes, including JSON number spelling, plist encodings and dates, YAML/TOML/XML in-place edits, and how XML maps onto keys.
- [`docs/arrays.md`](docs/arrays.md): the three-way array merge, and `--merge-key` for lists of records.
- [`docs/directory.md`](docs/directory.md): reconciling a directory tree, with metadata.
- [`docs/nix-modules.md`](docs/nix-modules.md): every module option, including `cfprefsdDomain` for Darwin preferences.
- `man config-graft` and `man config-graft-<format>`: the command-line reference, installed by the Nix package along with the formats, arrays and directory guides as `man 7 config-graft-formats`, `man 7 config-graft-arrays` and `man 7 config-graft-directory`.
- [`SPEC.md`](SPEC.md): the specification, and the source of truth for merge semantics.
- [`CHANGELOG.md`](CHANGELOG.md): what changed in each release.

## Develop

All tooling comes from the flake:

```sh
nix develop          # cargo, rustc, clippy, rustfmt, rust-analyzer, cargo-llvm-cov
cargo test           # unit + integration tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo llvm-cov       # source-based coverage
nix build            # hermetic build, runs the tests; ./result/bin/config-graft
nix flake check      # module tests, and the codecs over pinned corpora (tests/corpus.rs)
man ./result/share/man/man1/config-graft.1.gz
nix run . -- --help
```

## Related

- Modeled on `kubectl apply`'s three-way merge (against its `last-applied-configuration`), scoped to a single local file rather than a cluster object.
- The three-way merge of **ordered arrays** draws on Schwägerl, Uhrig & Westfechtel, "A graph-based algorithm for three-way merging of ordered collections in EMF models," *Science of Computer Programming* 113 (2015), pp. 51–81, [doi:10.1016/j.scico.2015.02.010](https://doi.org/10.1016/j.scico.2015.02.010) ([open-access conference version](https://www.scitepress.org/papers/2014/47021/47021.pdf)).
