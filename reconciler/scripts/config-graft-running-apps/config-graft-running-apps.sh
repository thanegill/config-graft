# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# What an entry's `skipIfRunning` and `restartIfChanged` do about running apps,
# which its reconciler calls around the merge:
#
#   skip      exits 0 while none of the apps runs, so the entry goes ahead, and
#             1, after a warning naming it, when one does or there is no telling.
#             Any other status (2 for a usage error) is the script's own failure,
#             which the reconciler reports as the entry's. The apps are bundle
#             ids, or with --pgrep process names.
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
# else. An id macOS does not know fails the question with -1728, which is warned
# about and counts as not running; any other failure is shown and blocks the
# entry. Error numbers are matched, never the text, which Darwin localizes. An
# answer of not running counts only where apps can be seen at all, or an ssh
# session would find none: loginwindow, which runs in every session at the screen,
# must then be running. The quit is sent only after a `true`, since telling an app
# that is not running to quit can launch it, and under `with timeout`, since the
# reply waits on the app (a save sheet holds it for AppleScript's default two
# minutes); one deadline covers the reply and the poll, and a reply timeout (-1712)
# leaves the poll to decide. `open` on a running app sends it a reopen event, which
# can open a window, so only an app that is no longer running is relaunched.
# Nothing is ever force-killed.
#
# --as-user runs osascript and open as that user, nix-darwin's way of acting as
# `system.primaryUser` from root's activation.

usage() {
  cat >&2 <<'USAGE'
usage: config-graft-running-apps skip --entry <entry> [--as-user <user>]
         -- <bundle-id>...
       config-graft-running-apps skip --entry <entry> --pgrep <path>
         --name-limit <n> -- <process>...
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

# Sets `running` to whether app $1 of option $2 runs: `true`, `false`, or empty,
# after showing any error, when there is no telling.
seesApps=""
askRunning() {
  local errors error
  errors=$(mktemp)
  running=$(isRunning "$1" 2>"$errors") || true
  error=$(<"$errors")
  rm -f "$errors"
  if [[ $running == true ]]; then return; fi
  if [[ $running != false && $error != *"(-1728)"* ]]; then
    running=""
    printf '%s\n' "$error" >&2
    return
  fi
  if [[ -z $seesApps && "$(isRunning com.apple.loginwindow 2>/dev/null)" != true ]]; then
    running=""
    warn "No app can be seen from here; run the activation from a session at the screen, not over ssh"
    return
  fi
  seesApps=1
  if [[ $running != false ]]; then
    running=false
    warn "$entry: macOS knows no app $1, so it counts as not running: it is misspelt, not installed, or a launchd service's label ($2)"
  fi
}

# The ERE `pgrep -x` matches a process name by, in `_pattern`: the name cut to
# --name-limit bytes (pgrep on Linux matches the kernel's 15-byte comm), with each
# character `lib.escapeRegex` escapes backslashed. Built byte by byte in the C
# locale, so a cut can split a character as the kernel's does; the locale is local
# to the function, so pgrep runs in the caller's. Built in place, not printed, so a
# trailing newline survives.
pattern() {
  local LC_ALL=C name=$1 char k
  name=${name:0:nameLimit}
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
  if [[ -n $pgrep && -z $nameLimit ]] || (($# == 0)); then usage; fi
  local name status running
  for name in "$@"; do
    if [[ -n $pgrep ]]; then
      pattern "$name"
      status=0
      "$pgrep" -x -- "$_pattern" >/dev/null 2>&1 || status=$?
      case $status in
        0) running=true ;;
        1) running=false ;;
        *) running="" ;;
      esac
    else
      askRunning "$name" skipIfRunning
    fi
    if [[ $running == true ]]; then
      warn "Skipping $entry: $name is running (skipIfRunning)"
      exit 1
    elif [[ -z $running ]]; then
      warn "Skipping $entry: could not tell whether $name is running${status:+: pgrep exited $status} (skipIfRunning)"
      exit 1
    fi
  done
}

quit() {
  if [[ -z $quitList || -z $quitTimeout ]] || (($# == 0)); then usage; fi
  local id running request reply deadline tries blocked="" seconds="$quitTimeout seconds"
  ((quitTimeout != 1)) || seconds="1 second"
  for id in "$@"; do
    askRunning "$id" restartIfChanged
    if [[ -z $running ]]; then
      blocked="could not tell whether $id is running"
    elif [[ $running == false ]]; then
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
