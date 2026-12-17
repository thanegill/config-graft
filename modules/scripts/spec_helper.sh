# Shared helpers for the shell-script specs. Sourced by each spec file.
#
# Adapted from thanegill/nixos-config's pkgs/ci/spec_helper.sh at ef6ebaf9,
# without its git stub and remote-tag helpers, which no script here needs.

# The PATH before any stub was installed, captured once per run. Each stub rebuilds
# PATH from this rather than prepending to the current one: the spec files share a
# process, so prepending would let one spec's stubs leak into the next -- and since
# each package's checkPhase runs only its own spec file, that leak is invisible
# there and only shows up in a full local run.
: "${SPEC_BASE_PATH:=$PATH}"
export SPEC_BASE_PATH

# Run a script file under the same shell options its writeShellApplication wrapper
# sets, so an unset variable or a failing pipe fails the example too.
run_script() {
  bash -o errexit -o nounset -o pipefail "$@"
}

# Did the script invoke this command? $1 is matched as a substring of a logged line.
called() { grep -qF -- "$1" "$CALLS"; }

# Negated form: shellspec's `Assert` runs its argument as a command, so `!` cannot
# be used inline. Only grep's "no match" status counts: a missing or unreadable
# $CALLS must fail the assertion, not read as "not called".
not_called() {
  local grep_status=0
  grep -qF -- "$1" "$CALLS" || grep_status=$?
  [ "$grep_status" -eq 1 ]
}

# Install a stub for an arbitrary command, for a script that shells out to a tool
# that must not run for real (defaults, pgrep, osascript, open, ...). $1 is the
# command name; its body is read from stdin as bash, with the shebang supplied.
# Every stub logs "<name> <argv>" to $CALLS, so `called`/`not_called` work against
# any of them. A script reaching the tool through an environment variable
# (`CONFIG_GRAFT_DEFAULTS=${CONFIG_GRAFT_DEFAULTS:-/usr/bin/defaults}`) is pointed
# at the stub with `command -v <name>`.
#
# Resets PATH from $SPEC_BASE_PATH rather than prepending, so stubs cannot leak
# between spec files -- they share a process, and each package's checkPhase runs
# only its own spec file, so a leak would be invisible there. All stubs share one
# directory, so several calls compose.
stub_tool() {
  stub_dir="$SHELLSPEC_TMPBASE/bin-tool"
  mkdir -p "$stub_dir"
  : "${CALLS:=$SHELLSPEC_TMPBASE/calls.log}"
  export CALLS
  # Truncate, not create-if-missing: SHELLSPEC_TMPBASE is per-run, not per-example, so
  # a log that carried over would let `called` pass on a call an EARLIER example made.
  : >"$CALLS"
  {
    # Resolve the interpreter rather than writing `#!/usr/bin/env bash`: the nix
    # sandbox has no /usr/bin/env.
    printf '#!%s\n' "$(command -v bash)"
    printf 'printf "%%s %%s\\n" %s "$*" >> "$CALLS"\n' "$1"
    cat
  } >"$stub_dir/$1"
  chmod +x "$stub_dir/$1"
  PATH="$stub_dir:$SPEC_BASE_PATH"
  export PATH
}
