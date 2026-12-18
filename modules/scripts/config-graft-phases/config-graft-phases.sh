# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# One graft of a file entry through the phases of its reconciler. Takes
# config-graft's own arguments after `--` (`<format> <target> <desired> [<base>]
# [<flag>...]`) and runs the phase scripts in --phases on a copy of the target in a
# private work directory beside it, instead of on the target itself:
#
#   1. copy the target's bytes to $original;
#   2. decode: run preDecode, decodePhase and postDecode, which write $decoded
#      from $original;
#   3. graft: run preGraft, graftPhase and postGraft, which merge into $decoded;
#   4. if that changed $decoded, encode: run preEncode, encodePhase and
#      postEncode, which write $result from $decoded and $original;
#   5. give $result the target's mode without setuid and setgid (and its owner,
#      as root), and rename it over the target, unless it no longer holds the
#      bytes step 1 read.
#
# Each phase is `<name>.sh` in --phases, run by bash under errexit, nounset and
# pipefail, in the work directory, with $target (the file, to read only),
# $original, $decoded and $result in its environment, and config-graft's own
# arguments, the target replaced by $decoded, as its positional parameters. A
# phase with no file is skipped. A target that is missing or holds only
# whitespace is a first apply: the decode phases are skipped, $original is that
# copy, empty or blank, and the encode phases still run. A phase that fails, or
# decode or encode phases that leave their file empty when their input holds
# something, refuse the run, and so does a target that changed under it: each
# leaves the target as it is. The work files live beside the target, so the
# rename stays on one filesystem and works where /tmp is read-only, and are
# removed on exit, with any directory this run created for them when nothing was
# written. Setuid and setgid never carry over, as root either: a config file has
# no use for them, and a unit hardened with RestrictSUIDSGID= refuses a chmod that
# sets them. Run as root in a directory another user can write, that user can swap
# the work directory for a link and redirect root's writes: a documented trade-off
# (CLAUDE.md), not a check.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-phases --phases <directory>
         -- <format> <target> <desired> [<base>] [<graft flag>...]
USAGE
  exit 2
}

phases=""
while (($# > 0)) && [[ $1 != -- ]]; do
  (($# >= 2)) || usage
  case $1 in
    --phases) phases=$2 ;;
    *) usage ;;
  esac
  shift 2
done
(($# >= 4)) || usage
shift
format=$1
target=$2
desired=$3
shift 3
if [[ ! -d $phases ]]; then usage; fi

refuse() {
  printf 'config-graft: %s: %s; leaving it untouched\n' "$target" "$1" >&2
  exit 1
}

# config-graft's own test of a target with nothing in it: only space, tab, line
# feed and carriage return.
blank() { (($(tr -d ' \t\n\r' <"$1" | wc -c) == 0)); }

followSymlinks=""
for flag in "$@"; do
  if [[ $flag == --follow-symlinks ]]; then followSymlinks=1; fi
done
file=$target
if [[ -L $target && -n $followSymlinks ]]; then
  file=$(readlink -f -- "$target") || refuse "it is a symlink that does not resolve (a loop, or a link into a directory that does not exist)"
fi
if [[ $file != /* ]]; then file=$PWD/$file; fi

dir=$(dirname -- "$file")
missing=()
ancestor=$dir
while [[ ! -e $ancestor && ! -L $ancestor ]]; do
  missing=("$ancestor" "${missing[@]}")
  ancestor=$(dirname -- "$ancestor")
done
created=()
for candidate in "${missing[@]}"; do
  if mkdir -- "$candidate" 2>/dev/null; then created=("$candidate" "${created[@]}"); fi
done
mkdir -p -- "$dir"
root=""
if (($(id -u) == 0)); then root=1; fi
newMode=$(printf '%o' $((0666 & ~$(umask))))
umask 077
work=$(mktemp -d "$dir/.$(basename -- "$file").config-graft.XXXXXX")
written=""
cleanup() {
  rm -rf -- "$work"
  if [[ -z $written ]]; then
    for made in "${created[@]}"; do rmdir -- "$made" 2>/dev/null || break; done
  fi
}
trap cleanup EXIT
original=$work/original
result=$work/result
mkdir -- "$work/document"
decoded=$work/document/$(basename -- "$target")
# The phases run in the work directory, so DESIRED and BASE are made absolute.
if [[ $desired != /* ]]; then desired=$PWD/$desired; fi
graftArgs=("$format" "$decoded" "$desired")
if (($# > 0)) && [[ -n $1 && $1 != /* && $1 != -* ]]; then
  graftArgs+=("$PWD/$1")
  shift
fi
graftArgs+=("$@")

phase() {
  local script=$phases/$1.sh status=0
  if [[ ! -e $script ]]; then return 0; fi
  (cd -- "$work" && target=$file original=$original decoded=$decoded result=$result exec "$BASH" -o errexit -o nounset -o pipefail -- "$script" "${graftArgs[@]}") || status=$?
  ((status == 0)) || refuse "$1 failed (exit $status)"
}

existed=""
if [[ -e $file ]]; then
  existed=1
  cat -- "$file" >"$original"
else
  : >"$original"
fi

: >"$decoded"
if ! blank "$original"; then
  phase preDecode
  phase decodePhase
  phase postDecode
  if blank "$decoded"; then refuse "the decode phases left \$decoded empty"; fi
fi

cp -- "$decoded" "$work/before"
phase preGraft
phase graftPhase
phase postGraft
if cmp -s -- "$decoded" "$work/before"; then exit 0; fi

if [[ -L $target && -z $followSymlinks ]]; then
  refuse "it is a symlink, and writing it would replace the link with a regular file; set followSymlinks to write the file it points to"
fi

: >"$result"
phase preEncode
phase encodePhase
phase postEncode
if blank "$result" && ! blank "$decoded"; then refuse "the encode phases left \$result empty"; fi

if [[ -n $existed ]]; then
  if [[ -n $root ]]; then chown --reference="$file" -- "$result" || refuse "its owner could not be kept"; fi
  chmod "$(printf '%o' $((8#$(stat -c %a -- "$file") & 8#1777)))" -- "$result"
else
  chmod "$newMode" -- "$result"
fi
sync -- "$result"

if [[ -n $existed ]]; then
  cmp -s -- "$file" "$original" || refuse "it changed while being reconciled"
elif [[ -e $file || -L $file ]]; then
  refuse "it was created while being reconciled"
fi
mv -fT -- "$result" "$file"
written=1
sync -- "$dir" 2>/dev/null || :
