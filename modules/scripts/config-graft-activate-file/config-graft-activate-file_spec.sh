Include modules/scripts/spec_helper.sh

Describe 'config-graft-activate-file'
  # From the dev shell, at the repository root:
  #   d=$PWD/modules/scripts/config-graft-activate-file
  #   CONFIG_GRAFT_ACTIVATE_FILE_SH=$d/config-graft-activate-file.sh \
  #     shellspec --shell bash "$d/config-graft-activate-file_spec.sh"
  sut="${CONFIG_GRAFT_ACTIVATE_FILE_SH:?set by the config-graft-activate-file checkPhase}"

  # A stub config-graft logs its argv and appends the DESIRED it was given to the
  # target, or fails for the DESIRED named by $STUB_FAILS; a stub systemctl prints
  # $STUB_STATE (if any) and exits $STUB_STATUS.
  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work"
    cd "$work" || return
    export STUB_STATUS=0
    unset STUB_FAILS STUB_STATE
    stub_tool stub-config-graft <<'STUB'
if [ "$3" = "${STUB_FAILS:-}" ]; then
  echo "stub: refused $2" >&2
  exit 3
fi
echo "$3" >> "$2"
STUB
    stub_tool stub-systemctl <<'STUB'
echo "Running in chroot, ignoring command 'is-active'" >&2
[ -z "${STUB_STATE:-}" ] || echo "$STUB_STATE"
exit "$STUB_STATUS"
STUB
  }
  BeforeEach 'setup'

  reconcile() {
    run_script "$sut" --format json --target app.json --desired /desired.json \
      --config-graft "$(command -v stub-config-graft)" "$@"
  }

  Describe 'grafting'
    It 'writes a missing target as a first apply, with no BASE and the flags'
      When call reconcile -- --follow-symlinks --merge-key=name
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called 'stub-config-graft json app.json /desired.json  --follow-symlinks --merge-key=name'
      The contents of file app.json should equal /desired.json
    End

    It 'grafts against the previous BASE'
      echo app > app.json
      When call reconcile --base /base.json
      The status should be success
      The output should include 'Reconciling'
      Assert called 'stub-config-graft json app.json /desired.json /base.json'
    End

    It 'grafts the unpruned keys second, with no BASE'
      When call reconcile --unpruned-settings /unpruned.json -- --merge-key=name
      The status should be success
      The output should include 'Reconciling'
      Assert called 'stub-config-graft json app.json /unpruned.json --no-prune --merge-key=name'
      The contents of file app.json should equal "$(printf '/desired.json\n/unpruned.json')"
    End

    It 'fails with config-graft, and never grafts the unpruned keys after a failed main graft'
      export STUB_FAILS=/desired.json
      When call reconcile --unpruned-settings /unpruned.json
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert not_called '/unpruned.json'
    End

    It 'fails when the unpruned graft fails'
      export STUB_FAILS=/unpruned.json
      When call reconcile --unpruned-settings /unpruned.json
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
    End

    It 'grafts in the format it is given'
      When call run_script "$sut" --format yaml --target app.yaml --desired /desired.yaml \
        --config-graft "$(command -v stub-config-graft)"
      The status should be success
      The output should equal 'config-graft: Reconciling managed yaml file app.yaml'
      Assert called 'stub-config-graft yaml app.yaml /desired.yaml'
    End

    It 'runs both grafts through the phases runner, with both hooks'
      stub_tool stub-phases <<'STUB'
:
STUB
      cg=$(command -v stub-config-graft)
      When call reconcile --unpruned-settings /unpruned.json --pre-graft /pre --post-graft /post \
        --phases "$(command -v stub-phases)" -- --merge-key=name
      The status should be success
      The output should include 'Reconciling'
      Assert called "stub-phases --pre-graft /pre --post-graft /post --config-graft $cg -- json app.json /desired.json  --merge-key=name"
      Assert called "stub-phases --pre-graft /pre --post-graft /post --config-graft $cg -- json app.json /unpruned.json --no-prune --merge-key=name"
      Assert not_called 'stub-config-graft json'
    End

    It 'passes only the hook an entry has'
      stub_tool stub-phases <<'STUB'
:
STUB
      cg=$(command -v stub-config-graft)
      When call reconcile --post-graft /post --phases "$(command -v stub-phases)"
      The status should be success
      The output should include 'Reconciling'
      Assert called "stub-phases --post-graft /post --config-graft $cg -- json app.json /desired.json"
      Assert not_called '--pre-graft'
    End

    It 'prints each command on a dry run instead of running it'
      echo app > .base
      When call reconcile --dry-run --unpruned-settings /unpruned.json --base-path .base --seed /seed -- --merge-key=name
      The status should be success
      The line 2 of output should equal "$(command -v stub-config-graft) json app.json /desired.json .base --merge-key=name"
      The line 3 of output should equal "$(command -v stub-config-graft) json app.json /unpruned.json --no-prune --merge-key=name"
      The line 4 of output should equal 'rm -f -- .base'
      The lines of output should equal 4
      Assert not_called stub-config-graft
      Assert test -e .base
    End
  End

  Describe 'a missing or empty target, with --no-create'
    Parameters
      'missing' ''
      'empty' empty
    End

    It "is left alone when $1"
      [ "$2" = empty ] && : > app.json
      When call reconcile --no-create
      The status should be success
      The output should equal "$(printf '%s\n' \
        'config-graft: Reconciling managed json file app.json' \
        'config-graft: Leaving app.json alone: it does not exist yet or is empty')"
      Assert not_called stub-config-graft
    End
  End

  It 'with --no-create, merges a target that has content'
    echo app > app.json
    When call reconcile --no-create --base /base.json
    The status should be success
    The output should equal 'config-graft: Reconciling managed json file app.json'
    Assert called 'stub-config-graft json app.json /desired.json /base.json'
  End

  Describe 'a leftover basePath'
    It 'is BASE over the generation, and deleted once both grafts succeed'
      echo last > .base
      When call reconcile --base /generation.json --base-path .base --seed /seed --unpruned-settings /unpruned.json
      The status should be success
      The line 2 of output should equal 'config-graft: Removed .base, the BASE left from its start path'
      Assert called 'stub-config-graft json app.json /desired.json .base'
      Assert test ! -e .base
    End

    It 'is kept for the retry when a graft fails'
      echo last > .base
      export STUB_FAILS=/unpruned.json
      When call reconcile --base-path .base --seed /seed --unpruned-settings /unpruned.json
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert test -e .base
    End

    It 'is never followed through a symlink, nor deleted'
      echo elsewhere > elsewhere.json
      ln -s elsewhere.json .base
      When call reconcile --base /generation.json --base-path .base --seed /seed
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called 'stub-config-graft json app.json /desired.json /generation.json'
      Assert test -L .base
    End

    It 'gives way to an unused seed when neither it nor the generation has a BASE'
      echo seeded > seed
      When call reconcile --base-path .base --seed seed
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called 'stub-config-graft json app.json /desired.json seed'
      Assert test -e seed
    End

    It 'is never a directory'
      mkdir .base
      When call reconcile --base /generation.json --base-path .base --seed /seed
      The status should be success
      The output should include 'Reconciling'
      Assert called 'stub-config-graft json app.json /desired.json /generation.json'
      Assert test -d .base
    End

    It 'takes no BASE when the seed is missing too'
      When call reconcile --base-path .base --seed /missing-seed
      The status should be success
      The output should include 'Reconciling'
      Assert not_called '/missing-seed'
    End

    It "leaves the seed alone while the generation has a BASE"
      echo seeded > seed
      When call reconcile --base /generation.json --base-path .base --seed seed
      The status should be success
      The output should include 'Reconciling'
      Assert called 'stub-config-graft json app.json /desired.json /generation.json'
    End
  End

  Describe 'a systemd unit'
    Parameters
      active 0 'left alone'
      activating 3 'left alone'
      deactivating 3 'left alone'
      reloading 0 'left alone'
      refreshing 0 'left alone'
      inactive 3 merged
      failed 3 merged
      '' 0 merged
      '' 1 merged
    End

    It "the target is $3 while the unit is '$1' (exit $2)"
      export STUB_STATE=$1 STUB_STATUS=$2
      When call reconcile --skip-while-active app --systemctl "$(command -v stub-systemctl)"
      The status should be success
      Assert called 'stub-systemctl is-active app.service'
      if [ "$3" = 'left alone' ]; then
        The output should equal 'config-graft: Leaving app.json alone: app is running and its settings did not change'
        Assert not_called stub-config-graft
      else
        The output should equal 'config-graft: Reconciling managed json file app.json'
        Assert called 'stub-config-graft json app.json'
      fi
    End
  End

  Describe 'usage'
    Parameters
      'no format' --target t --desired d --config-graft c
      'no target' --format json --desired d --config-graft c
      'no desired' --format json --target t --config-graft c
      'no config-graft' --format json --target t --desired d
      'a leftover basePath without a seed' --format json --target t --desired d --config-graft c --base-path b
      'a unit without systemctl' --format json --target t --desired d --config-graft c --skip-while-active app
      'an unknown option' --format json --target t --desired d --config-graft c --frobnicate y
      'an option missing its value' --format json --target t --desired d --config-graft
      'a hook without the runner' --format json --target t --desired d --config-graft c --pre-graft x
      'the runner without a hook' --format json --target t --desired d --config-graft c --phases p
    End

    It "refuses $1"
      shift
      When call run_script "$sut" "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-activate-file'
    End
  End
End
