# The activation renderers: each turns one plan into the shell its platform runs
# during activation, inside the `whileRunning` guards.
let
  # A packaged script, as a module builds it: with the platform's own `pkgs` and
  # no suite, which this flake's checks run.
  scriptExe =
    pkgs: name:
    pkgs.lib.getExe
      (import ../scripts {
        inherit pkgs;
        runSpecs = false;
      }).${name};

  whileRunningExe = pkgs: scriptExe pkgs "config-graft-while-running";

  # Wraps an entry's reconcile `body` in `config-graft-while-running quit`, which
  # asks the running apps in `ids` to quit, and `relaunch`, which brings back each
  # one the request reached. `user` is who they run as (null for home-manager),
  # and `dryRun` whether to hand the guard home-manager's `DRY_RUN`
  # (`honourDryRun`): the system script's `run` shim would still reconcile, so
  # honouring it there would graft with the app up.
  #
  # The body runs in a subshell with errexit on, so it stops at its first failure
  # and its status can be taken: home-manager's own errexit is lifted around the
  # subshell, or the failure would end the activation before the relaunch. A failed
  # reconcile still relaunches, then fails with `false`, which stops home-manager
  # and trips the system script's ERR trap; so does a quit that fails other than by
  # blocking the entry (exit 1), after the relaunch.
  guardRestart =
    {
      lib,
      pkgs,
      ids,
      quitTimeout,
      entry,
      user,
      dryRun,
      body,
    }:
    let
      whileRunning = whileRunningExe pkgs;
      asUser = lib.optionals (user != null) [
        "--as-user"
        user
      ];
      common = [
        "--entry"
        entry
      ]
      ++ asUser;
    in
    if ids == [ ] then
      body
    else
      ''
        _quitList=$(mktemp)
        _graftStatus=0
        _quitStatus=0
        ${whileRunning} quit ${
          lib.escapeShellArgs (
            common
            ++ [
              "--quit-timeout"
              (toString quitTimeout)
            ]
          )
        } --quit-list "$_quitList"${lib.optionalString dryRun " \${DRY_RUN+--dry-run}"} -- ${lib.escapeShellArgs ids} || _quitStatus=$?
        if (( _quitStatus == 0 )); then
          _errexit=""
          if [[ $- == *e* ]]; then _errexit=1; set +e; fi
          (
            set -e
        ${body}
          )
          _graftStatus=$?
          if [[ -n "$_errexit" ]]; then set -e; fi
        elif (( _quitStatus != 1 )); then
          _graftStatus=$_quitStatus
        fi
        ${whileRunning} relaunch ${lib.escapeShellArgs common} --quit-list "$_quitList"
        rm -f "$_quitList"
        if (( _graftStatus != 0 )); then false; fi
      '';

  # Wraps an entry's reconcile `body` so it runs only while none of the processes in
  # `names` runs (`config-graft-while-running skip`, which warns when one does and
  # exits 1, a skip; any other failure is the guard's own, and fails the entry).
  # macOS's pgrep matches the untruncated basename of argv[0], while Linux's
  # matches the 15-byte kernel comm, hence the cut there; `commands.pgrep`
  # replaces pgrep for tests. An empty `names` adds no guard.
  guardRunning =
    {
      lib,
      pkgs,
      names,
      entry,
      commands,
      body,
    }:
    let
      isDarwin = pkgs.stdenv.hostPlatform.isDarwin;
      pgrep = commands.pgrep or (if isDarwin then "/usr/bin/pgrep" else lib.getExe' pkgs.procps "pgrep");
    in
    if names == [ ] then
      body
    else
      ''
        _skipStatus=0
        ${whileRunningExe pkgs} skip ${
          lib.escapeShellArgs (
            [
              "--entry"
              entry
              "--pgrep"
              pgrep
            ]
            ++ lib.optionals (!isDarwin) [
              "--name-limit"
              "15"
            ]
          )
        } -- ${lib.escapeShellArgs names} || _skipStatus=$?
        if (( _skipStatus == 0 )); then
        ${body}
        elif (( _skipStatus != 1 )); then
          false
        fi
      '';
in
{
  # The per-entry reconcile snippet of a `planFileEntry` plan, shared by every
  # platform: a call to `config-graft-activate-file` or
  # `config-graft-activate-cfprefsd` inside the `whileRunning` guards. The caller
  # sets `_prev` (the path BASE is kept at) beforehand; the plan carries the
  # resolved `target`, the `domain` as `defaults` addresses it on that platform,
  # and on NixOS `leftoverBase` and `seed`. `commands.pgrep` replaces the pgrep
  # the guard runs, for tests that run it against stubs; the modules never pass
  # it. `restartUser` is who `whileRunning.restart` quits and relaunches apps as:
  # null (home-manager) runs them as the activating user, a name (the system
  # modules) goes through `launchctl asuser` and `sudo --user`. `honourDryRun`
  # (home-manager alone) hands its `DRY_RUN` to the scripts, which cannot see
  # home-manager's `run`; the system script never honours it, since its `run`
  # shim would still reconcile. `systemctl` (NixOS) tells whether an
  # activation-mode `systemdService` entry's unit runs.
  #
  # Shell vars are `_`-prefixed because home-manager runs this inline in its
  # activation shell, shared with every other module's activation code, so bare
  # names like `prev`/`target`/`domain` could clobber or be clobbered by another
  # module's variables. (The system side runs its own script, where it's harmless.)
  mkEntryReconcileScript =
    {
      lib,
      pkgs,
      plan,
      commands ? { },
      restartUser ? null,
      honourDryRun ? false,
      systemctl ? null,
    }:
    let
      inherit (plan) removing unpruned;
      leftoverBase = plan.leftoverBase or null;
      isDomain = plan.kind == "domain";
      entry = if isDomain then plan.domain else plan.target;

      graftFlags = flags: lib.optionalString (flags != [ ]) " -- ${lib.escapeShellArgs flags}";
      dryRunFlag = lib.optionalString honourDryRun " \${DRY_RUN+--dry-run}";

      # The round trip is `config-graft-activate-cfprefsd`'s, which exits 1 when the
      # graft or the import fails: a plain command here, so home-manager's errexit
      # and the system script's ERR trap both see it.
      domainScript = ''
        ${scriptExe pkgs "config-graft-activate-cfprefsd"} ${
          lib.escapeShellArgs (
            [
              "--domain"
              plan.domain
              "--desired"
              "${plan.desired}"
              "--config-graft"
              plan.exe
            ]
            ++ lib.optional removing "--no-create"
          )
        } --base "$_prev"${dryRunFlag}${graftFlags plan.domainFlags}
      '';

      # The graft is `config-graft-activate-file`'s: a missing or empty target,
      # `createIfMissing`, `unprunedSettings`, and on NixOS the BASE a start-path
      # merge left (or a seed) and the unit that, while it runs, leaves an
      # activation-mode entry alone.
      fileScript =
        assert lib.assertMsg (
          plan.unit == null || systemctl != null
        ) "an entry tied to a systemd unit needs `systemctl`";
        ''
          ${scriptExe pkgs "config-graft-activate-file"} ${
            lib.escapeShellArgs (
              [
                "--format"
                plan.format.name
                "--target"
                plan.target
                "--desired"
                "${plan.desired}"
                "--config-graft"
                plan.exe
              ]
              ++ lib.optionals (unpruned != null) [
                "--unpruned-settings"
                "${unpruned}"
              ]
              ++ lib.optionals (leftoverBase != null) [
                "--base-path"
                leftoverBase
                "--seed"
                plan.seed
              ]
              ++ lib.optional (removing || !plan.createIfMissing) "--no-create"
              ++ lib.optionals (plan.unit != null) [
                "--skip-while-active"
                plan.unit
                "--systemctl"
                systemctl
              ]
              ++ lib.optionals (plan.preGraft != null) [
                "--pre-graft"
                plan.preGraft
              ]
              ++ lib.optionals (plan.postGraft != null) [
                "--post-graft"
                plan.postGraft
              ]
              ++ lib.optionals (plan.preGraft != null || plan.postGraft != null) [
                "--phases"
                (scriptExe pkgs "config-graft-phases")
              ]
            )
          } --base "$_prev"${dryRunFlag}${graftFlags plan.flags}
        '';
    in
    guardRunning {
      inherit lib pkgs commands;
      names = plan.skip;
      inherit entry;
      body = guardRestart {
        inherit lib pkgs entry;
        inherit (plan) quitTimeout;
        ids = plan.restart;
        user = restartUser;
        dryRun = honourDryRun;
        body = if isDomain then domainScript else fileScript;
      };
    };

  # The per-entry directory reconcile script of a `planDirectoryEntry` plan, shared
  # by every platform (the sibling of `mkEntryReconcileScript` for the `directory`
  # subcommand). The caller sets `_prev` (the directory BASE is kept at) beforehand;
  # the plan carries the resolved `target`, and its DESIRED is the entry's `source`
  # tree, or `directoryDesired`'s empty one.
  mkDirectoryReconcileScript =
    {
      lib,
      pkgs,
      plan,
      commands ? { },
      restartUser ? null,
      honourDryRun ? false,
    }:
    let
      inherit (plan) removing target;
      graft = ''
        run ${plan.exe} directory ${lib.escapeShellArgs plan.flags} "$_target" ${lib.escapeShellArg "${plan.desired}"} "$_prev"
      '';
    in
    guardRunning {
      inherit lib pkgs commands;
      names = plan.skip;
      entry = target;
      body = guardRestart {
        inherit lib pkgs;
        inherit (plan) quitTimeout;
        ids = plan.restart;
        entry = target;
        user = restartUser;
        dryRun = honourDryRun;
        body = ''
          _target=${lib.escapeShellArg target}
          printf 'config-graft: ${
            if removing then "Removing what was last applied to" else "Reconciling"
          } managed directory tree %s\n' "$_target"
        ''
        + (
          if removing then
            ''
              if [[ ! -d "$_target" ]]; then
                printf 'config-graft: Nothing to remove from %s: it is not a directory\n' "$_target"
              else
              ${graft}
              fi
            ''
          else
            graft
        );
      };
    };
}
