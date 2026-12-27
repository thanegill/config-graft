# Linux's reconciler builder over a format's (`withLinux`), which NixOS and
# home-manager on Linux build, and what it adds (`runningProcesses`, its
# `extendDrvArgs`).
{ extendReconciler }:
rec {

  # `skipIfRunning`: skip the entry while a listed process runs, or when there is no
  # telling, which is when no process can be read: the run's own is always there.
  #
  # `skipWhileRunning` is the phase, whose variables are named as Darwin's are.
  # `isRunning` looks for a name (`$1`) among the processes' (`$2`). It cuts it to the
  # 15 bytes the kernel keeps of one, in the C locale, so that a cut can split a
  # character as the kernel's does.
  runningProcesses =
    _finalAttrs: args:
    {
      procDirectory = "/proc";
      guardPhase = "skipWhileRunning\n";
    }
    // args
    // {
      passthru = args.passthru or { } // {
        functions = ''
          isRunning() {
            local LC_ALL=C
            [[ $'\n'$2$'\n' == *$'\n'"''${1:0:15}"$'\n'* ]]
          }
          skipWhileRunning() {
            local configGraftApp configGraftProcesses
            if ((''${#skipIfRunning[@]} == 0)); then
              return
            fi
            # A process that ends meanwhile makes `cat` fail; the other names still count.
            configGraftProcesses=$(cat -- "$procDirectory"/[0-9]*/comm 2>/dev/null) || true
            if [[ -z $configGraftProcesses ]]; then
              warn "Skipping $target: could not tell what is running (skipIfRunning)"
              exit 0
            fi
            for configGraftApp in "''${skipIfRunning[@]}"; do
              if isRunning "$configGraftApp" "$configGraftProcesses"; then
                warn "Skipping $target: $configGraftApp is running (skipIfRunning)"
                exit 0
              fi
            done
          }
        ''
        + args.passthru.functions or "";
      };
    };

  # A reconciler builder on Linux: `builder` (a format's) with `runningProcesses`.
  withLinux = builder: extendReconciler builder { extendDrvArgs = runningProcesses; };
}
