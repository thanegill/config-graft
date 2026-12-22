# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# The links that hold each entry's BASE, `<root>/<format>/<key>`: each points at a
# store directory whose `base` is what the entry last applied and may prune. The
# link is a garbage collector root, so BASE outlives the generation that applied
# it.
#
#   record --link <link> --base <store path>
#          [--applied <marker> [--leftover <file>]] [--add-root]
#     Points --link at --base, creating its directory. The replacement is a
#     rename, so a reader sees the old BASE or the new one. A link already
#     pointing there is left alone.
#     --applied is for a merge that ran in another process, a unit's
#     `ExecStartPre=`, which leaves <marker> only when it applied: without it
#     nothing is recorded, and with it <marker> is removed once the link is made.
#     --leftover is a BASE kept in a file before the link took over. Once that
#     merge applied and the link is made, it is deleted, whether or not the merge
#     read it, unless it is no regular file. A symlink is never followed.
#     --add-root registers a link outside Nix's own `gcroots` directory, through
#     `nix-store` from PATH, which an unprivileged user can do. A link already
#     pointing there is left alone only when Nix lists it too (`listedRoot`).
#
#   sweep --root <dir> [--keep <format>/<key>]... [--dry-run]
#     Removes every link under --root but the ones named, the declared entries',
#     so a removed entry is forgotten. A link being replaced belongs to its entry.
#     A link it cannot remove fails the sweep, after the rest are removed. Makes
#     --root when it is missing: a unit that binds it needs it to exist.
#     --dry-run names each link it would remove instead, and changes nothing.

# A unit's `UMask=0077` reaches its `+` steps, and would hide the link from the
# unit's own user.
umask 022

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-base record --link <link> --base <store path>
         [--applied <marker> [--leftover <file>]] [--add-root]
       config-graft-base sweep --root <dir> [--keep <format>/<key>]... [--dry-run]
USAGE
  exit 2
}

# Whether Nix protects what the link `$1` points at: it registers a root outside
# `gcroots` as a symlink to it in `gcroots/auto`, and a garbage collection keeps
# what each link listed there points at by then. The whole path is compared, as a
# string, and whatever keeps the list from being read counts as not listed, so a
# mistake here costs a needless `nix-store` and never the root. The list is read
# as lines, a newline in a name set aside as \001, since `mapfile -d ''` reads a
# pipe byte by byte, which costs more than the rest of a run.
listedRoot() {
  local LC_ALL=C roots
  [[ $1 != *[$'\n\001']* ]] || return 1
  roots=$(readlink -z -- "${NIX_STATE_DIR:-/nix/var/nix}"/gcroots/auto/* 2>/dev/null | tr '\0\n' '\n\001')
  [[ $'\n'$roots$'\n' == *$'\n'"$1"$'\n'* ]]
}

record() {
  local link="" base="" applied="" leftover="" addRoot="" directory pointsThere=""
  while (($# > 0)); do
    case $1 in
      --add-root)
        addRoot=1
        shift
        continue
        ;;
      --link) link=${2-} ;;
      --base) base=${2-} ;;
      --applied) applied=${2-} ;;
      --leftover) leftover=${2-} ;;
      *) usage ;;
    esac
    shift 2 || usage
  done
  [[ $link == */* && -n $base && (-z $leftover || -n $applied) ]] || usage

  if [[ -n $applied && ! -e $applied ]]; then
    return 0
  fi
  directory=${link%/*}
  if [[ -L $link && $(readlink -- "$link") == "$base" ]]; then
    pointsThere=1
  fi
  if [[ -n $addRoot ]]; then
    if [[ -z $pointsThere ]] || ! listedRoot "$link"; then
      mkdir -p -- "$directory"
      nix-store --realise "$base" --add-root "$link" >/dev/null
    fi
  elif [[ -z $pointsThere ]]; then
    mkdir -p -- "$directory"
    # No key starts with a `.`, so this name is no other entry's link.
    ln -sfn -- "$base" "$directory/.${link##*/}.new"
    mv -fT -- "$directory/.${link##*/}.new" "$link"
  fi
  if [[ -f $leftover && ! -L $leftover ]]; then
    rm -f -- "$leftover"
    printf 'config-graft: Removed %s, the BASE left from before it was a link\n' "$leftover"
  fi
  if [[ -n $applied ]]; then
    rm -f -- "$applied"
  fi
}

sweep() {
  local root="" dryRun="" link directory key current status=0
  local -a keep=() links
  while (($# > 0)); do
    case $1 in
      --dry-run)
        dryRun=1
        shift
        continue
        ;;
      --root) root=${2-} ;;
      --keep) keep+=("${2-}") ;;
      *) usage ;;
    esac
    shift 2 || usage
  done
  [[ -n $root ]] || usage

  if [[ -z $dryRun ]]; then
    mkdir -p -- "$root"
  fi
  shopt -s nullglob dotglob
  links=("$root"/*/*)
  for link in "${links[@]}"; do
    [[ -L $link ]] || continue
    key=${link##*/}
    if [[ $key == .*.new ]]; then
      key=${key#.}
      key=${key%.new}
    fi
    directory=${link%/*}
    key=${directory##*/}/$key
    for current in "${keep[@]}"; do
      [[ $key != "$current" ]] || continue 2
    done
    if [[ -n $dryRun ]]; then
      printf 'config-graft: would remove %s, the BASE of an entry no longer declared\n' "$link"
    else
      rm -f -- "$link" || status=1
    fi
  done
  return "$status"
}

(($# > 0)) || usage
command=$1
shift
case $command in
  record) record "$@" ;;
  sweep) sweep "$@" ;;
  *) usage ;;
esac
