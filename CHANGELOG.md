# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Nix modules: `settings = null` removes what an entry last applied** ([#31](https://github.com/thanegill/config-graft/issues/31)), and `source = null` does for `managedDirectory`. The entry stays declared and is reconciled against an empty document, with the previous generation's snapshot as BASE, so only what it applied is pruned; a missing target or domain is not created, and `manageRoot` is ignored. Removing an entry, or leaving `settings` empty, still forgets it and leaves its keys in place.
- **Nix modules:** a per-entry `followSymlinks` option passes `--follow-symlinks`, so a target linked to a file kept elsewhere is written through the link.
- **A scoped `--merge-key` whose PATH names no array is reported on stderr**, such as a key copied in the quoted form a warning prints (`x."[b]"`), which used to merge by value with nothing said.
- **Man pages:** the Nix package installs config-graft(1) and one page per subcommand, generated from the `--help` text, plus the guides config-graft-formats(7), -arrays(7) and -directory(7), generated from docs/. All are built by `cargo xtask man` and cross-referenced under SEE ALSO.
- **Warnings on stderr whenever a run changes a value beyond the managed edits**, naming the key path: an input array holding the same value (or `--merge-key` key) twice where a copy is dropped ([#49](https://github.com/thanegill/config-graft/issues/49)), and a plist `Date` floored to a whole second for XML output. They never change the exit code.
- **plist:** a date-floor collapse is judged over an array's elements, so one inside an array of dicts, under a `--merge-key` (a key the floor made equal, in one input or across both), or in an array inside a keyed record (`servers[name="web"]:tags`) is reported ([#37](https://github.com/thanegill/config-graft/issues/37)). A value inside an array is named by its element (`k[0]:d`, not `k:d`), and a repeat counts the most times one original occurs.
- **plist:** an XML write refuses (exit 1) to introduce a string or key holding a character XML can't carry, such as the ESC `0x1B` in `NSUserKeyEquivalents`. A value an XML target already holds is written through with a warning.
- **JSON is parsed and printed by `json-syntax`** instead of `serde_json`, which removes the `$serde_json::private::Number` magic key that silently turned an app's object into a number. `--diff` output is unchanged.
- **`managedPlist`:** a build-time assertion rejects `settings` holding an XML-illegal character while `binary` is false.
- **Modules: `whileRunning.skip`** on every managed entry: a list of process names that, while any is running, skip the entry with a warning, so a running app's own write isn't lost ([#32](https://github.com/thanegill/config-graft/issues/32)). Matched with `pgrep -x`; on Linux the name is cut to 15 bytes. A skipped entry still advances BASE, so a key removed from `settings` in a generation that skips it is not pruned (see docs/nix-modules.md).
- **Modules: `whileRunning.restart`** (macOS): bundle ids of apps to quit before the entry is reconciled and relaunch afterwards, never force-killed; one that won't quit within `quitTimeout`, or a refused quit (Automation permission), skips the entry. A nix-darwin entry acts as `system.primaryUser`.

### Changed

- **A TARGET already holding the result is left as it is, whatever its layout** (JSON, plist). Whether a run changes anything is now decided by value rather than by comparing config-graft's own serialization with the file's bytes, so compact JSON, an Apple-written plist that shares objects or spells a real `1.0`, and a file indented differently from `--indent` are no longer rewritten on every run, and `--check` exits 0 for them instead of 3 with an empty `--diff`. A sub-second date an XML run floors still counts as a change, and so does `--plist-format xml` or `binary` forcing the encoding the file is not in (`--check` exits 3 with an empty `--diff` there, as before). Duplicate keys such a file holds, and an OpenStep plist's text form, are likewise left as they are until a value changes. YAML and TOML already left such a file byte-identical.
- **Breaking:** Nix modules: an entry's snapshot is named with nixpkgs' `escapeSystemdPath`, so two entry names that are different paths can no longer share one (`a/b.json` and `a-b.json` did); two names that are one path once `.`, `//` and a leading or trailing `/` are simplified fail the build. The snapshot moves for every NixOS and nix-darwin entry named by an absolute path (the leading `/` is dropped) and every home-manager entry whose name holds a `-`, starts with `.`, or holds a space or other punctuation, which covers most entries. The first switch after upgrading finds no BASE for those entries and reconciles each as a first apply: managed keys are written as usual, but a key dropped from `settings` in that same switch is not pruned, so drop it in a later switch. From the next switch on, pruning works as before. An entry name holding a `..` that cannot be resolved, or one that is `.`, now fails evaluation.
- **Breaking:** NixOS and nix-darwin: a `managed*` entry whose `target` is not an absolute path fails the build, and so does a `cfprefsdDomain` that holds a `/` but does not start with one. Both were used as given, relative to wherever activation ran. A `cfprefsdDomain` entry ignores `target`, so its `target` is exempt, and a bare domain id such as `com.example.app` is still addressed under `/Library/Preferences`.
- **Breaking:** nix-darwin `managedPlist`: a `cfprefsdDomain` is the system-wide domain (`/Library/Preferences/<id>`), as documented, instead of root's own user domain. Keys earlier generations wrote stay in root's domain and still win for processes running as root; find them with `sudo defaults read <id>` and remove them with `sudo defaults delete <id> <key>`. On the first switch, a key dropped from `settings` is pruned from the system-wide domain if it holds the same value.
- **home-manager:** the managed entries run after `linkGeneration`, so an entry moved from `home.file` finds its old store link removed rather than failing activation on it.
- **`json --help` shows `--indent`'s default as `[default: 2]`**, as `--plist-format` already does.
- **`directory --help` and its man page show `--xattrs`'s default as `[default: all]`**, as the other flags with a default do.
- **`--help` reads as a manual:** the root help explains TARGET, DESIRED and BASE and lists the exit codes, and each subcommand describes how its format is written.
- **Building from source requires Rust 1.93 or later**, now declared as `rust-version` in Cargo.toml.
- **Breaking:** a write through a symlinked TARGET is refused (exit 1) instead of replacing the link with a regular file; `--follow-symlinks` writes the file the link resolves to. In the Nix modules, a symlinked target fails activation when a change is pending, unless its entry sets `followSymlinks`.
- **directory:** `--diff` shows each xattr as `name=` plus the first 8 hex digits of its value's SHA-256, which is stable across Rust releases. Every xattr digest in existing output changes once.
- **Breaking:** `--base PATH` together with a positional BASE is a usage error (exit 2), even if one is empty; the flag used to win silently.
- **Breaking:** plist output keeps the target's encoding. `--plist-binary` is replaced by `--plist-format follow|xml|binary` (default `follow`); `--plist-format binary` is the old flag, `--plist-format xml` the old default, and `--plist-binary` is gone (exit 2).
- **`managedPlist`:** a file entry at its defaults no longer rewrites a binary target as XML ([#43](https://github.com/thanegill/config-graft/issues/43)), so an ESC the app wrote no longer fails activation and sub-second dates aren't floored.
- **`managedPlist`:** the cfprefsd path always writes binary, and `binary` defaults to `true` for a `cfprefsdDomain` entry.
- **`managedPlist`:** a binary DESIRED is built with the entry's own `format` generator and `plistutil`, so a `format` override now applies on the binary path too.
- **directory:** `Foo` and `foo` in one tree are kept where TARGET's filesystem keeps them apart, so a tree refused on Linux before is accepted there. Where the filesystem stores them as one file, the run refuses while writing, after the first is written; `--check` and `--diff` don't report it.
- **A managed value equal to TARGET's is left as TARGET spells it**, so a JSON `2.50` no longer rewrites `2.5` while `--diff` shows nothing.
- **YAML: a key added to a flow mapping closed on its last entry's line is written inside it** ([#51](https://github.com/thanegill/config-graft/issues/51)), so adding `b: 2` to `x: {a: 1}` writes `x: {a: 1, b: 2}` and to minified JSON `{"a":1}` writes `{"a":1,"b":2}`. Such a write used to be refused (exit 1) at any size, since the new key went on a line of its own after the closing brace; under 32,000 nested mappings on one line the refusal also took 8 seconds and 15 GB, and 128,000 now take under 2 seconds and 1.8 GB. The new entry is written in flow form in the mapping's own style (SPEC §5a). A flow mapping closed on a later line, such as one with a trailing comma before a `}` on its own line, is edited as before. Renaming a key in each of many such mappings on one line is still refused, but 32,000 of them took 6 seconds and 9.0 GB to refuse and now take a quarter of a second.

### Removed

- **Breaking:** `--array-strategy` is gone, with its `replace`, `set` and `concat` values: arrays are always merged three-way against BASE (what `merge`, the default, did), and passing the flag at all is a usage error (exit 2). There is no longer a way to own a list wholesale: an element the app adds is kept, and a managed element the app deletes is not restored. A list of records the app edits is best matched with `--merge-key`.
- **Breaking:** `--sort-keys` is gone (exit 2): output keeps TARGET's key order and appends new keys in DESIRED's order; the in-place YAML/TOML editors could never sort existing keys without moving comments.

### Fixed

- **YAML: a string is written so it reads back as a string.** `"0o644"` and `"+.inf"` were written plain on a first apply and read back as numbers, with exit 0, and every later run then refused. Strings a YAML 1.1 reader would retype (`y`, `off` in any letter case, `0b101`, `1_000`, `2001-01-01`) are now quoted too, and U+0085, U+2028, U+2029, U+FEFF and the control characters saphyr left raw (BEL, BS, VT, FF, ESC, DEL) are escaped. A first apply is checked to read back as the result, as an in-place edit already was.
- **YAML, TOML: a leading UTF-8 byte-order mark is kept and not read as content.** YAML read it as part of the first key, so a managed key there was added a second time (a duplicate key) and never pruned, and a file opening with a BOM and a comment was refused as invalid. TOML dropped it on every write.
- **Nix modules:** an entry whose name holds a character a store path cannot, such as the space in `Library/Application Support/...`, builds on NixOS and nix-darwin, where the toplevel split its snapshot link at the space. A custom `format` whose generator uses `builtins.toFile` or a raw derivation also evaluates for such a name, where it failed with "contains illegal character".
- **home-manager:** a `home.file` entry whose `target` is a managed entry's target fails evaluation with the "both manage" overlap message, which now names the `home.file` entry that links the target. The overlap check compared names, so `home.file.cfg = { target = "app.json"; ... }` beside `managedJson."app.json"` evaluated, and activation put a store symlink and an in-place reconcile on the same `~/app.json`. That missed every `xdg.configFile`, `xdg.dataFile`, `xdg.stateFile` and `xdg.cacheFile` entry, which home-manager names by absolute path, and any `home.file` entry named by an absolute path under the home directory. A `home.file` entry that shares only its name with a managed target, or that is disabled, is no longer refused.
- **A failed entry fails a NixOS or nix-darwin activation**: the system script runs every entry, then exits non-zero; it used to report success unless the failing entry was last. home-manager still stops at the first failure.
- **`managedPlist`:** a failed or empty `defaults export` no longer wipes the domain ([#59](https://github.com/thanegill/config-graft/issues/59)); the entry is skipped with a warning, and a graft that fails is never imported.
- **An app's write to TARGET during a run is no longer silently overwritten** (JSON, YAML, TOML, plist). A run read TARGET, reconciled, then renamed its result over the file without checking that TARGET still held what it had read, so anything the app saved in between was lost, even under a key config-graft does not manage. A run now works from a single read of TARGET and compares the file it writes (the resolved file under `--follow-symlinks`) with those bytes just before the rename; if they differ, it discards its result and reconciles again from the new contents, reporting each such pass on stderr. A retry that finds TARGET empty or missing after an earlier pass saw it hold something writes nothing and counts as another change, since that is an app caught between truncating its file and refilling it, and reconciling it as a first apply would write DESIRED alone over every key the app owns. After 3 passes that all found TARGET changed, it **refuses** (exit 1), naming the file and leaving it as the other process wrote it. This narrows the window rather than closing it: `rename(2)` cannot be made conditional, so a write landing between the final comparison and the rename is still replaced. Each pass prints its own `--diff` and warnings. Runs that write nothing are unaffected, and directory mode is unchanged.
- **YAML:** a prune that removes every key writes `{}` (after any comments, before a document-end `...`) instead of being refused or leaving a comment-only file most loaders read as null; a later run that adds keys replaces it.
- **A warning or refusal names an empty key `""`** (`l.""`), as `--diff` does, where it printed nothing between the separators (`l.`).
- **`--diff` shows an empty object added or removed** (`+ a = {}`), where it printed nothing while `--check` reported the change.
- **Key paths and parser messages are escaped as Rust's `escape_debug` does** in warnings, refusals and `--diff`, so C1 controls, bidi and other format characters, non-ASCII spaces and unassigned code points no longer reach the terminal raw; `"`, `\`, `'`, tab, newline and carriage return now print as `\"`, `\\`, `\'`, `\t`, `\n` and `\r`, and a selector field holding a bracket or opening with `"` is quoted.
- **TOML, plist:** `--diff` shows a non-finite float as `inf`, `-inf`, `nan` or `-nan` instead of `null`, which read as a different value; what was written was already right.
- **TOML:** a CRLF file keeps its line endings instead of being rewritten entirely to LF, even by a run that changed nothing (where `--check` also exited 3); a file that mixes endings takes the one most of its lines have.
- **YAML:** the refusal for an unsafe edit no longer says anchors and aliases are unsupported; it names an edit that would change what an alias resolves to, and so does `yaml --help`.
- **YAML:** a key added after an alias to a mapping or sequence (`b: *x`, `<<: *base`) is written after it instead of above earlier keys or refused, and such an alias can now be pruned or replaced.
- **YAML:** a key added to a mapping whose first entry is an explicit `? key` or an anchored or tagged key is written instead of refused; a comment indented under such a key is kept above a key added after it, and removed with it when it is pruned.
- **YAML:** adding keys to a nested mapping that is the last entry of its parent, and to the parent in the same run, is written instead of refused.
- **YAML:** a file whose lines mostly end in CRLF keeps that ending on the lines config-graft adds or re-renders, instead of mixing in bare LF lines.
- **A refused file says why** instead of always "is not valid <format>": the parser's message with its line and column, the 512-container depth cap, or what valid YAML holds that can't be reconciled; control and invisible characters from the file are escaped.
- **An object DESIRED declares empty survives the prune that emptied it**, instead of being deleted and re-added on the next run. YAML writes it as `key: {}`, and TOML turns an emptied dotted or implicit table into an explicit `[a]` header.
- **An object the app had already emptied survives a prune that removed nothing from it**, instead of being deleted because it was empty. Directory mode is unchanged: a directory the app emptied is still removed once DESIRED drops it, while its attributes match BASE.
- **YAML:** a DESIRED key under an existing `key: {}` is written instead of refused; a comment on its key line is dropped.
- **A declared `-0.0` replaces an existing `0.0`** ([#40](https://github.com/thanegill/config-graft/issues/40)): the sign of a zero is part of its value in every format, so an array keeps both and a `-0.0` the app rewrote as `0.0` is no longer pruned.
- **YAML:** a file nested past 512 containers is refused (exit 1) instead of crashing with a stack overflow; a deep BASE disables pruning.
- **A key holding `[` or opening with `"` is quoted in warnings and refusals** (`x."[b]"`), so it can't be mistaken for a `--merge-key` selector; directory `--diff` keeps the `/` before a name starting with `[`.
- **YAML:** a file of only comments, or a bare `---`, is an empty mapping instead of an error, and its text is kept.
- **YAML:** pruning or replacing a nested collection or block scalar that has a key after it, or adding a key after one, works and keeps the surrounding comments; it used to refuse, delete comments, or panic.
- **A privileged rewrite keeps TARGET's owner and group** instead of handing the file to root; a failed chown refuses the write.
- **A rewrite keeps the setuid, setgid and sticky bits an in-place write by this user would keep on this platform**, instead of silently dropping all three, and warns on stderr, naming the file, its old and new mode and why, when one is dropped.
- **YAML:** a file holding non-ASCII text can be edited in place; it used to be refused or panic.
- **A non-UTF-8 BASE path is accepted**, like TARGET and DESIRED.
- **YAML:** replacing a scalar with a collection, or back, under an explicit `? key` or a tagged or anchored key is written instead of refused, as a plain `key:` at the line's indent.
- **YAML writes floats as floats** (`1.0`, `-0.0`, `.inf`, `.nan`); `1.0` used to become the integer `1` and infinity a string.
- **directory:** a managed directory with a read-only mode, such as a Nix store `source`'s `0555`, can be updated, pruned or replaced after the first apply instead of failing with `EACCES`; owner-write is lifted only while it changes, then put back.
- **directory:** a DESIRED name that TARGET's filesystem stores as the same file as an existing entry (`Foo` over `foo` on APFS, or two Unicode spellings) is refused (exit 1) instead of rewriting forever, or, for a case-only rename, deleting the file.
- **An XML plist with comments before `<?xml` is recognized as XML** ([#44](https://github.com/thanegill/config-graft/issues/44)), so values the app wrote pass through.
- **The plist refusal says whether the target was binary or not recognized as XML**, since only one is fixed by dropping `--plist-format xml`.
- **A deeply nested JSON or plist file is refused instead of crashing**; the depth limit rises from 128 to 512 containers.
- **A TARGET that exists but can't be read is refused (exit 1)** instead of being treated as empty and overwritten with DESIRED.
- **plist:** an XML run floors dates to whole seconds, so `plutil` and `defaults import` accept the file; a binary write keeps full precision.
- **JSON numbers keep their source spelling** and compare by value, so high-precision decimals, big integers and exponents like `1e400` round-trip; `1e400` used to replace the whole file.
- **The array merge scales to long arrays** ([#51](https://github.com/thanegill/config-graft/issues/51)): ordering the result, warning about repeats and, in a plist run that floors dates, checking for collapses each had a step quadratic in the array's length. Two overlapping 100,000-element arrays took about a minute and now take a tenth of a second. A merge also holds less memory: it no longer copies TARGET's array before replacing it, holds the merged array twice while ordering it, or keeps hash sets of its ordering graph or a separate key index per input, so 500,000 keyed records with BASE peak at 1.5 GB rather than 2.2 GB, about 30% less. Output, warnings and exit codes are unchanged.
- **YAML writes scale to large mappings** ([#51](https://github.com/thanegill/config-graft/issues/51)): the comment-preserving writer had steps quadratic in a mapping's size. It looked up each key's entry by scanning the mapping, made each edit by moving the rest of the text, and, for a flow mapping written on one line, scanned that line once per entry. Reconciling a 256,000-key mapping took 40 to 90 seconds and now takes about one. Output, warnings and exit codes are unchanged.
- **Pruning scales to large mappings** ([#51](https://github.com/thanegill/config-graft/issues/51)), in every format and in directory mode: each pruned key, and each object a prune emptied, was removed by shifting every key after it. Pruning half of a 256,000-key JSON mapping took over a minute and now takes a third of a second. TOML's writer then removed each key from the file the same way again, so the same prune of a TOML table took several minutes and now takes about one second. Output, warnings and exit codes are unchanged.

## [0.1.1] - 2026-07-07

### Added

- `managedPlist` entries gain a plist-only **`binary`** option (default `false`). With `binary = true` the Nix module generates a **binary** plist DESIRED — via `libplist`'s `plistutil` at build time — and reconciles with `--plist-binary`, so preference values XML cannot represent (a string containing a byte illegal in XML 1.0, e.g. the ESC `0x1B` separators in `NSUserKeyEquivalents`) round-trip instead of corrupting the DESIRED. Reconciling such a domain through `cfprefsdDomain` merges the dict in place rather than clobbering it like `defaults write -dict`. `plistutil` is a build-time dependency of the module only, pulled in only for entries that opt in; the config-graft engine already read and wrote binary plist.

## [0.1.0] - 2026-07-07

### Added

- **Directory mode** (the `directory` subcommand): reconcile a whole directory *tree* instead of a single file — TARGET, DESIRED, and BASE are directories. A directory is a map and a file/symlink is an atomic leaf, so the same three-way merge preserves app-created files and prunes files you stop declaring (keeping user edits). Writes are **minimal and in place** — unchanged files keep their inode and mtime, each file write is atomic, and file contents stream source→destination (never buffered in memory) with a SHA-256 content digest for identity. A file's — and a directory's — **mode, owner (uid/gid), and extended attributes** are tracked and reconciled; an attribute that can't be applied (e.g. no privilege to `chown`) refuses the run rather than leaving a half-applied entry. Symlinks are managed by target and never followed; FIFOs/sockets/devices and non-UTF-8 filenames are refused. The root directory's own attributes are left untouched unless `--manage-root` is given. Opt-in: `directory` is never inferred from a path. Metadata drift (mode/owner/xattr, on files and directories) shows up in `--diff`, not just content changes. Replacing an app-populated directory with a file is refused rather than deleting content never under management; sibling names that collide when case-folded, and trees nested past an internal depth limit, are refused; leftover `.config-graft-tmp.` entries from an interrupted apply are ignored on read. Each directory is fsync'd once after its entry changes settle, so the renames are crash-durable.
- `--manage-root` (directory mode) to also reconcile the TARGET directory's own mode/owner/xattrs, not just its contents.
- `--no-owner` and `--xattrs <all|safe|none>` (directory mode) to narrow the metadata reconcile scope. The default manages everything (owner + all xattrs); `--no-owner` leaves uid/gid alone, `--xattrs safe` skips privileged/system namespaces, `--xattrs none` ignores extended attributes. In-scope xattrs on the target but absent from DESIRED are removed (they converge); a `chown` to the caller's own uid/gid is skipped so the common case needs no privilege.
- **TOML** support alongside JSON, plist, and YAML. Selected with the `toml` subcommand. Like YAML, an existing TOML target is edited in place (via `toml_edit`) so **comments, blank lines, and formatting are preserved** on the parts that don't change; only an empty/first-apply target is written canonically. Every write is verified to round-trip back to the intended result, refusing (and leaving the file untouched) rather than risk corruption. Date-times round-trip as atomic leaves.
- **Move-aware three-way array merge** via `--array-strategy merge`: reconciles array element membership against BASE (prune a BASE element dropped from DESIRED, keep insertions on either side, respect a user's deletion) and orders the survivors so a reordering on either side is preserved, breaking a contradictory cross-over move deterministically (generalized topological sort). Well-defined for arrays of uniquely-valued elements; use `replace` for arrays of structurally anonymous objects.
- **Conflict warnings** for `merge`: when TARGET and DESIRED reorder the same elements contradictorily, the resolved-but-arbitrary reorder is reported on stderr, naming the array's path and the elements involved. Diagnostic only — the result stays deterministic (TARGET order preferred) and the exit code is unchanged.
- **Keyed matching** for `merge` via `--merge-key`: identify object-array elements by a field so keyed records are merged in place (their fields reconciled three-way) instead of matched by whole value — a managed field can change while an app-added field survives, with no duplicate entry. `FIELD` (or `f1,f2` candidates) applies to any object-array; `PATH=FIELD` scopes it to the array at `PATH` — its full path from the document root, segments joined by the format separator (`.`, or `:` for plist) — so same-named arrays at different depths (`spec.containers` vs `spec.template.containers`) can take different rules. Falls back to value matching when a key doesn't resolve or not every element carries it; arrays of anonymous objects stay atomic (`replace`). A contradictory reorder *inside* a matched record (one of its nested arrays) is surfaced too, its warning locating it with a `[field=value]` element selector on the array key — `servers[name="web"].tags` (`servers[name="web"]:tags` for plist).
- **Nix flake modules** for declarative config management on NixOS, nix-darwin, and home-manager: `homeManagerModules.default` (`home.managed*`), `nixosModules.default` / `darwinModules.default` (`environment.managed*`), and an optional `overlays.default`. Each entry reconciles `settings` (or a pre-built `source` file) into the live file on activation, pruning keys dropped from Nix against the previous generation. Freeform entries take a `format` override; plist entries take `cfprefsdDomain` (macOS). Runs config-graft by store path, defaulting to this flake's own build; override it per entry or module-wide via `managed.package`. See `examples/` for a full flake per platform.
- `managedDirectory` (all three platforms) for the `directory` subcommand: reconcile a whole `source` *tree* into a target directory — files the app adds are kept, files dropped from `source` are pruned, and per-file mode/owner/xattrs are reconciled. Directory-specific options `manageRoot`, `noOwner` (set it on a non-root home-manager activation, since a store-built source is root-owned), and `xattrs` (`all`/`safe`/`none`) map to the CLI flags.

### Changed

- **BREAKING: the format is now a required per-format subcommand**, replacing the `--format` flag and extension inference. Invoke `config-graft json|yaml|toml|plist|directory TARGET DESIRED [BASE] [flags]`; the format is no longer guessed from TARGET's extension, and there is no `--format` flag. Each subcommand exposes only the flags that apply to it (JSON `--indent`, plist `--plist-binary`, the byte formats `--stdout`/`--sort-keys`/`--array-strategy`/`--merge-key`, directory `--manage-root`/`--no-owner`/`--xattrs`), so an unsupported flag/format pairing is now a CLI usage error (exit 2) enforced by the parser rather than a runtime check.
- **Default `--array-strategy` is now `merge`** (was `replace`): arrays are reconciled element-wise against BASE by default. Use `replace` to own a list wholesale, or for arrays of structurally anonymous objects that `merge` can't match by value.
- Diagnostic key-paths (`--diff` output and `merge` conflict warnings) use the format's separator: `.` for JSON/YAML/TOML, `:` for plist (PlistBuddy).

## [0.0.3] - 2026-06-16

### Added

- **YAML** support alongside JSON and plist. The format is inferred from TARGET's extension (`.yaml`/`.yml`) or forced with `--format yaml`. Unlike JSON/plist, an existing YAML target is edited in place so **comments, blank lines, and formatting are preserved** on the parts that don't change. Constructs that can't be edited safely — anchors/aliases, tags, multi-document streams, non-string keys — are refused (the file is left untouched) rather than risk corruption.
- `--plist-binary` to write binary plist output instead of XML (plist reads already accept either).

### Changed

- **Renamed the project to `config-graft`** (was `json-apply`) to reflect that the merge engine is multi-format (JSON, plist, YAML), not JSON-specific. The crate, binary, and command are all now `config-graft`.
- DESIRED parse/shape errors now name the specific format (e.g. "DESIRED must be a YAML mapping") instead of a generic message.
- An invalid `--indent` value is now a usage error (exit 2) rather than a runtime error (exit 1).
- Format-specific flags (`--indent`, `--plist-binary`) now error and exit when passed with a format they don't apply to, instead of being silently ignored.

## [0.0.2] - 2026-06-15

### Added

- Apple **plist** support alongside JSON. The merge engine is format-agnostic; the format is inferred from TARGET's extension (`.plist` → plist, else JSON) and can be forced with `--format json|plist`. Reads accept both XML and binary plist; output is normalized XML. `Date`/`Data`/`Uid` scalars round-trip as atomic leaves.

### Changed

- Reworked the engine onto an internal Node value model so the reconcile logic is shared across formats.

## [0.0.1] - 2026-06-12

### Added

- Initial release: three-way reconcile for app-owned JSON files (`json-apply <TARGET> <DESIRED> [BASE]`), deep-merging a managed DESIRED subset into TARGET while preserving unmanaged keys and pruning dropped keys via a BASE ancestor.
- Array strategies: atomic by default, with `--array-strategy concat|set`.
- `--check`, `--stdout`, and `--diff` modes; `--indent` control.
- An empty BASE argument is treated as no base.

[Unreleased]: https://github.com/thanegill/config-graft/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/thanegill/config-graft/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/thanegill/config-graft/compare/v0.0.3...v0.1.0
[0.0.3]: https://github.com/thanegill/config-graft/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/thanegill/config-graft/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/thanegill/config-graft/releases/tag/v0.0.1
