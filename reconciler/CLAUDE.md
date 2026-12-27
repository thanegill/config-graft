# The reconciler (`reconciler/`)

A program that reconciles one target at run time: a derivation of shell phases whose `bin/reconcile` runs the binary. The root CLAUDE.md has the three parts and their boundary. How a reconciler works is in docs/reconciler.md and in the comments at the code; this file holds the rules, and the reasons the code doesn't show. Those marked (user) are the user's decisions.

## Layout

- `default.nix`: the base builder, the phase list, the driver and the functions every entry has.
- `lib.nix`: the builders put together, for the modules and this flake's checks. The flake exports none of it.
- `formats.nix`: a builder per kind of target. `platforms/`: a builder per platform over a format's.
- `scripts/`: the packaged script `config-graft-base` and its shellspec build support.
- `tests/`: the reconciler's own checks.

## Builders

- Each level is a builder made with `lib.extendMkDerivation` over the one below, as nixpkgs' Python builders are (user). No `composeManyExtensions`.
- **An attribute, phase or tool lives in the builder that needs it, never behind a case on kind or platform** (user). The base holds only what every entry has.
- A builder gives its defaults, then `args`, then the lists and sets it adds to, its own entries first. It sees the arguments from above, never the attributes from below, so this order alone gives the result a stack of `overrideAttrs` would.
- A level's parameters stay attributes, read through `finalAttrs`, so an `overrideAttrs` keeps the drop-in, the programs and the phases in step. Only an argument no phase reads goes in `excludeDrvArgNames` (user).
- A builder fills in a phase of its own rather than rewrite the one below's to add a check (user).
- This flake's packages are callPackage inputs. A platform's tools go on `runtimeInputs`, where an override can change them (user).
- `lib.nix` hands config-graft on by name, or an overlay's `config-graft` would be picked up instead.
- `args` is called `configGraftArgs`, since `mkDerivation` passes `args` to its builder.

## Phases

- **An entry's shell lives in its reconciler's phases, tested by the phases' spec** (user). `config-graft-base`, which activation also runs, is the only script outside them; a new one needs the user's OK.
- **No Nix interpolation in a phase.** It reads values from attributes and calls tools by name from PATH, so an override reaches both and the spec can stub every tool.
- Shell that phases share is a function its builder defines (passthru `functions`), never a string spliced into them (user).
- A variable of ours has a name nobody would pick (`configGraftApp`), or is in docs/reconciler.md's table. `local` isn't enough: `exit` or a signal inside a function runs the EXIT trap with its locals in scope, so they hide the user's attributes from `releasePhase`, and one still unset stops the trap. A read-only attribute of the name fails the `local` itself.
- The order is one list in the base (user). A phase that is empty doesn't run, nor do its hooks. So a phase only some entries have is in the list, and its builder fills it in.
- The driver runs a phase's hooks; a phase never calls `runHook` (user).
- What fails a phase is what errexit stops at, never the status of its last command.
- `releasePhase` is what the EXIT trap runs, however the run ended (user, over stdenv's `exitHooks` and `failureHooks`).
- **The dry run belongs to the driver, before any phase** (user). In a phase, an override that drops the phase would write for real. Every effect goes through `run`.
- `prologue` holds what no override may drop, such as a unit entry's mount check.
- `reloadPhase` is the user's to fill in, never an option (user). It goes by `config-graft --check` before the graft, not by comparing the target before and after, which would count an app's own save.
- `reloadPhase` is owed once the target has changed, so it runs however the run then ends, but never after a failed graft or import, twice, or on a dry run (user).
- A merge that can't succeed quits no app (user).
- An override that drops a safety step gets no warning, nor does a hook on a phase the entry never runs (user); docs/reconciler.md says what each protects. Only moving the entry and assigning a read-only attribute are refused.
- A new exported variable needs a line in docs/reconciler.md's table, and a new function meant for hooks one in its list. A module test holds the table to every exported attribute.
- `CONFIG_GRAFT_DEBUG` never prints from `bin/decode` or `bin/encode`, whose stdout is data. It isn't home-manager's `VERBOSE`, which neither the system activation nor a unit's start sees (user).
- `decodePhase` without `encodePhase` fails the build, as in config-graft itself (user).

## BASE

- `recordPhase` runs once the merge, and a domain's import, has succeeded, with only `reload` after it, so a run that skips, fails there or is dry records nothing. Nothing else may write an entry's link.
- **BASE belongs to a target** (user): a link that names another target, or none, is no BASE. Don't add a fallback.
- `baseRecord` is a store directory of its own. A program naming the reconciler that holds it would be a cycle.

## Unit entries (`platforms/systemd.nix`)

- **Root runs the step, the service's user the merge** (user). Every phase's and hook's `config-graft` goes through `asServiceUser`; anything else that touches the app's files must too.
- `entryHash` counts what the entry says: a change to it restarts the service, an update of config-graft or its tools doesn't (user). Never put a store path of ours in it, or in the drop-in.
- The merge reads private copies of DESIRED and BASE, for a root service too, so that what is recorded is what was merged.

## `config-graft-base`

- It is a `writeShellspecApplication` in its own directory, reached by path through `scripts/default.nix`: no overlay, and no attribute a consumer's nixpkgs lacks.
- No Nix interpolation in the `.sh`: values are arguments, tools come from `runtimeInputs`, and one only the suite needs from `nativeCheckInputs`.
- A module builds it with `runSpecs = false`, so a switch never runs a suite.
- `record` replaces a link by a rename. Neither command removes a directory, which another entry's record may be about to use.
- It is formatted as a bare `shfmt` leaves it (`checks.<system>.shfmt`). The specs are indented by hand, since `shfmt` reads shellspec's DSL as commands.
- The script builder has no self-test (user). Don't add a stand-in fixture.

## Tests

- Every branch of a phase is the phases' spec's (`tests/phases/`), of the script its own spec's. A `*Run` in `modules/tests/` checks only the wiring: that a module hands over the right attributes and reacts to the status. The module snapshot owns the generated text, and `nixos-unit` what only systemd shows.
- **Never run a real app, `defaults`, `osascript`, `open` or `killall`, or read the machine's `/proc`**: stubs, on files the build makes. The VM test's `/proc` is its own.
- A probe is what `lib.nix`'s builders make, with no tools of its own, so that the stubs on the spec's PATH answer every call.
- On Linux the suites run under kcov, held to a floor of 100. kcov counts each probe's own copy of a phase, so a branch needs an example on every probe that has it.
- Restructure a line kcov misattributes (read a loop's list with `mapfile` first; an empty `case` arm is never traced). Lower a floor only for a miscounted multi-line string, and say so in the commit.
- In the script's spec a `stub_tool` stub stays in a directory every spec shares, so it is named `stub-<tool>`; `checks.<system>.shellspec-all` runs the specs in one process to catch a leak. A stub named after a real tool goes in the example's own directory.
- A spec writes only under `$SHELLSPEC_TMPBASE`, and its header shows how to run it alone.
- docs/reconciler.md's examples are run by `tests/examples.nix`, which also holds the page to them. An example fills in the hooks a reconciler already has and adds no phase (user), and its run must fail with the hook taken out.
