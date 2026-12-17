Include modules/scripts/spec_helper.sh

Describe 'config-graft-phases'
  # From the dev shell, at the repository root:
  #   d=$PWD/modules/scripts/config-graft-phases
  #   CONFIG_GRAFT_PHASES_SH=$d/config-graft-phases.sh \
  #     shellspec --shell bash "$d/config-graft-phases_spec.sh"
  sut="${CONFIG_GRAFT_PHASES_SH:?set by the config-graft-phases checkPhase}"

  # The wrapped format is a header line, then the document. The stub preGraft
  # writes $decoded as $original without its first line, and records $target; the
  # stub postGraft writes $out as $original's first line (none for an empty one)
  # ahead of $decoded, and keeps a copy of $original. The stub config-graft
  # appends DESIRED's contents to the document, so an empty DESIRED changes
  # nothing. $STUB_PRE_STATUS and $STUB_POST_STATUS make a hook fail,
  # $STUB_POST_EMPTY has postGraft write nothing, $STUB_SAVE has postGraft write
  # it to the target, as an app saving in the window would, and
  # $STUB_EMPTY_DOCUMENT has config-graft empty the document, as a TOML merge that
  # prunes every key does. Every example runs as user id 1000 unless it says
  # otherwise.

  # Runs the example as user id $1: `id -u` answers it, and `chown` is logged to
  # $CALLS and fails with $STUB_CHOWN_STATUS. Both stand in for real tools, so
  # they go in the example's own directory, on its PATH alone, and exec the real
  # tools by path, since a second call finds its own stubs first on PATH.
  as_user() {
    mkdir -p "$work/bin"
    {
      printf '#!%s\n' "$(command -v bash)"
      printf 'real_id=%q uid=%q\n' "$(PATH=$SPEC_BASE_PATH command -v id)" "$1"
      cat <<'STUB'
if [ "$*" = -u ]; then echo "$uid"; exit; fi
exec "$real_id" "$@"
STUB
    } >"$work/bin/id"
    {
      printf '#!%s\n' "$(command -v bash)"
      printf 'real_chown=%q\n' "$(PATH=$SPEC_BASE_PATH command -v chown)"
      cat <<'STUB'
printf 'chown %s\n' "$*" >> "$CALLS"
[ -z "${STUB_CHOWN_STATUS:-}" ] || exit "$STUB_CHOWN_STATUS"
exec "$real_chown" "$@"
STUB
    } >"$work/bin/chown"
    chmod +x "$work/bin/id" "$work/bin/chown"
    export PATH="$work/bin:$PATH"
  }

  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work"
    cd "$work" || return
    unset STUB_PRE_STATUS STUB_POST_STATUS STUB_POST_EMPTY STUB_SAVE \
      STUB_EMPTY_DOCUMENT STUB_CHOWN_STATUS
    stub_tool stub-pre <<'STUB'
printf '%s' "$target" > seen-target
[ -z "${STUB_PRE_STATUS:-}" ] || exit "$STUB_PRE_STATUS"
tail -n +2 -- "$original" > "$decoded"
STUB
    stub_tool stub-post <<'STUB'
cp -- "$original" seen-original
[ -z "${STUB_POST_STATUS:-}" ] || exit "$STUB_POST_STATUS"
[ -z "${STUB_POST_EMPTY:-}" ] || exit 0
[ -z "${STUB_SAVE:-}" ] || printf '%s' "$STUB_SAVE" > app.conf
{ head -n 1 -- "$original"; cat -- "$decoded"; } > "$out"
STUB
    stub_tool stub-config-graft <<'STUB'
if [ -n "${STUB_EMPTY_DOCUMENT:-}" ]; then : > "$2"; else cat -- "$3" >> "$2"; fi
STUB
    printf 'b: 2\n' > desired
    : > nothing
    as_user 1000
  }
  BeforeEach 'setup'

  # Whether this sandbox refuses a file setuid and setgid, as the nix build
  # sandbox on Linux does.
  special_bits_refused() {
    : > "$SHELLSPEC_TMPBASE/probe"
    ! chmod 6755 "$SHELLSPEC_TMPBASE/probe" 2>/dev/null
  }

  graft() {
    run_script "$sut" --pre-graft "$(command -v stub-pre)" --post-graft "$(command -v stub-post)" \
      --config-graft "$(command -v stub-config-graft)" -- yaml "$@"
  }

  # Only the hook named by $1, or none.
  graft_with() {
    local hook=()
    case $1 in
      pre) hook=(--pre-graft "$(command -v stub-pre)") ;;
      post) hook=(--post-graft "$(command -v stub-post)") ;;
    esac
    shift
    run_script "$sut" "${hook[@]}" --config-graft "$(command -v stub-config-graft)" -- yaml "$@"
  }

  # No work directory is left beside the target.
  clean() { [ -z "$(find . -name '.*.config-graft.*')" ]; }

  Describe 'a target that holds something'
    It 'grafts $decoded and writes $out, keeping the mode'
      printf 'header v3\na: 1\n' > app.conf
      chmod 640 app.conf
      When call graft app.conf desired /base --merge-key=name
      The status should be success
      Assert called 'stub-config-graft yaml ./.app.conf.config-graft.'
      Assert called '/document/app.conf desired /base --merge-key=name'
      The contents of file app.conf should equal "$(printf 'header v3\na: 1\nb: 2')"
      The contents of file seen-original should equal 'header v3
a: 1'
      Assert test "$(stat -c %a app.conf)" = 640
      Assert not_called 'chown --reference'
      Assert clean
    End

    # A skip inside an example still runs its body, so the guard sits on the
    # group: the setup's chmod fails where the sandbox refuses these bits.
    Describe 'with setuid and setgid'
      Skip if 'the sandbox refuses setuid and setgid' special_bits_refused

      It 'drops them, as root too, keeping the rest of the mode'
        printf 'header\na: 1\n' > app.conf
        chmod 6750 app.conf
        as_user 0
        When call graft app.conf desired
        The status should be success
        Assert test "$(stat -c %a app.conf)" = 750
      End
    End

    It 'keeps the owner as root'
      printf 'header\na: 1\n' > app.conf
      as_user 0
      When call graft app.conf desired
      The status should be success
      Assert grep -q '^chown --reference=app\.conf -- .*/out$' "$CALLS"
      The contents of file app.conf should equal "$(printf 'header\na: 1\nb: 2')"
      Assert clean
    End

    It 'refuses, as root, when the owner cannot be kept'
      printf 'header\na: 1\n' > app.conf
      as_user 0
      export STUB_CHOWN_STATUS=1
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: its owner could not be kept; leaving it untouched'
      The contents of file app.conf should equal "$(printf 'header\na: 1')"
      Assert clean
    End

    It 'leaves the file alone, without postGraft, when the graft changes nothing'
      printf 'header v3\na: 1\n' > app.conf
      inode=$(stat -c %i app.conf)
      When call graft app.conf nothing
      The status should be success
      Assert not_called 'stub-post'
      Assert test "$(stat -c %i app.conf)" = "$inode"
      Assert clean
    End

    It 'refuses a failed preGraft'
      printf 'header\na: 1\n' > app.conf
      export STUB_PRE_STATUS=4
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: preGraft failed (exit 4); leaving it untouched'
      Assert not_called 'stub-config-graft'
      Assert clean
    End

    It 'refuses a preGraft that leaves $decoded empty'
      printf 'header only\n' > app.conf
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: preGraft left $decoded empty; leaving it untouched'
      Assert not_called 'stub-config-graft'
      The contents of file app.conf should equal 'header only'
      Assert clean
    End

    It 'refuses a failed postGraft'
      printf 'header\na: 1\n' > app.conf
      export STUB_POST_STATUS=5
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: postGraft failed (exit 5); leaving it untouched'
      The contents of file app.conf should equal "$(printf 'header\na: 1')"
      Assert clean
    End

    It 'writes an empty $out for an emptied $decoded'
      printf 'header\na: 1\n' > app.conf
      export STUB_EMPTY_DOCUMENT=1 STUB_POST_EMPTY=1
      When call graft app.conf desired
      The status should be success
      The contents of file app.conf should equal ''
      Assert clean
    End

    It 'refuses a postGraft that leaves $out empty'
      printf 'header\na: 1\n' > app.conf
      export STUB_POST_EMPTY=1
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: postGraft left $out empty; leaving it untouched'
      The contents of file app.conf should equal "$(printf 'header\na: 1')"
      Assert clean
    End

    Parameters:value out original decoded
    It "keeps a target named $1 apart from the work files"
      mkdir d
      printf 'header\na: 1\n' > "d/$1"
      When call graft "d/$1" desired
      The status should be success
      The contents of file "d/$1" should equal "$(printf 'header\na: 1\nb: 2')"
    End

    It 'refuses, and keeps the app write, when the target changed while it was reconciled'
      printf 'header\na: 1\n' > app.conf
      export STUB_SAVE='saved by the app'
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: it changed while being reconciled; leaving it untouched'
      The contents of file app.conf should equal 'saved by the app'
      Assert clean
    End
  End

  It 'fails with config-graft, leaving the target as it was'
    stub_tool stub-config-graft <<'STUB'
echo "stub: refused" >&2
exit 3
STUB
    printf 'header\na: 1\n' > app.conf
    When call graft app.conf desired
    The status should equal 3
    The stderr should equal 'stub: refused'
    The contents of file app.conf should equal "$(printf 'header\na: 1')"
    Assert clean
  End

  Describe 'one hook alone'
    It 'grafts the target as read without preGraft'
      printf 'a: 1\n' > app.conf
      When call graft_with post app.conf desired
      The status should be success
      The contents of file app.conf should equal "$(printf 'a: 1\na: 1\nb: 2')"
      Assert not_called 'stub-pre'
      Assert clean
    End

    It 'writes the grafted $decoded without postGraft'
      printf 'header\na: 1\n' > app.conf
      When call graft_with pre app.conf desired
      The status should be success
      The contents of file app.conf should equal "$(printf 'a: 1\nb: 2')"
      Assert not_called 'stub-post'
      Assert clean
    End

    It 'grafts the target itself with neither'
      printf 'a: 1\n' > app.conf
      When call graft_with none app.conf desired
      The status should be success
      The contents of file app.conf should equal "$(printf 'a: 1\nb: 2')"
      Assert clean
    End
  End

  It 'gives the hooks the file as $target, through a followed link'
    mkdir real
    printf 'header\na: 1\n' > real/app.conf
    ln -s real/app.conf app.conf
    When call graft app.conf desired --follow-symlinks
    The status should be success
    The contents of file seen-target should equal "$(readlink -f real/app.conf)"
  End

  Describe 'a first apply'
    It 'runs postGraft on a missing target with an empty $original, under the umask, with its directories'
      umask 027
      When call graft new/app.conf desired
      The status should be success
      Assert not_called 'stub-pre'
      The contents of file new/app.conf should equal 'b: 2'
      The contents of file seen-original should equal ''
      Assert test "$(stat -c %a new/app.conf)" = 640
      Assert test "$(stat -c %a new)" = 750
      Assert clean
    End

    It 'skips preGraft for a target of whitespace, and hands it to postGraft as read'
      printf ' \n\t\r\n' > app.conf
      cp app.conf as-read
      When call graft app.conf desired
      The status should be success
      Assert not_called 'stub-pre'
      Assert cmp -s seen-original as-read
    End

    It 'leaves no directory it created behind when it writes nothing'
      mkdir new
      When call graft new/sub/dir/app.conf nothing
      The status should be success
      Assert test ! -e new/sub
      Assert test -d new
    End

    It 'keeps a directory it did not create, reached through one it did'
      mkdir x
      When call graft a/../x/app.conf nothing
      The status should be success
      Assert test -d x
      Assert test ! -e a
    End

    It 'leaves no directory it created behind when it refuses'
      export STUB_POST_STATUS=5
      When call graft new/app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: new/app.conf: postGraft failed (exit 5); leaving it untouched'
      Assert test ! -e new
    End

    It 'refuses when the target was created while it was reconciled'
      export STUB_SAVE='created by the app'
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: it was created while being reconciled; leaving it untouched'
      The contents of file app.conf should equal 'created by the app'
    End
  End

  Describe 'a symlinked target'
    setup_link() {
      mkdir real
      printf 'header\na: 1\n' > real/app.conf
      ln -s real/app.conf app.conf
    }
    BeforeEach 'setup_link'

    It 'is refused when the graft changes it, without --follow-symlinks'
      When call graft app.conf desired
      The status should equal 1
      The stderr should include 'app.conf: it is a symlink, and writing it would replace the link'
      Assert test -L app.conf
      Assert clean
    End

    It 'is read through, and left alone, when nothing changes'
      When call graft app.conf nothing
      The status should be success
      Assert test -L app.conf
    End

    It 'writes the file it resolves to with --follow-symlinks, keeping the link'
      When call graft app.conf desired --follow-symlinks
      The status should be success
      Assert test -L app.conf
      The contents of file real/app.conf should equal "$(printf 'header\na: 1\nb: 2')"
      Assert clean
    End

    It 'is refused on a first apply through a dangling link, without --follow-symlinks'
      ln -sfn missing.conf app.conf
      When call graft app.conf desired
      The status should equal 1
      The stderr should include 'app.conf: it is a symlink, and writing it would replace the link'
      Assert test -L app.conf
      Assert clean
    End

    It 'refuses a link into a directory that does not exist'
      ln -sfn missing/app.conf app.conf
      When call graft app.conf desired --follow-symlinks
      The status should equal 1
      The stderr should include 'app.conf: it is a symlink that does not resolve'
      Assert test ! -e missing
    End
  End

  Describe 'usage'
    Parameters
      --pre-graft
      --unknown x
      --config-graft c -- yaml t
      --pre-graft p --post-graft q -- yaml t d
    End

    It "refuses $*"
      When run run_script "$sut" "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-phases'
    End
  End
End
