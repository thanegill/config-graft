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
  # - `appStates` prints a line for each bundle id it is given: `running`,
  #   `stopped`, or `unknown` for one macOS does not know. It lists the running apps
  #   once, and launches none. Where no app can be seen, as over ssh, all would look
  #   stopped, so it prints `unseen` alone when loginwindow, which runs in every
  #   session at the screen, is not in the list.
  # - `checkApp` takes app `$1`, its line `$2` and the option `$3` that names it, and
  #   sets its caller's `configGraftBlocked` to why there is no telling, for any line
  #   but the first three, a missing one too. An id macOS does not know is warned
  #   about and counts as not running.
  # - `quitApp` quits app `$1` if it runs, and sets its caller's `configGraftBlocked`
  #   to why the entry must be skipped, if it must. The quit is sent only to an app
  #   that runs, since telling one that does not to quit can launch it, and under
  #   `with timeout`, since the reply waits on the app (a save sheet holds it for
  #   AppleScript's default two minutes); one deadline covers the reply and the
  #   poll, and a reply timeout (-1712) leaves the poll to decide. An app deleted or
  #   updated while it ran, or run from a disk image, may be `unknown` once it has
  #   quit. Error numbers are matched, never the text, which Darwin localizes. The app
  #   is in `quitApps` before it is asked, so that an interrupt while it replies still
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
          runAsUser() {
            if [[ -n $asUser ]]; then
              launchctl asuser "$(id -u -- "$asUser")" sudo --user="$asUser" -- "$@"
            else
              "$@"
            fi
          }
          appStates() {
            runAsUser osascript -l JavaScript - "$@" <<'JS'
          ObjC.import('AppKit')
          function run(ids) {
            const workspace = $.NSWorkspace.sharedWorkspace
            const running = ObjC.deepUnwrap(workspace.runningApplications.valueForKey('bundleIdentifier'))
              .filter(id => id)
              .map(id => id.toLowerCase())
            if (!running.includes('com.apple.loginwindow')) return 'unseen'
            return ids.map(id => {
              if (running.includes(id.toLowerCase())) return 'running'
              return workspace.URLForApplicationWithBundleIdentifier(id).isNil() ? 'unknown' : 'stopped'
            }).join('\n')
          }
          JS
          }
          checkApp() {
            configGraftBlocked=
            if [[ $2 == unknown ]]; then
              warn "$target: macOS knows no app $1, so it counts as not running: it is misspelt, not installed, or a launchd service's label ($3)"
            elif [[ $2 != running && $2 != stopped ]]; then
              configGraftBlocked="could not tell whether $1 is running"
              if [[ $2 == unseen ]]; then
                configGraftBlocked+=": no app can be seen from here, as over ssh or with nobody logged in; run the activation from a session at the screen"
              fi
            fi
          }
          quitApp() {
            local configGraftState configGraftRequest configGraftReply configGraftDeadline
            local configGraftTries=0 configGraftSeconds="$quitTimeout seconds"
            ((quitTimeout != 1)) || configGraftSeconds="1 second"
            configGraftState=$(appStates "$1") || true
            checkApp "$1" "$configGraftState" restartIfChanged
            if [[ $configGraftState == running && -n $dryRun ]]; then
              info "Would quit $1 and relaunch it after the reconcile"
            elif [[ $configGraftState == running ]]; then
              configGraftDeadline=$((SECONDS + quitTimeout))
              quitApps+=("$1")
              configGraftRequest=(-e "with timeout of $quitTimeout seconds" -e "tell application id \"$1\" to quit" -e 'end timeout')
              if configGraftReply=$(runAsUser osascript "''${configGraftRequest[@]}" 2>&1 >/dev/null) || [[ $configGraftReply == *-1712* ]]; then
                until [[ "$(appStates "$1" 2>/dev/null)" == @(stopped|unknown) ]]; do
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
            local configGraftIndex configGraftApp configGraftState configGraftStates configGraftBlocked
            if ((''${#skipIfRunning[@]} == 0)); then
              return
            fi
            mapfile -t configGraftStates < <(appStates "''${skipIfRunning[@]}")
            for configGraftIndex in "''${!skipIfRunning[@]}"; do
              configGraftApp=''${skipIfRunning[configGraftIndex]}
              configGraftState=''${configGraftStates[configGraftIndex]-}
              checkApp "$configGraftApp" "$configGraftState" skipIfRunning
              if [[ $configGraftState == running ]]; then
                configGraftBlocked="$configGraftApp is running"
              fi
              if [[ -n $configGraftBlocked ]]; then
                warn "Skipping $target: $configGraftBlocked (skipIfRunning)"
                exit 0
              fi
            done
          }
          quitListedApps() {
            local configGraftApp configGraftBlocked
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
              if [[ "$(appStates "$configGraftApp" 2>/dev/null)" != running ]]; then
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
