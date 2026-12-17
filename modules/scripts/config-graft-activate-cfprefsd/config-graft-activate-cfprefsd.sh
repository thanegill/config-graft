# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# One `cfprefsdDomain` entry's round trip: export the live domain through
# cfprefsd (not the on-disk file, which may be staler than cfprefsd's cache),
# graft --desired into it with --base as BASE, and import the result.
# Exits 0 when the domain was reconciled or left alone with a warning, and 1 when
# the graft or the import failed, which the activation counts as the entry's
# failure.
#
# A domain that does not exist yet exports as an empty dictionary with status 0,
# so a failed or empty export is never a first run: grafting onto nothing and
# importing the result would replace every key the domain holds with the managed
# ones alone (issue #59). For the same reason --no-create (`settings = null`)
# asks first whether the domain exists, since importing an empty export would
# create it. The graft writes binary whatever the entry's `binary`: XML would
# drop the XML-illegal bytes and sub-second dates both `defaults` ends carry. A
# failed graft never reaches the import, which would rewrite the domain from a
# stale export.
#
# --dry-run (home-manager's DRY_RUN) still exports, then prints the graft and
# the import instead of running them, as home-manager's `run` does.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-activate-cfprefsd --domain <domain> --desired <plist>
         --config-graft <path> [--base <plist>] [--no-create] [--dry-run]
         [-- <graft flag>...]
USAGE
  exit 2
}

DEFAULTS=${CONFIG_GRAFT_DEFAULTS:-/usr/bin/defaults}

info() { printf 'config-graft: %s\n' "$1"; }
warn() { printf 'config-graft: warning: %s\n' "$1" >&2; }

domain=""
desired=""
configGraft=""
base=""
noCreate=""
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
    --domain) domain=$2 ;;
    --desired) desired=$2 ;;
    --config-graft) configGraft=$2 ;;
    --base) base=$2 ;;
    *) usage ;;
  esac
  shift 2
done
if [[ -z $domain || -z $desired || -z $configGraft ]]; then usage; fi

run() {
  if [[ -n $dryRun ]]; then
    echo "$@"
  else
    "$@"
  fi
}

info "Reconciling managed plist domain $domain"
if [[ -n $noCreate ]] && ! "$DEFAULTS" read "$domain" >/dev/null 2>&1; then
  info "Leaving plist domain $domain alone: it does not exist"
  exit 0
fi

live=$(mktemp)
trap 'rm -f "$live"' EXIT
if ! "$DEFAULTS" export "$domain" "$live"; then
  warn "Skipping plist domain $domain: defaults export failed, so it was left untouched"
elif [[ ! -s $live ]]; then
  warn "Skipping plist domain $domain: defaults export wrote nothing, so it was left untouched"
elif ! run "$configGraft" plist "$live" "$desired" "$base" --plist-format binary "$@"; then
  warn "Skipping plist domain $domain: config-graft failed, so it was left untouched"
  exit 1
elif ! run "$DEFAULTS" import "$domain" "$live"; then
  exit 1
fi
