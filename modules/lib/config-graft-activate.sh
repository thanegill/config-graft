# config-graft-activate <entries> <BASE root> [--dry-run]
#
# Runs the managed entries of one activation. <entries>/<format>/<key> is a link to
# an entry's reconciler, or to an empty file for one that is declared but not
# reconciled here, and <BASE root>/<format>/<key> the link that holds its BASE.
#
# First, the links of entries no longer declared are removed, so that a removed
# entry is forgotten: before the entries run, since where file names ignore case the
# old link of an entry renamed only in case is the file the entry records at. An
# entry that fails does not stop the others; the activation fails once all have run.
#
# writeShellApplication supplies the shebang and errexit, nounset and pipefail.

if (($# < 2 || $# > 3)) || [[ ${3---dry-run} != --dry-run ]]; then
  printf 'usage: config-graft-activate <entries> <BASE root> [--dry-run]\n' >&2
  exit 2
fi
entries=$1
baseRoot=$2
dryRun=("${@:3}")
failed=()
if [[ ! -d $entries ]]; then
  printf 'config-graft: %s, the entries to run, is not a directory\n' "$entries" >&2
  exit 1
fi
declare -A declared=()
shopt -s nullglob dotglob

for entry in "$entries"/*/*; do
  declared[${entry#"$entries"/}]=1
done

# Made with no entry too: a unit that binds it needs it to exist. Any user may read
# it. The umask is not the entries'.
if ((${#dryRun[@]} == 0)); then
  (umask 022 && mkdir -p -- "$baseRoot") || failed+=("making $baseRoot")
fi

for link in "$baseRoot"/*/*; do
  key=${link#"$baseRoot"/}
  # The temporary name of a link being replaced, which belongs to its entry.
  if [[ $key == */.*.new ]]; then
    name=${key#*/.}
    key=${key%%/*}/${name%.new}
  fi
  if [[ ! -L $link || -n ${declared[$key]-} ]]; then
    continue
  elif ((${#dryRun[@]} > 0)); then
    printf 'config-graft: would remove %s, the BASE of an entry no longer declared\n' "$link"
  else
    rm -f -- "$link" || failed+=("removing $link")
  fi
done

for entry in "$entries"/*/*; do
  if [[ ! -f $entry ]]; then
    key=${entry#"$entries"/}
    "$entry/bin/reconcile" "$baseRoot/$key" "${dryRun[@]}" || failed+=("$key")
  fi
done

if ((${#failed[@]} > 0)); then
  printf 'config-graft: failed: %s\n' "${failed[@]}" >&2
  exit 1
fi
