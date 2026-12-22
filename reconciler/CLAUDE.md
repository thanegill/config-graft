# The reconciler (`reconciler/`)

## Packaged scripts (`scripts/`)

The modules' logic in shell lives in packaged scripts, one concern each, after nixos-config's pattern (the user's decision), each named after the module option or mode it implements (also the user's; the two that graft an entry during activation pair up as `config-graft-activate-<kind>`), as are its arguments after what they carry. A thin snippet calls each with `lib.escapeShellArgs` arguments, or, for a start-path entry, an `ExecStartPre=` line calls it, quoted by `utils.escapeSystemdExecArgs`:

- `config-graft-while-running` (`skip`, `quit`, `relaunch`): every `whileRunning` decision, called by `guardRunning` and `guardRestart` in `scripts.nix` around an entry's body.
- `config-graft-activate-file`: a byte-format file entry's graft, its unpruned keys, a missing target, and on NixOS the leftover `basePath` and leaving an activation-mode entry alone while its unit runs (`--skip-while-active`) (`mkEntryReconcileScript`).
- `config-graft-activate-cfprefsd`: a `cfprefsdDomain` entry's export, graft and import (`mkEntryReconcileScript`).
- `config-graft-start-path`: a start-path entry's merge, one `ExecStartPre=` per entry (`mkStartPathArgs` in `units.nix`).
- `config-graft-start-path-seed` (`clean`, `refresh`): NixOS activation's start-path seeds (`system.nix`).
- `config-graft-base` (`record`, `sweep`): every write to the BASE links. `record` replaces one link by a rename, from a temporary name of the entry's own in the same directory, under `umask 022`; `sweep` removes the links of entries no longer declared, once per activation, before the entries, or under `--dry-run` names them. `--add-root` skips `nix-store` (0.1 s a call) only for a link that already points at the BASE and that an entry of Nix's `gcroots/auto` names exactly (`listedRoot`), which is what a garbage collection goes by; anything it can't read counts as unlisted, so a mistake costs time and never the root. Its spec points `NIX_STATE_DIR` at a directory of its own. Neither removes a directory, which another entry's record may be about to use.

Rules for the scripts:

- **A script is a `writeShellspecApplication`** (`build-support/`, adapted from nixos-config with a note saying from where) in its own directory, `<name>/{package.nix,<name>.sh,<name>_spec.sh}`. Each is reached through `reconciler/scripts/default.nix`, which a module calls with its own `pkgs` by path (`scriptExe` in `scripts.nix`; `units.nix` and `system.nix` import it the same way): no overlay, and no attribute a consumer's nixpkgs lacks.
- **No Nix interpolation in a `.sh` file.**
  - Values come in as arguments, and structured data as a JSON file read with `jq`.
  - Nix tools come from `runtimeInputs`. A tool only the suite needs (jq, the real binary) goes in `nativeCheckInputs`, so a switch never builds it.
  - A tool the module chooses comes as a path argument: the entry's config-graft (`--config-graft`), and per platform `pgrep` (`config-graft-while-running skip --pgrep`) and `systemctl` (`--systemctl`).
  - A macOS tool is reached by absolute path through an environment variable with a default, which is how a spec stubs it:
    - `CONFIG_GRAFT_DEFAULTS` (`/usr/bin/defaults`);
    - `CONFIG_GRAFT_OSASCRIPT`, `CONFIG_GRAFT_OPEN`, `CONFIG_GRAFT_LAUNCHCTL`, `CONFIG_GRAFT_SUDO` and `CONFIG_GRAFT_ID` (under `/usr/bin` and `/bin`);
    - `CONFIG_GRAFT_SLEEP` (`sleep` from `PATH`).

    The names are namespaced because home-manager's activation inherits the user's environment, where a `DEFAULTS` or `OPEN` of their own would replace the tool. docs/nix-modules.md tells users to leave them unset. Never point a test at the real tools.
- **Each suite runs in its package's own checkPhase, after shellcheck, but only here.**
  - A module builds its scripts with `runSpecs = false` (shellcheck still runs), since it uses the user's `pkgs`, so a switch never runs a suite.
  - `checks` builds each script with its suite (`checks.<system>.config-graft-while-running`, `.config-graft-activate-cfprefsd`, `.config-graft-activate-file`, `.config-graft-start-path`, `.config-graft-start-path-seed`, `.config-graft-base`).
  - On a Linux build the suite runs under kcov, held to the script's `coverageFloor`, which is 100 for all six. A floor is set from the script's first Linux run and raised as examples are added. Restructure a line kcov misattributes (a `while ... done < <(...)` loop reads its list with `mapfile` first). Lower a floor only when kcov's miscount of a multi-line string accounts for it, and say so in the commit.
  - Those builds are what exercise the builder. By the user's decision it has no self-test of its own, so two of its promises go unchecked: that a failing suite fails the build, and that `runSpecs = false` keeps the tools `postInstall` needs. Don't re-add a stand-in fixture.
- **`checks.<system>.shellspec-all` runs every spec in one shellspec process**, without kcov (`shellspec-all.nix`). A package's checkPhase runs its own spec alone, so a spec that leaves something behind for the next spec file passes there: a stub named after a real tool left in the stub directory every spec shares, say, which a later spec's `rm` would then run. The check runs the scripts `default.nix` builds, refuses one without `<name>/<name>_spec.sh`, points `<NAME>_SH` at `<name>.sh`, and gives the suite every tool any package's suite gets, so a new script needs no edit to it. It runs the specs in one order, so it catches a leak into a later spec file, not into an earlier one.
- **A spec drives the script file, not `$out/bin`** (the wrapper's `runtimeInputs` would shadow its stubs).
  - It stubs a tool with `spec_helper.sh`'s `stub_tool`, which logs every call to `$CALLS` and rebuilds `PATH` rather than prepending.
  - A `stub_tool` stub stays in that shared directory after its example, so its name is `stub-<tool>`, never a real tool's. A stub that must stand in for a tool other specs run for real (`rm`) is written to the example's own work directory and put on that example's `PATH` alone, as `config-graft-start-path-seed`'s `rm_fails_once` is.
  - A spec writes only under `$SHELLSPEC_TMPBASE`.
  - Each spec's header shows how to run it alone from the dev shell, with an absolute `d=$PWD/...`, since a spec's `setup` may `cd`.
- **Specs own decisions; Nix runs own wiring.**
  - Every branch of a script is its spec's.
  - A `*Run` in `modules/tests/` checks that the module hands the script the right arguments, in the right order, and reacts to its status, through the generated snippet and with the real binary where one grafts. Examples: `guardRun`, `seedRun`, `domainRuns`, `runningRuns`, `restartRuns`, and `unitRun`, which runs the drop-in's own `ExecStartPre=` lines.
  - The module snapshot owns the generated text. `nixos-unit` owns what only systemd shows.
  - Don't add a spec's case to a Nix run. Two runs still repeat `config-graft-activate-file`'s: `leftoverRun` (the leftover is BASE and is deleted after a merge, a failed merge keeps it, a symlinked `basePath` is not followed, an unused seed is BASE, the generation's BASE is used with no leftover) and `createRuns` (`--no-create` on a missing and an empty target). Trim each to its wiring when its cases next change.
- **Formatting:** a script is formatted as a bare `shfmt` leaves it, reading `.editorconfig`; `checks.<system>.shfmt` fails otherwise. The specs are hand-indented (`.editorconfig` has shfmt ignore them), since shfmt reads shellspec's DSL as plain commands.
