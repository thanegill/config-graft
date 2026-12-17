Include modules/scripts/spec_helper.sh

Describe 'config-graft-codec'
  # From the dev shell, at the repository root:
  #   d=$PWD/modules/scripts/config-graft-codec
  #   CONFIG_GRAFT_CODEC_SH=$d/config-graft-codec.sh \
  #     shellspec --shell bash "$d/config-graft-codec_spec.sh"
  sut="${CONFIG_GRAFT_CODEC_SH:?set by the config-graft-codec checkPhase}"

  # The wrapped format is a header line, then the document. The stub decode drops
  # the first line; the stub encode puts back the original's first line (none for
  # an empty one) ahead of the document, and keeps a copy of the original it was
  # given. The stub config-graft appends DESIRED's contents to the document, so an
  # empty DESIRED changes nothing. $STUB_DECODE_STATUS and $STUB_ENCODE_STATUS
  # make a hook fail, $STUB_ENCODE_EMPTY has encode print nothing, $STUB_SAVE has
  # encode write it to the target, as an app saving in the window would, and
  # $STUB_EMPTY_DOCUMENT has config-graft empty the document, as a TOML merge that
  # prunes every key does. `id` and `chown` pass through to the real tools unless
  # $STUB_UID sets the user id (1000 by default, so a run as root stays
  # deterministic) or $STUB_CHOWN_STATUS fails chown, so they stay harmless to the
  # spec files that share the stub directory.
  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work"
    cd "$work" || return
    unset STUB_DECODE_STATUS STUB_ENCODE_STATUS STUB_ENCODE_EMPTY STUB_SAVE \
      STUB_EMPTY_DOCUMENT STUB_CHOWN_STATUS
    export STUB_UID=1000
    realId=$(PATH=$SPEC_BASE_PATH command -v id)
    realChown=$(PATH=$SPEC_BASE_PATH command -v chown)
    stub_tool id <<STUB
if [ -n "\${STUB_UID:-}" ] && [ "\$*" = -u ]; then echo "\$STUB_UID"; exit; fi
exec $realId "\$@"
STUB
    stub_tool chown <<STUB
[ -z "\${STUB_CHOWN_STATUS:-}" ] || exit "\$STUB_CHOWN_STATUS"
exec $realChown "\$@"
STUB
    stub_tool stub-decode <<'STUB'
[ -z "${STUB_DECODE_STATUS:-}" ] || exit "$STUB_DECODE_STATUS"
tail -n +2
STUB
    stub_tool stub-encode <<'STUB'
cp -- "$1" seen-original
[ -z "${STUB_ENCODE_STATUS:-}" ] || exit "$STUB_ENCODE_STATUS"
[ -z "${STUB_ENCODE_EMPTY:-}" ] || exit 0
[ -z "${STUB_SAVE:-}" ] || printf '%s' "$STUB_SAVE" > app.conf
head -n 1 -- "$1"
cat
STUB
    stub_tool stub-config-graft <<'STUB'
if [ -n "${STUB_EMPTY_DOCUMENT:-}" ]; then : > "$2"; else cat -- "$3" >> "$2"; fi
STUB
    printf 'b: 2\n' > desired
    : > nothing
  }
  BeforeEach 'setup'

  graft() {
    run_script "$sut" --decode "$(command -v stub-decode)" --encode "$(command -v stub-encode)" \
      --config-graft "$(command -v stub-config-graft)" -- yaml "$@"
  }

  # No work directory is left beside the target.
  clean() { [ -z "$(find . -name '.*.config-graft.*')" ]; }

  Describe 'a target that holds something'
    It 'grafts the decoded document and writes it encoded, keeping the mode'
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

    It 'keeps the owner as root'
      printf 'header\na: 1\n' > app.conf
      export STUB_UID=0
      When call graft app.conf desired
      The status should be success
      Assert grep -q '^chown --reference=app\.conf -- .*/out$' "$CALLS"
      The contents of file app.conf should equal "$(printf 'header\na: 1\nb: 2')"
      Assert clean
    End

    It 'refuses, as root, when the owner cannot be kept'
      printf 'header\na: 1\n' > app.conf
      export STUB_UID=0 STUB_CHOWN_STATUS=1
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
      Assert not_called 'stub-encode'
      Assert test "$(stat -c %i app.conf)" = "$inode"
      Assert clean
    End

    It 'refuses a failed decode'
      printf 'header\na: 1\n' > app.conf
      export STUB_DECODE_STATUS=4
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: decode failed (exit 4); leaving it untouched'
      Assert not_called 'stub-config-graft'
      Assert clean
    End

    It 'refuses a decode that prints nothing'
      printf 'header only\n' > app.conf
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: decode printed nothing; leaving it untouched'
      Assert not_called 'stub-config-graft'
    End

    It 'refuses a failed encode'
      printf 'header\na: 1\n' > app.conf
      export STUB_ENCODE_STATUS=5
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: encode failed (exit 5); leaving it untouched'
      The contents of file app.conf should equal "$(printf 'header\na: 1')"
      Assert clean
    End

    It 'writes an encode that prints nothing for an emptied document'
      printf 'header\na: 1\n' > app.conf
      export STUB_EMPTY_DOCUMENT=1 STUB_ENCODE_EMPTY=1
      When call graft app.conf desired
      The status should be success
      The contents of file app.conf should equal ''
      Assert clean
    End

    It 'refuses an encode that prints nothing'
      printf 'header\na: 1\n' > app.conf
      export STUB_ENCODE_EMPTY=1
      When call graft app.conf desired
      The status should equal 1
      The stderr should equal 'config-graft: app.conf: encode printed nothing; leaving it untouched'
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

  Describe 'a first apply'
    It 'encodes a missing target from an empty original, under the umask, with its directories'
      umask 027
      When call graft new/app.conf desired
      The status should be success
      Assert not_called 'stub-decode'
      The contents of file new/app.conf should equal 'b: 2'
      The contents of file seen-original should equal ''
      Assert test "$(stat -c %a new/app.conf)" = 640
      Assert test "$(stat -c %a new)" = 750
      Assert clean
    End

    It 'does not decode a target of whitespace, and hands it to encode as read'
      printf ' \n\t\r\n' > app.conf
      cp app.conf as-read
      When call graft app.conf desired
      The status should be success
      Assert not_called 'stub-decode'
      Assert cmp -s seen-original as-read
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
      --decode
      --unknown x
      --decode d --encode e -- yaml t
      --decode d --encode e -- yaml t d
      --encode e --config-graft c -- yaml t d
    End

    It "refuses $*"
      When run run_script "$sut" "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-codec'
    End
  End
End
