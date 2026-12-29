# Darwin's reconciler builder over a format's (`withDarwin`), which nix-darwin and
# home-manager on Darwin build, and what it adds (`runningApps`, its
# `extendDrvArgs`).
{
  lib,
  pkgs,
  extendReconciler,
}:
rec {

  # Apple's tools on PATH, which nixpkgs has no package for, and `skipIfRunning` and
  # `restartIfChanged` by bundle id, asking, quitting and relaunching as `asUser`,
  # the user nix-darwin gives.
  #
  # - `guardPhase` skips the entry while an app in `skipIfRunning` runs, or when
  #   there is no telling.
  # - `quitPhase`, when the merge would change something, quits the apps in
  #   `restartIfChanged` before it. An app saves as it quits, and one may have quit
  #   by itself since, so what the run has read of the target by then (a domain's
  #   export) is read again; BASE is the link's, which no app writes. When the merge
  #   would change nothing, no app is quit and nothing is grafted either, since an
  #   app still running may have saved since the check. A merge that cannot succeed
  #   fails the entry with no app quit.
  # - `releasePhase` relaunches the ones the quit reached, once the run ends, after
  #   a failure too. `open` on a running app sends it a reopen event, which can open
  #   a window, so only an app that is no longer running is relaunched.
  #
  # Each is one function. Its variables are named `configGraft...`, since the EXIT
  # trap of a run that ends inside a function sees that one's locals, which would
  # stand in `releasePhase` for a user's attributes of the same name. The others:
  #
  # - `askRunning` sets its caller's `configGraftRunning` to whether app `$1` of
  #   option `$2` runs: `true`, `false`, or empty, after showing any error, when
  #   there is no telling. It asks AppleScript by bundle id, which never launches
  #   the app. osascript exits 0 whether it prints `true` or `false`, so its output
  #   is compared, stdout alone, so a warning on stderr cannot turn `true` into
  #   anything else. An id macOS does not know fails the question with -1728, which
  #   is warned about and counts as not running. Error numbers are matched, never
  #   the text, which Darwin localizes. An answer of not running counts only where
  #   apps can be seen at all, or an ssh session would find none: loginwindow, which
  #   runs in every session at the screen, must then be running, which is asked once
  #   a run (`configGraftSeesApps`).
  # - `quitApp` quits app `$1` if it runs, and sets its caller's `configGraftBlocked`
  #   to why the entry must be skipped, if it must. The quit is sent only after a
  #   `true`, since telling an app that is not running to quit can launch it, and
  #   under `with timeout`, since the reply waits on the app (a save sheet holds it
  #   for AppleScript's default two minutes); one deadline covers the reply and the
  #   poll, and a reply timeout (-1712) leaves the poll to decide. The app is in
  #   `quitApps` before it is asked, so that an interrupt while it replies still
  #   relaunches it, and off it again when the request never reached it (-1743 and
  #   -1744, the Automation permission). Nothing is ever force-killed.
  runningApps =
    finalAttrs: args:
    {
      asUser = null;
      restartIfChanged = [ ];
      quitTimeout = 10;
      guardPhase = "skipWhileRunning\n";
      quitPhase = lib.optionalString (finalAttrs.restartIfChanged != [ ]) "quitListedApps\n";
      releasePhase = lib.optionalString (finalAttrs.restartIfChanged != [ ]) "relaunchApps\n";
    }
    // args
    // {
      runtimeInputs =
        map (tool: pkgs.writeShellScriptBin (baseNameOf tool) ''exec ${tool} "$@"'') [
          "/usr/bin/defaults"
          "/usr/bin/osascript"
          "/usr/bin/open"
          "/bin/launchctl"
          "/usr/bin/sudo"
        ]
        ++ args.runtimeInputs or [ ];
      readonlyAttributes = [ "restartIfChanged" ] ++ args.readonlyAttributes or [ ];
      passthru = args.passthru or { } // {
        functions = ''
          quitApps=()
          configGraftSeesApps=
          runAsUser() {
            if [[ -n $asUser ]]; then
              launchctl asuser "$(id -u -- "$asUser")" sudo --user="$asUser" -- "$@"
            else
              "$@"
            fi
          }
          isRunning() { runAsUser osascript -e "application id \"$1\" is running"; }
          askRunning() {
            local configGraftErrorsFile configGraftError
            configGraftErrorsFile=$(mktemp)
            tempFiles+=("$configGraftErrorsFile")
            configGraftRunning=$(isRunning "$1" 2>"$configGraftErrorsFile") || true
            configGraftError=$(<"$configGraftErrorsFile")
            if [[ $configGraftRunning == true ]]; then
              return
            fi
            if [[ $configGraftRunning != false && $configGraftError != *"(-1728)"* ]]; then
              configGraftRunning=
              printf '%s\n' "$configGraftError" >&2
              return
            fi
            if [[ -z $configGraftSeesApps && "$(isRunning com.apple.loginwindow 2>/dev/null)" != true ]]; then
              configGraftRunning=
              warn "No app can be seen from here; run the activation from a session at the screen, not over ssh"
              return
            fi
            configGraftSeesApps=1
            if [[ $configGraftRunning != false ]]; then
              configGraftRunning=false
              warn "$target: macOS knows no app $1, so it counts as not running: it is misspelt, not installed, or a launchd service's label ($2)"
            fi
          }
          quitApp() {
            local configGraftRequest configGraftReply configGraftDeadline
            local configGraftTries=0 configGraftSeconds="$quitTimeout seconds"
            ((quitTimeout != 1)) || configGraftSeconds="1 second"
            configGraftBlocked=
            askRunning "$1" restartIfChanged
            if [[ -z $configGraftRunning ]]; then
              configGraftBlocked="could not tell whether $1 is running"
            elif [[ $configGraftRunning == true && -n $dryRun ]]; then
              info "Would quit $1 and relaunch it after the reconcile"
            elif [[ $configGraftRunning == true ]]; then
              configGraftDeadline=$((SECONDS + quitTimeout))
              quitApps+=("$1")
              configGraftRequest=(-e "with timeout of $quitTimeout seconds" -e "tell application id \"$1\" to quit" -e 'end timeout')
              if configGraftReply=$(runAsUser osascript "''${configGraftRequest[@]}" 2>&1 >/dev/null) || [[ $configGraftReply == *-1712* ]]; then
                until [[ "$(isRunning "$1" 2>/dev/null)" == false ]]; do
                  if ((++configGraftTries > quitTimeout * 2 || SECONDS > configGraftDeadline)); then
                    configGraftBlocked="$1 did not quit within $configGraftSeconds"
                    break
                  fi
                  sleep 0.5
                done
              elif [[ $configGraftReply == *-1743* || $configGraftReply == *-1744* ]]; then
                unset 'quitApps[-1]'
                configGraftBlocked="not allowed to ask $1 to quit; allow it under Privacy & Security > Automation"
              else
                configGraftBlocked="asking $1 to quit failed: $configGraftReply"
              fi
            fi
          }
          skipWhileRunning() {
            local configGraftApp configGraftRunning
            for configGraftApp in "''${skipIfRunning[@]}"; do
              askRunning "$configGraftApp" skipIfRunning
              if [[ $configGraftRunning == true ]]; then
                warn "Skipping $target: $configGraftApp is running (skipIfRunning)"
                exit 0
              elif [[ -z $configGraftRunning ]]; then
                warn "Skipping $target: could not tell whether $configGraftApp is running (skipIfRunning)"
                exit 0
              fi
            done
          }
          quitListedApps() {
            local configGraftApp configGraftRunning configGraftBlocked
            checkStatus=0
            detectChange
            if ((checkStatus != 0 && checkStatus != 3)); then
              printf '%s\n' "$checkErrors" >&2
              warn "Leaving $target alone, and quitting no app: config-graft cannot merge it"
              exit "$checkStatus"
            fi
            if [[ -n $changed ]]; then
              for configGraftApp in "''${restartIfChanged[@]}"; do
                quitApp "$configGraftApp"
                if [[ -n $configGraftBlocked ]]; then
                  warn "Skipping $target: $configGraftBlocked (restartIfChanged)"
                  exit 0
                fi
              done
              readTarget
            fi
          }
          relaunchApps() {
            local configGraftApp
            for configGraftApp in "''${quitApps[@]}"; do
              if [[ "$(isRunning "$configGraftApp" 2>/dev/null)" != true ]]; then
                runAsUser open -g -b "$configGraftApp" || warn "Could not relaunch $configGraftApp after $target (restartIfChanged)"
              fi
            done
          }
        ''
        + args.passthru.functions or "";
      };
    };

  # A reconciler builder on Darwin: `builder` (a format's) with `runningApps`.
  withDarwin = builder: extendReconciler builder { extendDrvArgs = runningApps; };
}
