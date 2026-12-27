# Linux's reconciler builder over a format's (`withLinux`), which NixOS and
# home-manager on Linux build, and what it adds (`procpsPgrep`, its
# `extendDrvArgs`).
{ pkgs, extendReconciler }:
rec {

  # procps' pgrep on PATH, which matches the kernel's 15-byte command name, so
  # the guard cuts each name to that before matching.
  procpsPgrep =
    _finalAttrs: args:
    {
      pgrepNameLimit = "15";
    }
    // args
    // {
      runtimeInputs = [ pkgs.procps ] ++ args.runtimeInputs or [ ];
    };

  # A reconciler builder on Linux: `builder` (a format's) with `procpsPgrep`.
  withLinux = builder: extendReconciler builder { extendDrvArgs = procpsPgrep; };
}
