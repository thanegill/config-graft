Include reconciler/scripts/spec_helper.sh

Describe 'config-graft-start-path-seed'
  # From the dev shell, at the repository root:
  #   d=$PWD/reconciler/scripts/config-graft-start-path-seed
  #   CONFIG_GRAFT_START_PATH_SEED_SH=$d/config-graft-start-path-seed.sh \
  #     shellspec --shell bash "$d/config-graft-start-path-seed_spec.sh"
  sut="${CONFIG_GRAFT_START_PATH_SEED_SH:?set by the config-graft-start-path-seed checkPhase}"

  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work"
    cd "$work" || return
    root="$work/seeds"
    seed="$root/config-graft-json-app"
  }
  BeforeEach 'setup'

  # An `rm` whose first call fails, as one on a file it may not remove would, and
  # whose later calls are the real one's. Not a `stub_tool` stub: those stay in
  # the directory every spec file shares, where an `rm` would shadow the real one
  # for later specs. This one lives in $work, which the next example's setup
  # removes, and only this example's PATH names it.
  rm_fails_once() {
    mkdir -p "$work/bin"
    {
      printf '#!%s\n' "$(command -v bash)"
      printf 'real_rm=%q\n' "$(command -v rm)"
      cat <<'STUB'
if [ ! -e "${0%/*}/rm-failed" ]; then
  : >"${0%/*}/rm-failed"
  echo "rm: cannot remove '${*: -1}': Permission denied" >&2
  exit 1
fi
exec "$real_rm" "$@"
STUB
    } >"$work/bin/rm"
    chmod +x "$work/bin/rm"
    export PATH="$work/bin:$PATH"
  }

  Describe 'refresh'
    refresh() {
      run_script "$sut" refresh --seed "$seed" --base-path .app.json.config-graft-base \
        --target /srv/app.json "$@"
    }

    It 'copies the previous BASE root-only, 0400 in a 0700 directory'
      echo '{"theme": "light"}' >last-base.json
      When call refresh --base last-base.json
      The status should be success
      The contents of file "$seed" should equal '{"theme": "light"}'
      Assert test "$(stat -c %a "$seed")" = 400
      Assert test "$(stat -c %a "$root")" = 700
    End

    It 'makes an existing seed directory private'
      mkdir -m 0755 "$root"
      echo '{}' >last-base.json
      When call refresh --base last-base.json
      The status should be success
      Assert test "$(stat -c %a "$root")" = 700
    End

    It 'replaces a seed with the previous BASE'
      mkdir -m 0700 "$root"
      echo '{"theme": "old"}' >"$seed"
      chmod 0400 "$seed"
      echo '{"theme": "light"}' >last-base.json
      When call refresh --base last-base.json
      The status should be success
      The contents of file "$seed" should equal '{"theme": "light"}'
    End

    It 'keeps a seed already there when the previous BASE is empty'
      mkdir -m 0700 "$root"
      echo '{"theme": "light"}' >"$seed"
      When call refresh --base ''
      The status should be success
      The contents of file "$seed" should equal '{"theme": "light"}'
    End

    It 'keeps a seed already there with no --base'
      mkdir -m 0700 "$root"
      echo '{"theme": "light"}' >"$seed"
      When call refresh
      The status should be success
      The contents of file "$seed" should equal '{"theme": "light"}'
    End

    It 'makes no seed with no previous BASE'
      When call refresh --base ''
      The status should be success
      Assert test ! -e "$root"
    End

    It 'removes the seed once basePath exists, even with a previous BASE'
      mkdir -m 0700 "$root"
      echo '{"theme": "light"}' >"$seed"
      echo '{}' >.app.json.config-graft-base
      echo '{"theme": "new"}' >last-base.json
      When call refresh --base last-base.json
      The status should be success
      Assert test ! -e "$seed"
    End

    It 'warns and succeeds when the seed cannot be written'
      : >seeds
      echo '{}' >last-base.json
      When call refresh --base last-base.json
      The status should be success
      The stderr should include 'config-graft: warning: could not keep the BASE of /srv/app.json for its first start, which prunes nothing'
      Assert test -f seeds
    End

    It 'fails when a seed it must remove cannot be'
      mkdir -m 0700 "$root"
      echo '{}' >"$seed"
      echo '{}' >.app.json.config-graft-base
      rm_fails_once
      When call refresh
      The status should be failure
      The stderr should include 'config-graft-json-app'
      Assert test -e "$seed"
    End
  End

  Describe 'clean'
    clean() {
      run_script "$sut" clean --root "$root" "$@"
    }

    It 'removes every seed but the current ones, at any depth'
      mkdir -p "$root/nested"
      for name in config-graft-json-app config-graft-json-other config-graft-json-gone nested/stale; do
        echo '{}' >"$root/$name"
      done
      When call clean --keep "$seed" --keep "$root/config-graft-json-other"
      The status should be success
      Assert test -e "$seed"
      Assert test -e "$root/config-graft-json-other"
      Assert test ! -e "$root/config-graft-json-gone"
      Assert test ! -e "$root/nested/stale"
    End

    It 'removes the rest past a seed it cannot remove, then fails'
      mkdir -p "$root"
      for name in a b c; do
        echo '{}' >"$root/config-graft-json-$name"
      done
      rm_fails_once
      When call clean
      The status should be failure
      The stderr should include 'Permission denied'
      Assert test "$(find "$root" -type f | wc -l)" -eq 1
    End

    It 'removes every seed when no entry is in the start path'
      mkdir -p "$root"
      echo '{}' >"$seed"
      When call clean
      The status should be success
      Assert test ! -e "$seed"
    End

    It 'has nothing to clean without a seed directory'
      When call clean --keep "$seed"
      The status should be success
      Assert test ! -e "$root"
    End
  End

  Describe 'usage'
    Parameters
      'no subcommand'
      'an unknown subcommand' frobnicate
      'clean without a root' clean --keep /s
      'clean with an unknown option' clean --root /r --frobnicate y
      'clean with an option missing its value' clean --root
      'refresh without a seed' refresh --base-path b --target t
      'refresh without a basePath' refresh --seed /r/s --target t
      'refresh without a target' refresh --seed /r/s --base-path b
      'refresh with an unknown option' refresh --seed /r/s --base-path b --target t --frobnicate y
      'refresh with an option missing its value' refresh --seed /r/s --base-path b --target
      'refresh with a seed not in a directory' refresh --seed s --base-path b --target t
      'clean with a relative root' clean --root r
    End

    It "refuses $1"
      shift
      When call run_script "$sut" "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-start-path-seed'
    End
  End
End
