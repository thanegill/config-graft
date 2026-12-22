Include reconciler/scripts/spec_helper.sh

Describe 'config-graft-activate-cfprefsd'
  # From the dev shell, at the repository root:
  #   d=$PWD/reconciler/scripts/config-graft-activate-cfprefsd
  #   CONFIG_GRAFT_ACTIVATE_CFPREFSD_SH=$d/config-graft-activate-cfprefsd.sh \
  #     shellspec --shell bash "$d/config-graft-activate-cfprefsd_spec.sh"
  sut="${CONFIG_GRAFT_ACTIVATE_CFPREFSD_SH:?set by the config-graft-activate-cfprefsd checkPhase}"

  # A stub `defaults` (never the real one) answers per $STUB_EXPORT: an export
  # that fails (`fail`), writes nothing (`nothing`), or writes the domain
  # (`existing`, also `importfails`, whose import fails), and a `read` that finds
  # no domain (`missing`); an import copies the scratch file to `imported`. A stub
  # config-graft appends a marker to the file it grafts into, or fails with
  # $STUB_GRAFT_FAILS. Both log their argv to $CALLS.
  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work/tmp"
    export STUB_WORK=$work TMPDIR="$work/tmp" STUB_EXPORT=existing
    unset STUB_GRAFT_FAILS
    stub_tool stub-defaults <<'STUB'
case "$1:$STUB_EXPORT" in
  export:fail)
    echo "stub: export failed" >&2
    exit 1
    ;;
  export:nothing) ;;
  read:missing)
    echo "Domain com.example.app does not exist" >&2
    exit 1
    ;;
  read:*) echo "{ the domain }" ;;
  export:*) echo "the domain" > "$3" ;;
  import:importfails)
    echo "stub: import failed" >&2
    exit 1
    ;;
  import:*) cp "$3" "$STUB_WORK/imported" ;;
esac
STUB
    stub_tool stub-config-graft <<'STUB'
if [ -n "${STUB_GRAFT_FAILS:-}" ]; then exit 1; fi
echo "grafted" >> "$2"
STUB
    CONFIG_GRAFT_DEFAULTS=$(command -v stub-defaults)
    export CONFIG_GRAFT_DEFAULTS
  }
  BeforeEach 'setup'

  reconcile() {
    run_script "$sut" --domain com.example.app --desired /desired.plist \
      --config-graft "$(command -v stub-config-graft)" "$@"
  }

  It 'grafts into the export, with the previous BASE and the flags, and imports the result'
    When call reconcile --base /base.plist -- --merge-key=name
    The status should be success
    The output should equal 'config-graft: Reconciling managed plist domain com.example.app'
    Assert called "stub-config-graft plist $TMPDIR/"
    Assert called " /desired.plist /base.plist --plist-format binary --merge-key=name"
    The contents of file "$work/imported" should equal "$(printf 'the domain\ngrafted')"
    Assert test -z "$(ls -A "$TMPDIR")"
  End

  It 'grafts with no BASE when there is none'
    When call reconcile
    The status should be success
    The output should include 'Reconciling'
    Assert called " /desired.plist  --plist-format binary"
  End

  It 'leaves the domain alone when the export fails'
    export STUB_EXPORT=fail
    When call reconcile
    The status should be success
    The output should include 'Reconciling'
    The stderr should include 'config-graft: warning: Skipping plist domain com.example.app: defaults export failed, so it was left untouched'
    Assert not_called stub-config-graft
    Assert not_called 'stub-defaults import'
  End

  It 'leaves the domain alone when the export writes nothing'
    export STUB_EXPORT=nothing
    When call reconcile
    The status should be success
    The output should include 'Reconciling'
    The stderr should equal 'config-graft: warning: Skipping plist domain com.example.app: defaults export wrote nothing, so it was left untouched'
    Assert not_called stub-config-graft
    Assert not_called 'stub-defaults import'
  End

  It 'fails without importing when the graft fails'
    export STUB_GRAFT_FAILS=1
    When call reconcile
    The status should equal 1
    The output should include 'Reconciling'
    The stderr should equal 'config-graft: warning: Skipping plist domain com.example.app: config-graft failed, so it was left untouched'
    Assert not_called 'stub-defaults import'
    Assert test -z "$(ls -A "$TMPDIR")"
  End

  It 'fails when the import fails'
    export STUB_EXPORT=importfails
    When call reconcile
    The status should equal 1
    The output should include 'Reconciling'
    The stderr should equal 'stub: import failed'
  End

  It 'with --no-create, reconciles a domain that exists'
    When call reconcile --no-create
    The status should be success
    The output should equal 'config-graft: Reconciling managed plist domain com.example.app'
    Assert called 'stub-defaults read com.example.app'
    Assert test -e "$work/imported"
  End

  It 'with --no-create, never exports, nor creates, a domain that does not exist'
    export STUB_EXPORT=missing
    When call reconcile --no-create
    The status should be success
    The output should equal "$(printf '%s\n' \
      'config-graft: Reconciling managed plist domain com.example.app' \
      'config-graft: Leaving plist domain com.example.app alone: it does not exist')"
    The stderr should equal ''
    Assert not_called 'stub-defaults export'
    Assert not_called 'stub-defaults import'
  End

  It 'still exports on a dry run, and prints the graft and the import instead'
    When call reconcile --base /base.plist --dry-run -- --merge-key=name
    The status should be success
    The line 2 of output should start with "$(command -v stub-config-graft) plist $TMPDIR/"
    The line 2 of output should end with ' /desired.plist /base.plist --plist-format binary --merge-key=name'
    The line 3 of output should start with "$CONFIG_GRAFT_DEFAULTS import com.example.app $TMPDIR/"
    Assert called 'stub-defaults export com.example.app'
    Assert not_called stub-config-graft
    Assert not_called 'stub-defaults import'
  End

  Describe 'usage'
    Parameters
      'no domain' --desired /d --config-graft /c
      'no desired' --domain x --config-graft /c
      'no config-graft' --domain x --desired /d
      'an unknown option' --domain x --desired /d --config-graft /c --frobnicate y
      'an option missing its value' --domain x --desired /d --config-graft
    End

    It "refuses $1"
      shift
      When call run_script "$sut" "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-activate-cfprefsd'
    End
  End
End
