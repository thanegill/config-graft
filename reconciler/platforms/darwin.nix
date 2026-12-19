# Darwin's reconciler builder over a format's (`withDarwin`), which nix-darwin and
# home-manager on Darwin build, and what it adds, each the `extendDrvArgs` of a
# builder of its own (`darwinPgrep`, `darwinDefaults`, `whileRunningRestart`).
{
  lib,
  pkgs,
  extendReconciler,
}:
let
  inherit (import ../tools.nix { inherit pkgs; }) usrBin;
in
rec {

  # Apple's `/usr/bin/pgrep` on PATH, which matches the whole basename of
  # argv[0].
  darwinPgrep = _finalAttrs: args: {
    runtimeInputs = [ (usrBin "pgrep") ] ++ args.runtimeInputs or [ ];
  };

  # Apple's `/usr/bin/defaults` on PATH, for a `cfprefsdDomain` entry's export
  # and import.
  darwinDefaults = _finalAttrs: args: {
    runtimeInputs = [ (usrBin "defaults") ] ++ args.runtimeInputs or [ ];
  };

  # `whileRunning.restart`, which only Darwin has: quit the listed apps before the
  # merge, and relaunch the ones the quit reached once the run ends, after a
  # failure too. nix-darwin passes `asUser`, the user it quits and relaunches an
  # app as. `whileRunning.restart` and `quitTimeout` default here, the entry's
  # own taking their place. Its `guardPhase` is the whole guard, the base's
  # skip half then the quit half, as Linux's is.
  whileRunningRestart =
    finalAttrs: args:
    let
      # Blank in an override, so a test can turn it off.
      userArgs = lib.optionalString (
        finalAttrs.asUser or null != null
      ) " \${asUser:+--as-user \"$asUser\"}";
    in
    {
      whileRunning = {
        restart = [ ];
        quitTimeout = 10;
      }
      // args.whileRunning or { };
      whileRunningRestart = finalAttrs.whileRunning.restart;
      inherit (finalAttrs.whileRunning) quitTimeout;
      # Both, so the apps `guardPhase` quit are relaunched however the run ends.
      exitHooks = [ "release" ] ++ args.exitHooks or [ ];
      failureHooks = [ "release" ] ++ args.failureHooks or [ ];
      preRelease = args.preRelease or "";
      postRelease = args.postRelease or "";
      readonlyAttributes = [ "whileRunningRestart" ] ++ args.readonlyAttributes or [ ];
      safetyPhases = {
        guardPhase = "leaves the entry alone while a `whileRunning.skip` process runs, and quits the `whileRunning.restart` apps first, skipping the entry when one does not exit";
        releasePhase = "relaunches the apps `guardPhase` quit, after a failure too";
      }
      // args.safetyPhases or { };
      guardPhase =
        args.guardPhase or ''
          if ((''${#whileRunningSkip[@]} > 0)); then
            skipStatus=0
            config-graft-while-running skip --entry "$target" --pgrep "$(command -v pgrep)" \
              -- "''${whileRunningSkip[@]}" || skipStatus=$?
            case $skipStatus in
              0) ;;
              1) exit 0 ;;
              *) exit "$skipStatus" ;;
            esac
          fi
          if ((''${#whileRunningRestart[@]} > 0)); then
            quitList=$(mktemp)
            tempFiles+=("$quitList")
            quitStatus=0
            config-graft-while-running quit --entry "$target"${userArgs} \
              --quit-timeout "$quitTimeout" --quit-list "$quitList" ''${dryRun:+--dry-run} \
              -- "''${whileRunningRestart[@]}" || quitStatus=$?
            case $quitStatus in
              0) ;;
              1) exit 0 ;;
              *) exit "$quitStatus" ;;
            esac
          fi
        '';
      releasePhase =
        args.releasePhase or ''
          if [[ -n ''${quitList:-} ]]; then
            config-graft-while-running relaunch --entry "$target"${userArgs} --quit-list "$quitList"
          fi
        '';
    };

  # A reconciler builder on Darwin: `builder` (a format's) with Apple's
  # `/usr/bin/pgrep` and `/usr/bin/defaults` on PATH and `whileRunning.restart`,
  # acting as `asUser` when one is given.
  withDarwin =
    builder:
    lib.foldl' (below: extendDrvArgs: extendReconciler below { inherit extendDrvArgs; }) builder [
      darwinPgrep
      darwinDefaults
      whileRunningRestart
    ];
}
