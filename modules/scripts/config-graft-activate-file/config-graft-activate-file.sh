# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# One byte-format file entry's graft: config-graft --format into --target from
# --desired, against --base (empty for none), then the keys in
# --unpruned-settings with no BASE, both with the graft flags after `--`. Exits 0
# when the target was reconciled or deliberately left alone, and config-graft's
# own status when a graft fails; the unpruned graft never runs after a failed
# main one.
#
# A missing or empty target is a first apply, written in full, unless --no-create
# (`settings = null`, which has nothing to remove, or NixOS `createIfMissing =
# false`, whose app creates the file for the next activation to merge).
#
# --base-path (NixOS) is the `basePath` an entry's start-path merge left when
# it moved to activation. It is what was last applied, so it is BASE over the
# generation's, unless it is a symlink (the unit's user owns it), and it is
# deleted once both grafts succeed, so a failed one keeps it for the retry. With
# no leftover and no BASE in the generation, --seed (one the start path never
# used) is BASE.
#
# --skip-while-active (NixOS `systemdService`, activation mode) leaves the target
# alone while that unit runs: switch-to-configuration stops a unit whose settings
# changed before activation, and boot activates before any unit starts, so a unit
# still running had no change, and merging under it would be overwritten. The
# state is read from systemctl's output, never its status: in the systemd
# initrd's chroot systemctl ignores the request, prints nothing and exits 0.
#
# --pre-graft and --post-graft, either or both, with --phases, run each graft
# through --phases, `config-graft-phases`, with the entry's hooks.
#
# --dry-run (home-manager's DRY_RUN) prints each config-graft and rm command
# instead of running it, as home-manager's `run` does.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-activate-file --format <format> --target <file> --desired <file>
         --config-graft <path> [--base <file>] [--unpruned-settings <file>]
         [--base-path <file> --seed <file>] [--no-create]
         [--skip-while-active <unit> --systemctl <path>]
         [--pre-graft <path>] [--post-graft <path>] [--phases <path>] [--dry-run]
         [-- <graft flag>...]
USAGE
  exit 2
}

info() { printf 'config-graft: %s\n' "$1"; }

format=""
target=""
desired=""
configGraft=""
base=""
unprunedSettings=""
basePath=""
seed=""
noCreate=""
skipWhileActive=""
systemctl=""
preGraft=""
postGraft=""
phases=""
dryRun=""
while (($# > 0)); do
  case $1 in
    --no-create)
      noCreate=1
      shift
      continue
      ;;
    --dry-run)
      dryRun=1
      shift
      continue
      ;;
    --)
      shift
      break
      ;;
  esac
  (($# >= 2)) || usage
  case $1 in
    --format) format=$2 ;;
    --target) target=$2 ;;
    --desired) desired=$2 ;;
    --config-graft) configGraft=$2 ;;
    --base) base=$2 ;;
    --unpruned-settings) unprunedSettings=$2 ;;
    --base-path) basePath=$2 ;;
    --seed) seed=$2 ;;
    --skip-while-active) skipWhileActive=$2 ;;
    --systemctl) systemctl=$2 ;;
    --pre-graft) preGraft=$2 ;;
    --post-graft) postGraft=$2 ;;
    --phases) phases=$2 ;;
    *) usage ;;
  esac
  shift 2
done
if [[ -z $format || -z $target || -z $desired || -z $configGraft ]]; then usage; fi
if [[ -n $basePath && -z $seed ]] || [[ -n $skipWhileActive && -z $systemctl ]]; then usage; fi
if [[ -n $preGraft$postGraft && -z $phases ]] || [[ -n $phases && -z $preGraft$postGraft ]]; then usage; fi
graft=("$configGraft")
if [[ -n $phases ]]; then
  graft=("$phases")
  if [[ -n $preGraft ]]; then graft+=(--pre-graft "$preGraft"); fi
  if [[ -n $postGraft ]]; then graft+=(--post-graft "$postGraft"); fi
  graft+=(--config-graft "$configGraft" --)
fi

run() {
  if [[ -n $dryRun ]]; then
    echo "$@"
  else
    "$@"
  fi
}

if [[ -n $skipWhileActive ]]; then
  state=$("$systemctl" is-active "$skipWhileActive.service" 2>/dev/null) || true
  case $state in
    active | activating | deactivating | reloading | refreshing)
      info "Leaving $target alone: $skipWhileActive is running and its settings did not change"
      exit 0
      ;;
  esac
fi

if [[ -n $basePath ]]; then
  if [[ -f $basePath && ! -L $basePath ]]; then
    base=$basePath
  elif [[ -z $base && -e $seed ]]; then
    base=$seed
  fi
fi

info "Reconciling managed $format file $target"
if [[ -n $noCreate && ! -s $target ]]; then
  info "Leaving $target alone: it does not exist yet or is empty"
  exit 0
fi

run "${graft[@]}" "$format" "$target" "$desired" "$base" "$@"
if [[ -n $unprunedSettings ]]; then
  run "${graft[@]}" "$format" "$target" "$unprunedSettings" --no-prune "$@"
fi
if [[ -n $basePath && $base == "$basePath" ]]; then
  run rm -f -- "$base"
  [[ -n $dryRun ]] || info "Removed $base, the BASE left from its start path"
fi
