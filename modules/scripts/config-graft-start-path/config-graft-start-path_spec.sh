Include modules/scripts/spec_helper.sh

Describe 'config-graft-start-path'
  # From the dev shell, at the repository root:
  #   d=$PWD/modules/scripts/config-graft-start-path
  #   CONFIG_GRAFT_START_PATH_SH=$d/config-graft-start-path.sh \
  #     shellspec --shell bash "$d/config-graft-start-path_spec.sh"
  sut="${CONFIG_GRAFT_START_PATH_SH:?set by the config-graft-start-path checkPhase}"

  # A stub config-graft logs its argv and appends the DESIRED it was given to the
  # target, or fails for the DESIRED named by $STUB_FAILS. The unit's credentials
  # directory holds DESIRED as `desired`.
  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work/creds"
    cd "$work" || return
    export CREDENTIALS_DIRECTORY="$work/creds"
    desired="$CREDENTIALS_DIRECTORY/desired"
    echo '{"theme": "dark"}' >"$desired"
    unset STUB_FAILS
    stub_tool stub-config-graft <<'STUB'
if [ "$3" = "${STUB_FAILS:-}" ]; then
  echo "stub: refused $2" >&2
  exit 3
fi
echo "$3" >> "$2"
STUB
  }
  BeforeEach 'setup'

  merge() {
    run_script "$sut" --format json --target app.json --base-path .base --credential desired \
      --config-graft "$(command -v stub-config-graft)" "$@"
  }

  Describe 'merging'
    It 'grafts against basePath, then replaces it with DESIRED, private'
      echo app >app.json
      echo old >.base
      When call merge -- --follow-symlinks --merge-key=name
      The status should be success
      The output should equal 'config-graft: Reconciling app.json'
      Assert called "stub-config-graft json app.json $desired .base --follow-symlinks --merge-key=name"
      The contents of file .base should equal '{"theme": "dark"}'
      Assert test "$(stat -c %a .base)" = 600
    End

    It 'takes no BASE while basePath and the seed are both missing'
      echo app >app.json
      When call merge
      The status should be success
      The output should equal 'config-graft: Reconciling app.json'
      Assert called "stub-config-graft json app.json $desired "
      Assert not_called "$desired .base"
      The contents of file .base should equal '{"theme": "dark"}'
    End

    It 'grafts the unpruned keys second, with no BASE and the same flags, and keeps them out of BASE'
      echo app >app.json
      When call merge --unpruned-settings /unpruned.json -- --merge-key=name
      The status should be success
      The output should include 'Reconciling'
      Assert called "stub-config-graft json app.json /unpruned.json --no-prune --merge-key=name"
      The contents of file app.json should equal "$(printf 'app\n%s\n/unpruned.json' "$desired")"
      The contents of file .base should equal '{"theme": "dark"}'
    End

    It 'runs both grafts through the phases runner, with the hooks it has'
      stub_tool stub-phases <<'STUB'
:
STUB
      echo app >app.json
      cg=$(command -v stub-config-graft)
      When call merge --unpruned-settings /unpruned.json --pre-graft /pre \
        --phases "$(command -v stub-phases)" -- --merge-key=name
      The status should be success
      The output should include 'Reconciling'
      Assert called "stub-phases --pre-graft /pre --config-graft $cg -- json app.json $desired  --merge-key=name"
      Assert called "stub-phases --pre-graft /pre --config-graft $cg -- json app.json /unpruned.json --no-prune --merge-key=name"
      Assert not_called 'stub-config-graft json'
      The contents of file .base should equal '{"theme": "dark"}'
    End

    It 'passes only the hook an entry has'
      stub_tool stub-phases <<'STUB'
:
STUB
      echo app >app.json
      cg=$(command -v stub-config-graft)
      When call merge --post-graft /post --phases "$(command -v stub-phases)"
      The status should be success
      The output should include 'Reconciling'
      Assert called "stub-phases --post-graft /post --config-graft $cg -- json app.json $desired "
    End

    It 'creates a missing target as a first apply, private'
      When call merge
      The status should be success
      The output should include 'Reconciling'
      The contents of file app.json should equal "$desired"
      Assert test "$(stat -c %a app.json)" = 600
      Assert test -e .base
    End

    It 'merges an empty target as a first apply'
      : >app.json
      When call merge
      The status should be success
      The output should include 'Reconciling'
      The contents of file app.json should equal "$desired"
    End
  End

  Describe 'a failure'
    It 'fails the start with config-graft, and leaves BASE and the unpruned keys alone'
      echo app >app.json
      echo old >.base
      export STUB_FAILS="$desired"
      When call merge --unpruned-settings /unpruned.json
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert not_called /unpruned.json
      The contents of file .base should equal old
    End

    It 'leaves BASE alone when the unpruned graft fails'
      echo app >app.json
      echo old >.base
      export STUB_FAILS=/unpruned.json
      When call merge --unpruned-settings /unpruned.json
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      The contents of file .base should equal old
    End

    It 'fails when basePath cannot be replaced, and leaves no temporary copy behind'
      echo app >app.json
      mkdir .base
      When call merge
      The status should be failure
      The output should include 'Reconciling'
      The stderr should include '.base'
      Assert called "stub-config-graft json app.json $desired .base"
      Assert test -d .base
      Assert test -z "$(find . -maxdepth 1 -name '.base.*')"
    End
  End

  Describe 'a missing or empty target, with --no-create'
    Parameters
      'missing' ''
      'empty' empty
    End

    It "is left alone, with BASE unwritten, when $1"
      [ "$2" = empty ] && : >app.json
      When call merge --no-create
      The status should be success
      The output should equal "$(printf '%s\n' \
        'config-graft: Reconciling app.json' \
        'config-graft: Leaving app.json alone: it does not exist yet or is empty')"
      Assert not_called stub-config-graft
      Assert test ! -e .base
    End
  End

  It 'with --no-create, merges a target that has content'
    echo app >app.json
    echo old >.base
    echo '{}' >"$desired"
    When call merge --no-create
    The status should be success
    The output should equal 'config-graft: Reconciling app.json'
    Assert called "stub-config-graft json app.json $desired .base"
    The contents of file .base should equal '{}'
  End

  Describe 'the seed'
    It 'is BASE while basePath is missing, and says so'
      echo app >app.json
      echo '{"gone": 1}' >"$CREDENTIALS_DIRECTORY/desired-seed"
      When call merge
      The status should be success
      The line 1 of output should equal 'config-graft: Reconciling app.json'
      The line 2 of output should equal 'config-graft: app.json has no BASE yet; using what activation applied last'
      Assert called "stub-config-graft json app.json $desired $CREDENTIALS_DIRECTORY/desired-seed"
      The contents of file .base should equal '{"theme": "dark"}'
    End

    It 'gives way to basePath'
      echo app >app.json
      echo old >.base
      echo '{"gone": 1}' >"$CREDENTIALS_DIRECTORY/desired-seed"
      When call merge
      The status should be success
      The output should equal 'config-graft: Reconciling app.json'
      Assert called "stub-config-graft json app.json $desired .base"
    End

    Parameters
      'none, its fallback' none
      'empty' ''
    End

    It "is never BASE when it is $1"
      echo app >app.json
      printf '%s' "$2" >"$CREDENTIALS_DIRECTORY/desired-seed"
      When call merge
      The status should be success
      The output should equal 'config-graft: Reconciling app.json'
      Assert not_called desired-seed
    End
  End

  It 'refuses to run outside a unit, with no credentials directory'
    unset CREDENTIALS_DIRECTORY
    When call merge
    The status should equal 2
    The stderr should include 'CREDENTIALS_DIRECTORY is not set'
    Assert not_called stub-config-graft
  End

  Describe 'usage'
    Parameters
      'no format' --target t --base-path b --credential c --config-graft g
      'no target' --format json --base-path b --credential c --config-graft g
      'no basePath' --format json --target t --credential c --config-graft g
      'no credential' --format json --target t --base-path b --config-graft g
      'no config-graft' --format json --target t --base-path b --credential c
      'an unknown option' --format json --target t --base-path b --credential c --config-graft g --frobnicate y
      'an option missing its value' --format json --target t --base-path b --credential c --config-graft
      'a hook without the runner' --format json --target t --base-path b --credential c --config-graft g --post-graft x
      'the runner without a hook' --format json --target t --base-path b --credential c --config-graft g --phases p
    End

    It "refuses $1"
      shift
      When call run_script "$sut" "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-start-path'
    End
  End
End
