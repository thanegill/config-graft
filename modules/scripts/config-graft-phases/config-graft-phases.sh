# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# One graft of a file entry through its `preGraft` and `postGraft` hooks. Takes
# config-graft's own arguments after `--` (`<format> <target> <desired> [<base>]
# [<flag>...]`) and runs the --config-graft binary on a copy of the target in a
# private work directory beside it, instead of on the target itself:
#
#   1. copy the target's bytes to $original;
#   2. run --pre-graft, which writes $decoded from $original (without one,
#      $decoded is a copy of $original);
#   3. graft $decoded;
#   4. if the graft changed it, run --post-graft, which writes $out from $decoded
#      and $original (without one, $out is $decoded);
#   5. give $out the target's mode without setuid and setgid (and its owner, as
#      root), and rename it over the target, unless it no longer holds the bytes
#      step 1 read.
#
# Each hook gets $target (the file, to read only), $original, $decoded and $out
# in its environment. A target that is missing or holds only whitespace is a
# first apply: --pre-graft is skipped, $original is that copy, empty or blank,
# and --post-graft still runs. A hook that fails, or leaves its file empty when
# its input holds something, refuses the run, and so does a target that changed
# under it: each leaves the target as it is. The work files live beside the
# target, so the rename stays on one filesystem and works where /tmp is
# read-only, and are removed on exit, with any directory this run created for
# them when nothing was written. Setuid and setgid never carry over, as root
# either: a config file has no use for them, and a unit hardened with
# RestrictSUIDSGID= refuses a chmod that sets them. Run as root in a directory
# another user can write, that user can swap the work directory for a link and
# redirect root's writes: a documented trade-off (CLAUDE.md), not a check.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-phases [--pre-graft <path>] [--post-graft <path>]
         --config-graft <path> -- <format> <target> <desired> [<base>] [<graft flag>...]
USAGE
  exit 2
}

preGraft=""
postGraft=""
configGraft=""
while (($# > 0)) && [[ $1 != -- ]]; do
  (($# >= 2)) || usage
  case $1 in
    --pre-graft) preGraft=$2 ;;
    --post-graft) postGraft=$2 ;;
    --config-graft) configGraft=$2 ;;
    *) usage ;;
  esac
  shift 2
done
(($# >= 4)) || usage
shift
format=$1
target=$2
shift 2
if [[ -z $configGraft ]]; then usage; fi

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
out=$work/out
mkdir -- "$work/document"
decoded=$work/document/$(basename -- "$target")

hook() {
  local status=0
  target=$file original=$original decoded=$decoded out=$out "$2" || status=$?
  ((status == 0)) || refuse "$1 failed (exit $status)"
}

existed=""
if [[ -e $file ]]; then
  existed=1
  cat -- "$file" >"$original"
else
  : >"$original"
fi

if blank "$original"; then
  : >"$decoded"
elif [[ -n $preGraft ]]; then
  : >"$decoded"
  hook preGraft "$preGraft"
  if blank "$decoded"; then refuse "preGraft left \$decoded empty"; fi
else
  cp -- "$original" "$decoded"
fi

cp -- "$decoded" "$work/before"
"$configGraft" "$format" "$decoded" "$@"
if cmp -s -- "$decoded" "$work/before"; then exit 0; fi

if [[ -L $target && -z $followSymlinks ]]; then
  refuse "it is a symlink, and writing it would replace the link with a regular file; set followSymlinks to write the file it points to"
fi

if [[ -n $postGraft ]]; then
  : >"$out"
  hook postGraft "$postGraft"
  if blank "$out" && ! blank "$decoded"; then refuse "postGraft left \$out empty"; fi
else
  cp -- "$decoded" "$out"
fi

if [[ -n $existed ]]; then
  if [[ -n $root ]]; then chown --reference="$file" -- "$out" || refuse "its owner could not be kept"; fi
  chmod "$(printf '%o' $((8#$(stat -c %a -- "$file") & 8#1777)))" -- "$out"
else
  chmod "$newMode" -- "$out"
fi
sync -- "$out"

if [[ -n $existed ]]; then
  cmp -s -- "$file" "$original" || refuse "it changed while being reconciled"
elif [[ -e $file || -L $file ]]; then
  refuse "it was created while being reconciled"
fi
mv -fT -- "$out" "$file"
written=1
sync -- "$dir" 2>/dev/null || :
