# Linux's reconciler builder over a format's (`withLinux`), which NixOS and
# home-manager on Linux build, and what it adds (`procpsPgrep`, its
# `extendDrvArgs`).
{ pkgs, extendReconciler }:
rec {

  # procps' pgrep on PATH, which matches the kernel's 15-byte command name, so
  # the guard cuts each name to that (`pgrepNameLimit`, blank in an override to
  # turn it off) before matching.
  procpsPgrep = _finalAttrs: args: {
    runtimeInputs = [ pkgs.procps ] ++ args.runtimeInputs or [ ];
    pgrepNameLimit = args.pgrepNameLimit or "15";
    guardPhase =
      args.guardPhase or ''
        if ((''${#whileRunningSkip[@]} > 0)); then
          skipStatus=0
          config-graft-while-running skip --entry "$target" --pgrep "$(command -v pgrep)" \
            ''${pgrepNameLimit:+--name-limit "$pgrepNameLimit"} -- "''${whileRunningSkip[@]}" || skipStatus=$?
          case $skipStatus in
            0) ;;
            1) exit 0 ;;
            *) exit "$skipStatus" ;;
          esac
        fi
      '';
  };

  # A reconciler builder on Linux: `builder` (a format's) with `procpsPgrep`.
  withLinux = builder: extendReconciler builder { extendDrvArgs = procpsPgrep; };
}
