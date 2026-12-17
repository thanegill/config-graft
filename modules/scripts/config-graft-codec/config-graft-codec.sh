# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# One graft of a file config-graft cannot parse as it stands, through an entry's
# `decode` and `encode` hooks. Takes config-graft's own arguments after `--`
# (`<format> <target> <desired> [<base>] [<flag>...]`) and runs the --config-graft
# binary on a decoded copy of the target instead of the target itself:
#
#   1. read the target once, into a private copy;
#   2. decode it: the copy on stdin, the document on stdout;
#   3. graft that document;
#   4. if the graft changed it, encode it: the document on stdin, the copy's
#      path as $1, the bytes to write on stdout;
#   5. give them the target's owner and mode, and rename them over the target,
#      unless it no longer holds the bytes step 1 read.
#
# A target that is missing or holds only whitespace is a first apply: it is not
# decoded, and encode gets that copy, empty or blank, so it decides what a new
# file looks like. A hook that fails, or prints nothing for input that holds
# something, refuses the run, and so does a target that changed under it: each
# leaves the target as it is. The work files live beside the target, so the
# rename stays on one filesystem and works where /tmp is read-only, and are
# removed on exit. Run as root in a directory another user can write, that user
# can swap the work directory for a link and redirect root's writes: a
# documented trade-off (CLAUDE.md), not a check.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-codec --decode <path> --encode <path> --config-graft <path>
         -- <format> <target> <desired> [<base>] [<graft flag>...]
USAGE
  exit 2
}

decode=""
encode=""
configGraft=""
while (($# > 0)) && [[ $1 != -- ]]; do
  (($# >= 2)) || usage
  case $1 in
    --decode) decode=$2 ;;
    --encode) encode=$2 ;;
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
if [[ -z $decode || -z $encode || -z $configGraft ]]; then usage; fi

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
mkdir -p -- "$dir"
root=""
if (($(id -u) == 0)); then root=1; fi
newMode=$(printf '%o' $((0666 & ~$(umask))))
umask 077
work=$(mktemp -d "$dir/.$(basename -- "$file").config-graft.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
original=$work/original
mkdir -- "$work/document"
document=$work/document/$(basename -- "$target")

existed=""
if [[ -e $file ]]; then
  existed=1
  cat -- "$file" >"$original"
else
  : >"$original"
fi

if blank "$original"; then
  : >"$document"
else
  status=0
  "$decode" <"$original" >"$document" || status=$?
  ((status == 0)) || refuse "decode failed (exit $status)"
  if blank "$document"; then refuse "decode printed nothing"; fi
fi

cp -- "$document" "$work/decoded"
"$configGraft" "$format" "$document" "$@"
if cmp -s -- "$document" "$work/decoded"; then exit 0; fi

if [[ -L $target && -z $followSymlinks ]]; then
  refuse "it is a symlink, and writing it would replace the link with a regular file; set followSymlinks to write the file it points to"
fi

out=$work/out
status=0
"$encode" "$original" <"$document" >"$out" || status=$?
((status == 0)) || refuse "encode failed (exit $status)"
if blank "$out" && ! blank "$document"; then refuse "encode printed nothing"; fi

if [[ -n $existed ]]; then
  if [[ -n $root ]]; then chown --reference="$file" -- "$out" || refuse "its owner could not be kept"; fi
  chmod --reference="$file" -- "$out"
else
  chmod "$newMode" -- "$out"
fi
sync -- "$out"

if [[ -n $existed ]]; then
  cmp -s -- "$file" "$original" || refuse "it changed while being reconciled"
elif [[ -e $file || -L $file ]]; then
  refuse "it was created while being reconciled"
fi
mv -f -- "$out" "$file"
sync -- "$dir" 2>/dev/null || :
