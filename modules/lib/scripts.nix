# The activation renderers: each turns one plan into the shell its platform runs
# during activation, inside the `whileRunning` guards.
let
  # Wraps an entry's reconcile `body` in quitting the running apps in `ids` and
  # relaunching them afterwards. Running is asked of AppleScript by bundle id,
  # which never launches the app; osascript exits 0 whether it prints `true` or
  # `false`, so the output is what is compared. The quit is sent only after a
  # `true`, since telling an app that is not running to quit can launch it, and
  # under `with timeout`, since the reply waits on the app (a save sheet holds it
  # for AppleScript's default two minutes); one deadline covers the reply and the
  # poll, and a reply timeout (-1712) leaves the poll to decide. Every app the
  # quit reached, even with an error (-609 when it exits before replying), is
  # relaunched afterwards unless it is still running: `open` on a running app
  # sends it a reopen event, which can open a window. A home-manager dry run
  # (`DRY_RUN`) only reports what it would quit.
  #
  # The body runs in a subshell with errexit on, so it stops at its first failure
  # and its status can be taken: home-manager's own errexit is lifted around the
  # subshell, or the failure would end the activation before the relaunch. A
  # failed reconcile still relaunches, then fails with `false`, which stops
  # home-manager and trips the system script's ERR trap.
  guardRestart =
    {
      lib,
      ids,
      quitTimeout,
      label,
      user,
      commands,
      body,
    }:
    let
      esc = lib.escapeShellArg;
      osascript = commands.osascript or "/usr/bin/osascript";
      open = commands.open or "/usr/bin/open";
      sleep = commands.sleep or "/bin/sleep";
      asUser =
        if user == null then
          ""
        else
          "/bin/launchctl asuser \"$(/usr/bin/id -u -- ${esc user})\" /usr/bin/sudo --user=${esc user} -- ";
      timeout = toString quitTimeout;
      seconds = if quitTimeout == 1 then "1 second" else "${timeout} seconds";
      # Only stdout is compared, so a warning on stderr cannot turn `true` into
      # something else. The first check keeps stderr: an app that is not
      # installed fails it with -1728 ("Can't get application id"), which counts
      # as not running; any other failure is shown and blocks the entry. The
      # error number is matched, not the text, which macOS localizes.
      isRunning = id: "${asUser}${osascript} -e ${esc ''application id "${id}" is running''}";
      quitted = i: "_cgQuit${toString i}";
      # Only home-manager has a dry run. The system script's `run` shim would
      # still reconcile, so honouring `DRY_RUN` there would graft with the app up.
      dryRun = if user == null then "[[ -v DRY_RUN ]]" else "false";
      quit = i: id: ''
        ${quitted i}=""
        if [[ -z "$_restartBlocked" ]]; then
          if ! _state=$(${isRunning id} 2>"$_restartErr"); then
            if [[ "$(<"$_restartErr")" == *"(-1728)"* ]]; then _state=false; else _state=""; fi
          fi
          if [[ $_state != true && $_state != false ]]; then
            cat "$_restartErr" >&2
            _restartBlocked="could not tell whether ${id} is running"
          elif [[ $_state == false ]]; then
            :
          elif ${dryRun}; then
            _i "Would quit %s and relaunch it after the reconcile" ${esc id}
          else
            _deadline=$((SECONDS + ${timeout}))
            if ! _state=$(${asUser}${osascript} -e ${esc "with timeout of ${timeout} seconds"} -e ${esc ''tell application id "${id}" to quit''} -e 'end timeout' 2>&1 >/dev/null) \
              && [[ $_state != *-1712* ]]; then
              if [[ $_state == *-1743* || $_state == *-1744* ]]; then
                _restartBlocked="not allowed to ask ${id} to quit; allow it under Privacy & Security > Automation"
              else
                ${quitted i}=1
                _restartBlocked="asking ${id} to quit failed: $_state"
              fi
            else
              ${quitted i}=1
              _tries=0
              until [[ "$(${isRunning id} 2>/dev/null)" == false ]]; do
                if (( ++_tries > ${toString (quitTimeout * 2)} || SECONDS > _deadline )); then
                  _restartBlocked="${id} did not quit within ${seconds}"
                  break
                fi
                ${sleep} 0.5
              done
            fi
          fi
        fi
      '';
      relaunch = i: id: ''
        if [[ -n "''$${quitted i}" && "$(${isRunning id} 2>/dev/null)" != true ]]; then
          ${asUser}${open} -g -b ${esc id} \
            || _iWarn "Could not relaunch %s after %s (whileRunning.restart)" ${esc id} ${esc label}
        fi
      '';
    in
    if ids == [ ] then
      body
    else
      ''
        _restartBlocked=""
        _graftStatus=0
        _restartErr=$(mktemp)
        ${lib.concatStrings (lib.imap0 quit ids)}
        rm -f "$_restartErr"
        if [[ -n "$_restartBlocked" ]]; then
          _iWarn "Skipping %s: %s (whileRunning.restart)" ${esc label} "$_restartBlocked"
        else
          _errexit=""
          if [[ $- == *e* ]]; then _errexit=1; set +e; fi
          (
            set -e
        ${body}
          )
          _graftStatus=$?
          if [[ -n "$_errexit" ]]; then set -e; fi
        fi
        ${lib.concatStrings (lib.imap0 relaunch ids)}
        if (( _graftStatus != 0 )); then false; fi
      '';

  # The cfprefsd round trip of one plist domain: export `$_domain`, graft
  # `$_desired` into it with `$_prev` as BASE, and import the result. The three are
  # shell variables the caller sets, so a domain this generation declares and one
  # an earlier generation recorded go through the same guards. `onFailure` is shell
  # code run once, after the scratch file is gone, when the graft or the import
  # failed; a skip is not a failure. `flags` is a list of shell words that ends the
  # graft's command line.
  #
  # Read the live domain through cfprefsd (not the on-disk file, which may be
  # staler than cfprefsd's cache). A domain that does not exist yet exports as an
  # empty dictionary with status 0, so a failed or empty export is never a first
  # run: grafting onto nothing and importing the result would replace every key the
  # domain holds with the managed ones alone. `--plist-format binary` is
  # unconditional here, not `binary`-gated: XML would drop XML-illegal bytes and
  # sub-second dates that both `defaults` ends carry, and the flag keeps the write
  # from depending on what the export produced. A failed graft must not reach the
  # import, which would rewrite the domain from a stale export. The failed `run`
  # sits in a condition, which neither home-manager's errexit nor the system
  # script's ERR trap sees, so `onFailure` is what reports it.
  domainRoundTrip =
    {
      lib,
      exe,
      commands,
      onFailure,
      flags,
    }:
    let
      defaults = commands.defaults or "/usr/bin/defaults";
    in
    ''
      _live=$(mktemp)
      _roundTripFailed=""
      if ! ${defaults} export "$_domain" "$_live"; then
        _iWarn "Skipping plist domain %s: defaults export failed, so it was left untouched" "$_domain"
      elif [[ ! -s "$_live" ]]; then
        _iWarn "Skipping plist domain %s: defaults export wrote nothing, so it was left untouched" "$_domain"
      elif ! run ${exe} plist "$_live" "$_desired" "$_prev" --plist-format binary${
        lib.concatMapStrings (flag: " ${flag}") flags
      }; then
        _iWarn "Skipping plist domain %s: config-graft failed, so it was left untouched" "$_domain"
        _roundTripFailed=1
      elif ! run ${defaults} import "$_domain" "$_live"; then
        _roundTripFailed=1
      fi
      rm -f "$_live"
      if [[ -n "$_roundTripFailed" ]]; then ${onFailure}; fi
    '';

  # Wraps an entry's reconcile `body` so it runs only while none of the processes
  # `names` expands to is running. `names` is a list of shell words, so the names
  # can be literals (`lib.escapeShellArg`) or come from a variable at run time, and
  # `label` is one shell word; an empty `names` adds no guard. pgrep exits 1 when
  # nothing matches; a match (0) or a pgrep failure (2 or 3) skips the entry.
  # macOS's pgrep matches the untruncated basename of argv[0], while Linux's
  # matches the 15-byte kernel comm, hence the cut there. pgrep's stderr is dropped
  # because procps warns on every miss for an escaped pattern over 15 bytes; a real
  # failure still surfaces through its status.
  #
  # The pattern is built at run time the way `lib.escapeRegex` and
  # `builtins.substring` would build it: byte by byte, which is why the subshell
  # runs in the C locale, and ended by an `x` that is stripped after it, so a
  # trailing newline survives the command substitution.
  guardRunning =
    {
      lib,
      pkgs,
      names,
      label,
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
        _running=""
        for _name in ${lib.concatStringsSep " " names}; do
          _pattern=$(
            LC_ALL=C
            ${lib.optionalString (!isDarwin) "_name=\${_name:0:15}"}
            for (( _k = 0; _k < ''${#_name}; _k++ )); do
              _char=''${_name:_k:1}
              case $_char in
                '\' | '[' | '{' | '(' | ')' | '^' | '$' | '?' | '*' | '+' | '|' | '.') printf '\\%s' "$_char" ;;
                *) printf '%s' "$_char" ;;
              esac
            done
            printf x
          )
          _pattern=''${_pattern%x}
          _pgrepStatus=0
          ${pgrep} -x -- "$_pattern" >/dev/null 2>&1 || _pgrepStatus=$?
          if [[ $_pgrepStatus -ne 1 ]]; then
            _running=$_name
            break
          fi
        done
        if [[ -z "$_running" ]]; then
        ${body}
        elif [[ $_pgrepStatus -eq 0 ]]; then
          _iWarn "Skipping %s: %s is running (whileRunning.skip)" ${label} "$_running"
        else
          _iWarn "Skipping %s: pgrep exited %s looking for %s (whileRunning.skip)" ${label} "$_pgrepStatus" "$_running"
        fi
      '';
in
{
  # The per-entry reconcile script of a `planFileEntry` plan, shared by every
  # platform. It uses `run` (run a command), `_i` (info log) and `_iWarn` (warning):
  # home-manager provides these in its activation context, and the system module
  # defines pass-through shims. The caller sets `_prev` (the path BASE is kept at)
  # beforehand; the plan carries the resolved `target`, the `domain` as `defaults`
  # addresses it on that platform, and on NixOS `leftoverBase`. `commands` replaces
  # the system tools the script calls by absolute path, for tests that run it
  # against stubs; the modules never pass it. `restartUser` is who
  # `whileRunning.restart` quits and relaunches apps as: null (home-manager) runs
  # them as the activating user, a name (the system modules) goes through `launchctl
  # asuser` and `sudo --user`.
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
    }:
    let
      inherit (plan) removing unpruned;
      leftoverBase = plan.leftoverBase or null;
      defaults = commands.defaults or "/usr/bin/defaults";
      isDomain = plan.kind == "domain";
      label = if isDomain then plan.domain else plan.target;
      verb = if removing then "Removing what was last applied to" else "Reconciling";

      roundTrip = domainRoundTrip {
        inherit lib commands;
        inherit (plan) exe;
        onFailure = "false";
        flags = plan.domainFlags;
      };

      # `defaults export` writes an empty dictionary for a domain that does not
      # exist, and importing it would create one, so a null entry asks first.
      domainScript = ''
        _domain=${lib.escapeShellArg plan.domain}
        _i "${verb} managed plist domain %s" "$_domain"
        _desired=${lib.escapeShellArg "${plan.desired}"}
      ''
      + (
        if removing then
          ''
            if ! ${defaults} read "$_domain" >/dev/null 2>&1; then
              _i "Nothing to remove from plist domain %s: it does not exist" "$_domain"
            else
            ${roundTrip}
            fi
          ''
        else
          roundTrip
      );

      writeFlags = lib.concatMapStrings (flag: " ${flag}") plan.flags;

      # `unpruned` (NixOS `unprunedSettings`) goes second, never against BASE.
      grafts = [
        ''run ${plan.exe} ${plan.format.name} "$_target" ${lib.escapeShellArg "${plan.desired}"} "$_prev"${writeFlags}''
      ]
      ++
        lib.optional (unpruned != null)
          ''run ${plan.exe} ${plan.format.name} "$_target" ${lib.escapeShellArg "${unpruned}"} --no-prune${writeFlags}'';

      # `leftoverBase` (NixOS) is the `basePath` a start-path merge left. When the
      # caller took it as BASE, it is deleted once both grafts succeed, and kept
      # for the retry otherwise.
      graft =
        if leftoverBase == null then
          lib.concatMapStrings (command: command + "\n") grafts
        else
          ''
            if ${lib.concatStringsSep " && " grafts}; then
              if [[ "$_prev" == ${lib.escapeShellArg leftoverBase} ]]; then
                run rm -f -- "$_prev"
                _i "Removed %s, the BASE left from its start path" "$_prev"
              fi
            else
              false
            fi
          '';

      # A missing or empty TARGET is a first apply, writing the empty document,
      # unless the entry removes or leaves the file for its app to create
      # (NixOS `createIfMissing`).
      fileScript = ''
        _target=${lib.escapeShellArg plan.target}
        _i "${verb} managed ${plan.format.name} file %s" "$_target"
      ''
      + (
        if removing then
          ''
            if [[ ! -s "$_target" ]]; then
              _i "Nothing to remove from %s: it does not exist or is empty" "$_target"
            else
            ${graft}
            fi
          ''
        else if !plan.createIfMissing then
          ''
            if [[ ! -s "$_target" ]]; then
              _i "Leaving %s for its app to create: it does not exist yet or is empty" "$_target"
            else
            ${graft}
            fi
          ''
        else
          graft
      );
    in
    guardRunning {
      inherit lib pkgs commands;
      names = map lib.escapeShellArg plan.skip;
      label = lib.escapeShellArg label;
      body = guardRestart {
        inherit lib label commands;
        inherit (plan) quitTimeout;
        ids = plan.restart;
        user = restartUser;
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
    }:
    let
      inherit (plan) removing target;
      graft = ''
        run ${plan.exe} directory ${lib.concatStringsSep " " plan.flags} "$_target" ${lib.escapeShellArg "${plan.desired}"} "$_prev"
      '';
    in
    guardRunning {
      inherit lib pkgs commands;
      names = map lib.escapeShellArg plan.skip;
      label = lib.escapeShellArg target;
      body = guardRestart {
        inherit lib commands;
        inherit (plan) quitTimeout;
        ids = plan.restart;
        label = target;
        user = restartUser;
        body = ''
          _target=${lib.escapeShellArg target}
          _i "${
            if removing then "Removing what was last applied to" else "Reconciling"
          } managed directory tree %s" "$_target"
        ''
        + (
          if removing then
            ''
              if [[ ! -d "$_target" ]]; then
                _i "Nothing to remove from %s: it is not a directory" "$_target"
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
