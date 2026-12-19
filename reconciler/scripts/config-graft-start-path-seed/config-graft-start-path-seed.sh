# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# The seeds NixOS activation keeps for start-path entries (`systemdService` with
# `mode = "startPath"`). An entry that has just entered the start path has no
# `basePath` yet, and its `ExecStartPre` can no longer reach the previous
# generation, so activation copies the BASE kept there to a seed, which the unit's
# drop-in loads as a credential.
#
#   clean --root <dir> [--keep <seed>]...
#     Removes every file under --root but the seeds named, the current start-path
#     entries', so a seed never outlives the move it was made for. A missing
#     --root has nothing to clean. A seed it cannot remove fails the clean, after
#     the rest are removed.
#
#   refresh --seed <file> --base-path <file> --target <file> [--base <file>]
#     One entry's seed, in the directory --seed names, which it creates. Once
#     --base-path exists the start path has its own BASE, and the seed is
#     removed. Until then, --base, the BASE kept in the generation (empty for
#     none), is copied to --seed root-only, 0400 in a 0700 directory, since a
#     BASE from the store may resolve to a secret; with none, a seed already
#     there is kept. A copy that fails is a warning, naming --target, not a
#     failure: its first start then prunes nothing.
#
# --root and --seed are absolute paths, as activation's always are.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-start-path-seed clean --root <dir> [--keep <seed>]...
       config-graft-start-path-seed refresh --seed <file> --base-path <file>
         --target <file> [--base <file>]
USAGE
  exit 2
}

clean() {
  local root="" seedFile current status=0
  local -a seeds=() seedFiles=()
  while (($# > 0)); do
    (($# >= 2)) || usage
    case $1 in
      --root) root=$2 ;;
      --keep) seeds+=("$2") ;;
      *) usage ;;
    esac
    shift 2
  done
  [[ $root == /* ]] || usage
  [[ -d $root ]] || return 0

  mapfile -d "" -t seedFiles < <(find "$root" -type f -print0)
  for seedFile in "${seedFiles[@]}"; do
    for current in "${seeds[@]}"; do
      [[ $seedFile != "$current" ]] || continue 2
    done
    rm -f -- "$seedFile" || status=1
  done
  return "$status"
}

refresh() {
  local seed="" basePath="" target="" base=""
  while (($# > 0)); do
    (($# >= 2)) || usage
    case $1 in
      --seed) seed=$2 ;;
      --base-path) basePath=$2 ;;
      --target) target=$2 ;;
      --base) base=$2 ;;
      *) usage ;;
    esac
    shift 2
  done
  [[ $seed == /*/* && -n $basePath && -n $target ]] || usage

  if [[ -e $basePath ]]; then
    rm -f -- "$seed"
  elif [[ -n $base ]]; then
    if ! { install -d -m 0700 -- "${seed%/*}" && install -m 0400 -- "$base" "$seed"; }; then
      printf 'config-graft: warning: could not keep the BASE of %s for its first start, which prunes nothing\n' "$target" >&2
    fi
  fi
}

(($# > 0)) || usage
command=$1
shift
case $command in
  clean) clean "$@" ;;
  refresh) refresh "$@" ;;
  *) usage ;;
esac
