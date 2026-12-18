Include modules/scripts/spec_helper.sh

Describe 'config-graft-phases'
  # From the dev shell, at the repository root:
  #   d=$PWD/modules/scripts/config-graft-phases
  #   CONFIG_GRAFT_PHASES_SH=$d/config-graft-phases.sh \
  #     shellspec --shell bash "$d/config-graft-phases_spec.sh"
  sut="${CONFIG_GRAFT_PHASES_SH:?set by the config-graft-phases checkPhase}"

  # The wrapped format is a header line, then the document. The stub decodePhase
  # writes $decoded as $original without its first line, and records $target in
  # $SEEN; the stub encodePhase writes $result as $original's first line (none for
  # an empty one) ahead of $decoded, and keeps a copy of $original in $SEEN. The
  # stub graftPhase runs stub-config-graft, which appends DESIRED's contents to the
  # document, so an empty DESIRED changes nothing. The hooks have no files, so
  # they are skipped. $STUB_DECODE_EMPTY has decodePhase write nothing,
  # $STUB_ENCODE_EMPTY has encodePhase write nothing, $STUB_SAVE has encodePhase
  # write it to the target, as an app saving in the window would, and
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
    phases="$SHELLSPEC_TMPBASE/phases"
    SEEN="$SHELLSPEC_TMPBASE/seen"
    export SEEN
    rm -rf "$work" "$phases" "$SEEN"
    mkdir -p "$work" "$phases" "$SEEN"
    cd "$work" || return
    unset STUB_DECODE_EMPTY STUB_ENCODE_EMPTY STUB_SAVE STUB_EMPTY_DOCUMENT STUB_CHOWN_STATUS
    cat >"$phases/decodePhase.sh" <<'PHASE'
printf '%s' "$target" > "$SEEN/target"
[ -z "${STUB_DECODE_EMPTY:-}" ] || exit 0
tail -n +2 -- "$original" > "$decoded"
PHASE
    cat >"$phases/graftPhase.sh" <<'PHASE'
stub-config-graft "$@"
PHASE
    cat >"$phases/encodePhase.sh" <<'PHASE'
cp -- "$original" "$SEEN/original"
[ -z "${STUB_ENCODE_EMPTY:-}" ] || exit 0
[ -z "${STUB_SAVE:-}" ] || printf '%s' "$STUB_SAVE" > "$target"
{ head -n 1 -- "$original"; cat -- "$decoded"; } > "$result"
PHASE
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
    run_script "$sut" --phases "$phases" -- yaml "$@"
  }

  # No work directory is left beside the target.
  clean() { [ -z "$(find . -name '.*.config-graft.*')" ]; }

  Describe 'a target that holds something'
    It 'grafts $decoded and writes $result, keeping the mode'
      printf 'header v3\na: 1\n' > app.conf
      chmod 640 app.conf
      When call graft app.conf desired base --merge-key=name
      The status should be success
      Assert called "stub-config-graft yaml $work/.app.conf.config-graft."
      Assert called "/document/app.conf $work/desired $work/base --merge-key=name"
      The contents of file app.conf should equal "$(printf 'header v3\na: 1\nb: 2')"
      The contents of file "$SEEN/original" should equal 'header v3
a: 1'
      Assert test "$(stat -c %a app.conf)" = 640
      Assert not_called 'chown --reference'
      Assert clean
    End

    It 'runs every phase in order, in the work directory, with the variables and the graft arguments'
      for name in preDecode decodePhase postDecode preGraft graftPhase postGraft preEncode encodePhase postEncode; do
        {
          printf 'printf "%%s %%s %%s %%s\\n" %s "$PWD" "$result" "$*" >> "$SEEN/order"\n' "$name"
          cat "$phases/$name.sh" 2>/dev/null || :
        } > "$phases/$name.new"
        mv "$phases/$name.new" "$phases/$name.sh"
      done
      printf 'header\na: 1\n' > app.conf
      When call graft app.conf desired /base
      The status should be success
      The output should equal ''
      The contents of file app.conf should equal "$(printf 'header\na: 1\nb: 2')"
      The value "$(cut -d ' ' -f 1 "$SEEN/order" | tr '\n' ' ')" should equal \
        'preDecode decodePhase postDecode preGraft graftPhase postGraft preEncode encodePhase postEncode '
      Assert grep -q "^preDecode $work/\.app\.conf\.config-graft\.[^/ ]* $work/\.app\.conf\.config-graft\.[^/ ]*/result yaml $work/\.app\.conf\.config-graft\.[^/ ]*/document/app\.conf $work/desired /base$" "$SEEN/order"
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
      Assert grep -q '^chown --reference=.*/app\.conf -- .*/result$' "$CALLS"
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

    It 'leaves the file alone, without encoding, when the graft changes nothing'
      printf 'header v3\na: 1\n' > app.conf
      inode=$(stat -c %i app.conf)
      When call graft app.conf nothing
      The status should be success
      Assert test ! -e "$SEEN/original"
      Assert test "$(stat -c %i app.conf)" = "$inode"
      Assert clean
    End

    Describe 'a failing phase'
      Parameters
        preDecode
        decodePhase
        postDecode
        preGraft
        graftPhase
        postGraft
        preEncode
        encodePhase
        postEncode
      End

      It "refuses a failed $1"
        printf 'exit 7\n' > "$phases/$1.sh"
        printf 'header\na: 1\n' > app.conf
        When call graft app.conf desired
        The status should equal 1
        The stderr should equal "config-graft: app.conf: $1 failed (exit 7); leaving it untouched"
        The contents of file app.conf should equal "$(printf 'header\na: 1')"
        Assert clean
      End
    End

    It 'refuses decode phases that leave $decoded empty'
      printf 'header\na: 1\n' > app.conf
      export STUB_DECODE_EMPTY=1
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: the decode phases left $decoded empty; leaving it untouched'
      Assert not_called 'stub-config-graft'
      The contents of file app.conf should equal "$(printf 'header\na: 1')"
      Assert clean
    End

    It 'writes an empty $result for an emptied $decoded'
      printf 'header\na: 1\n' > app.conf
      export STUB_EMPTY_DOCUMENT=1 STUB_ENCODE_EMPTY=1
      When call graft app.conf desired
      The status should be success
      The contents of file app.conf should equal ''
      Assert clean
    End

    It 'refuses encode phases that leave $result empty'
      printf 'header\na: 1\n' > app.conf
      export STUB_ENCODE_EMPTY=1
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: the encode phases left $result empty; leaving it untouched'
      The contents of file app.conf should equal "$(printf 'header\na: 1')"
      Assert clean
    End

    Describe 'a target named after a work file'
      Parameters:value result original decoded
      It "is kept apart from it: $1"
        mkdir d
        printf 'header\na: 1\n' > "d/$1"
        When call graft "d/$1" desired
        The status should be success
        The contents of file "d/$1" should equal "$(printf 'header\na: 1\nb: 2')"
      End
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

  It 'gives the phases the file as $target, through a followed link'
    mkdir real
    printf 'header\na: 1\n' > real/app.conf
    ln -s real/app.conf app.conf
    When call graft app.conf desired --follow-symlinks
    The status should be success
    The contents of file "$SEEN/target" should equal "$(readlink -f real/app.conf)"
  End

  Describe 'a first apply'
    It 'skips the decode phases and encodes a missing target with an empty $original, under the umask, with its directories'
      printf 'exit 9\n' > "$phases/preDecode.sh"
      printf 'exit 9\n' > "$phases/postDecode.sh"
      umask 027
      When call graft new/app.conf desired
      The status should be success
      Assert test ! -e "$SEEN/target"
      The contents of file new/app.conf should equal 'b: 2'
      The contents of file "$SEEN/original" should equal ''
      Assert test "$(stat -c %a new/app.conf)" = 640
      Assert test "$(stat -c %a new)" = 750
      Assert clean
    End

    It 'skips the decode phases for a target of whitespace, and hands it to the encode phases as read'
      printf ' \n\t\r\n' > app.conf
      cp app.conf as-read
      When call graft app.conf desired
      The status should be success
      Assert test ! -e "$SEEN/target"
      Assert cmp -s "$SEEN/original" as-read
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
      printf 'exit 5\n' > "$phases/encodePhase.sh"
      When call graft new/app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: new/app.conf: encodePhase failed (exit 5); leaving it untouched'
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
      --phases
      --unknown x
      -- yaml t d
      --phases "$SHELLSPEC_TMPBASE/phases" -- yaml t
      --phases "$SHELLSPEC_TMPBASE/missing" -- yaml t d
    End

    It "refuses $*"
      When run run_script "$sut" "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-phases'
    End
  End
End
