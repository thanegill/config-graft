# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# One start-path entry's merge (NixOS `systemdService` with `mode = "startPath"`),
# an `ExecStartPre=` line of its unit's drop-in, so it runs as the unit's user with
# the app stopped. DESIRED is the unit's credential --credential. BASE is
# --base-path, which is replaced with DESIRED only once both grafts succeed, so a
# failed start retries against the old one. With no --base-path, BASE is the
# credential `<credential>-seed` unless it reads `none`: the BASE activation kept in
# the previous generation, for an entry that has just entered the start path.
# --unpruned-settings is grafted second, with --no-prune and no BASE, and never
# reaches --base-path. Both grafts take the flags after `--`.
#
# A missing or empty target is left alone with --no-create (`settings = null`,
# which has nothing to remove, or `createIfMissing = false`, whose app creates it
# for the next start to merge); otherwise it is a first apply. Files are created
# private (umask 077): BASE always, and the target when the merge creates it.
#
# --pre-graft and --post-graft, either or both, with --phases, run each graft
# through --phases, `config-graft-phases`, with the entry's hooks.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-start-path --format <format> --target <file> --base-path <file>
         --credential <id> --config-graft <path> [--unpruned-settings <file>]
         [--pre-graft <path>] [--post-graft <path>] [--phases <path>] [--no-create]
         [-- <graft flag>...]
USAGE
  exit 2
}

info() { printf 'config-graft: %s\n' "$1"; }

format=""
target=""
basePath=""
credential=""
configGraft=""
unprunedSettings=""
preGraft=""
postGraft=""
phases=""
noCreate=""
while (($# > 0)); do
  case $1 in
    --no-create)
      noCreate=1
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
    --base-path) basePath=$2 ;;
    --credential) credential=$2 ;;
    --config-graft) configGraft=$2 ;;
    --unpruned-settings) unprunedSettings=$2 ;;
    --pre-graft) preGraft=$2 ;;
    --post-graft) postGraft=$2 ;;
    --phases) phases=$2 ;;
    *) usage ;;
  esac
  shift 2
done
if [[ -z $format || -z $target || -z $basePath || -z $credential || -z $configGraft ]]; then usage; fi
if [[ -n $preGraft$postGraft && -z $phases ]] || [[ -n $phases && -z $preGraft$postGraft ]]; then usage; fi
if [[ -z ${CREDENTIALS_DIRECTORY:-} ]]; then
  echo "config-graft-start-path: CREDENTIALS_DIRECTORY is not set; it runs as its unit's ExecStartPre" >&2
  exit 2
fi

umask 077
desired=$CREDENTIALS_DIRECTORY/$credential
seed=$CREDENTIALS_DIRECTORY/$credential-seed

info "Reconciling $target"
if [[ -n $noCreate && ! -s $target ]]; then
  info "Leaving $target alone: it does not exist yet or is empty"
  exit 0
fi

base=""
if [[ -e $basePath ]]; then
  base=$basePath
elif [[ -s $seed && "$(head -c 5 -- "$seed")" != none ]]; then
  base=$seed
  info "$target has no BASE yet; using what activation applied last"
fi

graft=("$configGraft")
if [[ -n $phases ]]; then
  graft=("$phases")
  if [[ -n $preGraft ]]; then graft+=(--pre-graft "$preGraft"); fi
  if [[ -n $postGraft ]]; then graft+=(--post-graft "$postGraft"); fi
  graft+=(--config-graft "$configGraft" --)
fi
"${graft[@]}" "$format" "$target" "$desired" "$base" "$@"
if [[ -n $unprunedSettings ]]; then
  "${graft[@]}" "$format" "$target" "$unprunedSettings" --no-prune "$@"
fi

tmp=$(mktemp "$basePath.XXXXXX")
trap 'rm -f -- "$tmp"' EXIT
cat -- "$desired" >"$tmp"
mv -fT -- "$tmp" "$basePath"
