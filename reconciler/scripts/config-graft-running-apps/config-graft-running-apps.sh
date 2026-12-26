# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# What an entry's `skipIfRunning` and `restartIfChanged` do about running apps,
# which its reconciler calls around the merge:
#
#   skip      exits 0 while none of the processes runs, so the entry goes
#             ahead, and 1, after a warning naming it, when one does or pgrep
#             fails. Any other status (2 for a usage error) is the guard's own
#             failure, which the snippet reports as the entry's.
#   quit      asks each running app to quit, writing it to the --quit-list file
#             first, so that an interrupt while it replies still relaunches it, and
#             taking it off when the request may not reach it; exits 0 once none is
#             running, and 1, after a warning, when the entry must be skipped; any
#             other status fails the entry after the relaunch. With --dry-run it
#             only says what it would quit.
#   relaunch  relaunches each app in the --quit-list file that is no longer
#             running; a relaunch that fails is a warning, never a failure.
#
# Running is asked of AppleScript by bundle id, which never launches the app;
# osascript exits 0 whether it prints `true` or `false`, so its output is what is
# compared, stdout alone, so a warning on stderr cannot turn `true` into anything
# else. An app that is not installed fails the question with -1728, which counts
# as not running; any other failure is shown and blocks the entry. Error numbers
# are matched, never the text, which Darwin localizes. The quit is sent only after
# a `true`, since telling an app that is not running to quit can launch it, and
# under `with timeout`, since the reply waits on the app (a save sheet holds it
# for AppleScript's default two minutes); one deadline covers the reply and the
# poll, and a reply timeout (-1712) leaves the poll to decide. `open` on a
# running app sends it a reopen event, which can open a window, so only an app
# that is no longer running is relaunched. Nothing is ever force-killed.
#
# --as-user runs osascript and open as that user, nix-darwin's way of acting as
# `system.primaryUser` from root's activation.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-running-apps skip --entry <entry> --pgrep <path>
         [--name-limit <n>] -- <process>...
       config-graft-running-apps quit --entry <entry> --quit-list <file>
         --quit-timeout <s> [--as-user <user>] [--dry-run] -- <bundle-id>...
       config-graft-running-apps relaunch --entry <entry> --quit-list <file>
         [--as-user <user>]
USAGE
  exit 2
}

OSASCRIPT=${CONFIG_GRAFT_OSASCRIPT:-/usr/bin/osascript}
OPEN=${CONFIG_GRAFT_OPEN:-/usr/bin/open}
LAUNCHCTL=${CONFIG_GRAFT_LAUNCHCTL:-/bin/launchctl}
SUDO=${CONFIG_GRAFT_SUDO:-/usr/bin/sudo}
ID=${CONFIG_GRAFT_ID:-/usr/bin/id}
SLEEP=${CONFIG_GRAFT_SLEEP:-sleep}

info() { printf 'config-graft: %s\n' "$1"; }
warn() { printf 'config-graft: warning: %s\n' "$1" >&2; }

(($# > 0)) || usage
command=$1
shift
entry=""
pgrep=""
nameLimit=""
quitList=""
quitTimeout=""
user=""
dryRun=""
while (($# > 0)); do
  case $1 in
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
    --entry) entry=$2 ;;
    --pgrep) pgrep=$2 ;;
    --name-limit) nameLimit=$2 ;;
    --quit-list) quitList=$2 ;;
    --quit-timeout) quitTimeout=$2 ;;
    --as-user) user=$2 ;;
    *) usage ;;
  esac
  shift 2
done
[[ -n $entry ]] || usage

asUser() {
  if [[ -n $user ]]; then
    "$LAUNCHCTL" asuser "$("$ID" -u -- "$user")" "$SUDO" --user="$user" -- "$@"
  else
    "$@"
  fi
}

isRunning() { asUser "$OSASCRIPT" -e "application id \"$1\" is running"; }

# The ERE `pgrep -x` matches a process name by, in `_pattern`: the name cut to
# --name-limit bytes when given (Linux's pgrep matches the kernel's 15-byte comm,
# Darwin's the whole basename of argv[0]), with each character `lib.escapeRegex`
# escapes backslashed. Built byte by byte in the C locale, so a cut can split a
# character as the kernel's does; the locale is local to the function, so pgrep
# runs in the caller's. Built in place, not printed, so a trailing newline
# survives.
pattern() {
  local LC_ALL=C name=$1 char k
  if [[ -n $nameLimit ]]; then name=${name:0:nameLimit}; fi
  _pattern=""
  for ((k = 0; k < ${#name}; k++)); do
    char=${name:k:1}
    case $char in
      \\ | '[' | '{' | '(' | ')' | '^' | '$' | '?' | '*' | '+' | '|' | '.') _pattern+="\\$char" ;;
      *) _pattern+=$char ;;
    esac
  done
}

# pgrep exits 1 when nothing matches; a match (0) or a failure (2, 3) skips the
# entry. Its stderr is dropped, since procps warns on every miss for an escaped
# pattern over 15 bytes; a real failure still shows in its status.
skip() {
  if [[ -z $pgrep ]] || (($# == 0)); then usage; fi
  local name status
  for name in "$@"; do
    pattern "$name"
    status=0
    "$pgrep" -x -- "$_pattern" >/dev/null 2>&1 || status=$?
    if ((status == 0)); then
      warn "Skipping $entry: $name is running (skipIfRunning)"
      exit 1
    elif ((status != 1)); then
      warn "Skipping $entry: pgrep exited $status looking for $name (skipIfRunning)"
      exit 1
    fi
  done
}

quit() {
  if [[ -z $quitList || -z $quitTimeout ]] || (($# == 0)); then usage; fi
  local id answer request reply deadline tries blocked="" errors seconds="$quitTimeout seconds"
  ((quitTimeout != 1)) || seconds="1 second"
  errors=$(mktemp)
  for id in "$@"; do
    if ! answer=$(isRunning "$id" 2>"$errors"); then
      if [[ "$(<"$errors")" == *"(-1728)"* ]]; then answer=false; else answer=""; fi
    fi
    if [[ $answer != true && $answer != false ]]; then
      cat "$errors" >&2
      blocked="could not tell whether $id is running"
    elif [[ $answer == false ]]; then
      continue
    elif [[ -n $dryRun ]]; then
      info "Would quit $id and relaunch it after the reconcile"
      continue
    else
      deadline=$((SECONDS + quitTimeout))
      printf '%s\n' "$id" >>"$quitList"
      request=(-e "with timeout of $quitTimeout seconds" -e "tell application id \"$id\" to quit" -e 'end timeout')
      if ! reply=$(asUser "$OSASCRIPT" "${request[@]}" 2>&1 >/dev/null) && [[ $reply != *-1712* ]]; then
        if [[ $reply == *-1743* || $reply == *-1744* ]]; then
          sed -i '$d' "$quitList"
          blocked="not allowed to ask $id to quit; allow it under Privacy & Security > Automation"
        else
          blocked="asking $id to quit failed: $reply"
        fi
      else
        tries=0
        until [[ "$(isRunning "$id" 2>/dev/null)" == false ]]; do
          if ((++tries > quitTimeout * 2 || SECONDS > deadline)); then
            blocked="$id did not quit within $seconds"
            break
          fi
          "$SLEEP" 0.5
        done
      fi
    fi
    [[ -z $blocked ]] || break
  done
  rm -f "$errors"
  if [[ -n $blocked ]]; then
    warn "Skipping $entry: $blocked (restartIfChanged)"
    exit 1
  fi
}

relaunch() {
  [[ -n $quitList ]] || usage
  local id ids=()
  [[ -e $quitList ]] && mapfile -t ids <"$quitList"
  for id in "${ids[@]}"; do
    if [[ "$(isRunning "$id" 2>/dev/null)" != true ]]; then
      asUser "$OPEN" -g -b "$id" || warn "Could not relaunch $id after $entry (restartIfChanged)"
    fi
  done
}

case $command in
  skip) skip "$@" ;;
  quit) quit "$@" ;;
  relaunch) relaunch "$@" ;;
  *) usage ;;
esac
