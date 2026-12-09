# Format-agnostic pieces shared by the three managed-file modules. These are plain
# functions with no per-platform dispatch: each module writes its own
# `options`/`config` linearly and calls these for the entry submodule, the DESIRED
# store path, the reconcile script, and the build-time assertions. Every format is
# uniform, serialized by the `pkgs.formats` generator its descriptor names
# (`format.generator`; `format.name` is the format name, e.g. "json"); the entry's
# `format` option defaults to that generator.
let
  # An entry's attribute name may be a path (e.g. ".config/app/config.json"). The
  # path its BASE is kept at in the generation is named by systemd's path
  # escaping: `/` becomes `-`, and a literal `-`, a leading `.` and other
  # punctuation become `\xNN`, which is reversible, so two names that are
  # different paths never share a BASE. The path is simplified first, so `a//b`,
  # `./a`, `a/` and `/a` name the same BASE as `a/b`, `a`, `a` and `a`
  # (`mkEntryAssertions` refuses two such entries); a `..` it cannot resolve is
  # refused here, naming the entry, rather than in the escape's own message.
  baseName =
    {
      lib,
      option,
      name,
    }:
    let
      escaped = builtins.tryEval ((import ./escape-systemd-path.nix lib).escapeSystemdPath name);
    in
    if escaped.success then
      escaped.value
    else
      throw "${option}.\"${name}\": an entry's name must be a path without a `..` it cannot resolve, and not `.`, since it names where the entry's BASE is kept.";

  # The attribute *policy* flags of a directory entry, separate from `--manage-root`:
  # the policy says which attributes are reconciled at all, `--manage-root` says
  # whether the target's own attributes are among them. A reconcile wants both; a
  # caller with a DESIRED tree of its own making wants only the policy.
  directoryPolicyFlags =
    { lib, entry }:
    lib.optional entry.noOwner "--no-owner"
    ++ lib.optional (entry.xattrs != "all") "--xattrs ${entry.xattrs}";

  # The write flags of a byte-format file entry: how the result is encoded, and
  # whether a symlinked target is written through. A `cfprefsdDomain` entry takes
  # neither, since it writes a scratch file of its own.
  fileWriteFlags =
    {
      lib,
      format,
      entry,
    }:
    lib.optional (format.name == "plist" && entry.binary) "--plist-format binary"
    ++ lib.optional entry.followSymlinks "--follow-symlinks";

  # A byte-format entry's `mergeKeys`, one flag per spec, for every graft it runs.
  # `=` keeps a spec that starts with `-` from reading as a flag of its own.
  mergeKeyFlags =
    { lib, entry }: map (spec: "--merge-key=${lib.escapeShellArg spec}") entry.mergeKeys;

  # A directory entry's DESIRED: its `source` tree, or an empty one when `source`
  # is null. It is also the entry's BASE, so a later generation prunes nothing.
  directoryDesired =
    { pkgs, entry }:
    if entry.source != null then entry.source else pkgs.emptyDirectory;

  # The type of `source`: a path literal, which interpolation copies into the store,
  # or a string already inside the store (a derivation, or a file within one). An
  # absolute string outside the store names a live file: the system BASE would
  # link it, so BASE would always equal DESIRED and nothing dropped would be pruned.
  sourceType =
    lib:
    lib.types.nullOr (
      lib.types.either lib.types.pathInStore (lib.types.addCheck lib.types.path builtins.isPath)
      // {
        description = "path literal or path in the Nix store";
      }
    );

  # `whileRunning`, the same on every entry type.
  whileRunningOption =
    lib:
    lib.mkOption {
      default = { };
      description = ''
        What to do about an app that is running when this entry is reconciled. An
        app that rewrites its own configuration while it runs can lose a write it
        makes between config-graft's read and its write, and for a plist entry
        with `cfprefsdDomain` set that includes keys this entry does not manage,
        since {command}`defaults import` replaces the whole domain.

        This narrows the window rather than closing it: an app that starts after
        the check, or writes while the reconcile runs, can still race it.

        A skipped entry still advances BASE. When the activation warns and
        carries on -- a {option}`skip` match (or a failed {command}`pgrep`), a
        blocked {option}`restart`, or a failed or empty {command}`defaults
        export` -- the generation still records the entry's settings as the ones
        last applied. A key removed from the settings in that generation is then
        never pruned: it stays in the app's configuration until it is removed by
        hand. A failed graft or {command}`defaults import` fails the activation,
        which under home-manager and nix-darwin ends it before BASE moves, so the
        next activation retries against the old one -- on nix-darwin only until
        a reboot, since {command}`darwin-rebuild` has already pointed the system
        profile at the failed generation and boot re-links
        {file}`/run/current-system` to it. NixOS never ends early: it records a
        failed snippet and carries on, so there every skip and failure advances
        BASE. This is deliberate: BASE comes from the previous generation rather
        than from mutable state.
      '';
      type = lib.types.submodule {
        options.skip = lib.mkOption {
          type = lib.types.listOf lib.types.nonEmptyStr;
          default = [ ];
          example = [ "MeetingBar" ];
          description = ''
            Process names that make activation skip this entry, with a warning,
            while any of them is running, leaving it untouched.

            Each name is matched exactly, as {command}`pgrep -x` matches it,
            against processes of every user. On macOS that is the last component
            of the process's `argv[0]`, normally the executable's file name
            (`MeetingBar` for {file}`MeetingBar.app/Contents/MacOS/MeetingBar`),
            in full. On Linux it is the kernel's command name, which keeps only
            the first 15 bytes, so the name is cut the same way before matching;
            a program wrapped by `wrapProgram` runs as `.<name>-wrapped`. Find
            the name to use with {command}`pgrep -l <part of it>` (or
            {command}`ps -o comm=` on Linux). If {command}`pgrep` itself fails,
            the entry is skipped too; a non-ASCII name whose 15-byte cut splits a
            character may do that on Linux.
          '';
        };

        options.restart = lib.mkOption {
          type = lib.types.listOf (lib.types.strMatching "[A-Za-z0-9.-]+");
          default = [ ];
          example = [ "com.leits.MeetingBar" ];
          description = ''
            Bundle ids of apps to quit before this entry is reconciled and to
            relaunch afterwards (macOS only; a build-time assertion rejects it
            on any other host). Checked after {option}`skip`, which still skips
            without quitting anything.

            Each listed app that is running is asked to quit with an Apple Event
            ({command}`osascript`, `tell application id ... to quit`) and given
            {option}`quitTimeout` seconds to exit; it is never force-killed. If
            one does not exit in time, or the quit fails, the entry is skipped
            with a warning, as {option}`skip` would, and every app the quit was
            sent to and that has exited is relaunched. One still running then
            (behind a save dialog, say) is left alone, and is not relaunched if it
            quits later. Otherwise the entry is reconciled and the apps that were
            running are relaunched in the background ({command}`open -g -b`), even
            when the reconcile fails.

            The first quit asks for the Automation permission: macOS shows a
            prompt naming the app that runs the activation (your terminal, for
            example) and the app being quit. Until it is allowed under System
            Settings > Privacy & Security > Automation, the quit fails with error
            -1743 and the entry is skipped. A listed app that is not installed
            counts as not running; any other failure of the running check skips
            the entry. In a system (nix-darwin) entry the app is quit and
            relaunched as {option}`system.primaryUser`, which must be set; a copy
            another logged-in user runs is not seen. A home-manager dry run only
            reports what it would quit.
          '';
        };

        options.quitTimeout = lib.mkOption {
          type = lib.types.ints.positive;
          default = 10;
          description = ''
            Seconds to wait for each app in {option}`restart` to exit after
            being asked to quit, before giving up and skipping the entry.
          '';
        };
      };
    };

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

  # Whether a byte-format entry does anything: one with `settings = {}` and no
  # `source` is inert. `settings = null` is active: it removes what was applied.
  isActive = entry: entry.settings != { } || entry.source != null;

  # DESIRED store path for one entry: a pre-built `source` when given, the format's
  # empty document when `settings` is null, otherwise generated from `settings` by
  # the entry's `pkgs.formats` generator. A plist entry with `binary = true` runs
  # that same generator and converts its output to a binary plist with libplist's
  # `plistutil`, so the entry's `format` override still decides how `settings` is
  # serialized. `-s` sorts keys for byte-stable output; key order is irrelevant to
  # reconcile.
  #
  # The intermediate is XML holding raw bytes that XML 1.0 forbids (the ESC 0x1B
  # separators in `NSUserKeyEquivalents`), which `plistutil` accepts. It exists only
  # inside this build and is consumed immediately, so a stricter parser some day
  # fails the build loudly rather than corrupting a DESIRED at activation time.
  mkDesired =
    {
      lib,
      pkgs,
      format,
      name,
      entry,
    }:
    let
      storeName = lib.strings.sanitizeDerivationName "managed-${format.name}-${name}";
      generated = entry.format.generate storeName entry.settings;
    in
    if entry.source != null then
      entry.source
    else if entry.settings == null then
      pkgs.writeText storeName format.emptyDocument
    else if format.name == "plist" && entry.binary then
      pkgs.runCommand storeName { nativeBuildInputs = [ pkgs.libplist ]; } ''
        ${lib.getExe pkgs.libplist} -f bin -s -i ${generated} -o $out
      ''
    else
      generated;

  # Build-time guard against two entries sharing a BASE path, which happens when
  # their names are one path once simplified (`a` and `./a`, `a//b` and `a/b`).
  # home-manager would keep one link and reconcile the other entry against its BASE,
  # and the system toplevel fails to build on the second link. Each plan carries its
  # `option` path and its platform's `base`.
  baseAssertions =
    { lib, plans }:
    lib.mapAttrsToList (base: sharing: {
      assertion = builtins.length sharing < 2;
      message = ''
        ${lib.concatMapStringsSep " and " (e: "${e.option}.\"${e.name}\"") sharing} share
        the BASE path `${base}`: they name the same path once `.`, `//` and a
        leading or trailing `/` are simplified. Rename one of them.
      '';
    }) (builtins.groupBy (e: e.base) plans);

  # Build-time guards for one format's active plans: `cfprefsdDomain` drives
  # macOS-only tooling, and `settings`/`source` are mutually exclusive.
  fileAssertions =
    {
      lib,
      pkgs,
      format,
      plans,
    }:
    lib.optionals (format.name == "plist") (
      let
        # Whether any string in `value` -- keys included -- holds a character an XML
        # plist cannot carry. Tested on the JSON rendering, where exactly those
        # characters survive as an escape: `builtins.toJSON` writes the C0 controls
        # as `\uXXXX`, `\b` or `\f`, and the three XML keeps (tab, newline, carriage
        # return) as `\t`/`\n`/`\r`. `\r` is off the list because the writer emits a
        # CR as the character reference `&#13;`. Escaped backslashes are dropped
        # first, so a value holding the literal text `\u001b` is not mistaken for a
        # control byte. Nix has no character-class regex, hence the substring test.
        hasXmlIllegalChar =
          value:
          let
            escapes = builtins.replaceStrings [ "\\\\" ] [ "" ] (builtins.toJSON value);
          in
          lib.any (needle: lib.hasInfix needle escapes) [
            "\\u00"
            "\\b"
            "\\f"
            # The two non-characters the writer also refuses. `builtins.toJSON`
            # emits these raw rather than as an escape, so they are matched as
            # themselves.
            (builtins.fromJSON ''"\uFFFE"'')
            (builtins.fromJSON ''"\uFFFF"'')
          ];
      in
      lib.concatMap (
        plan:
        let
          inherit (plan) entry;
        in
        [
          {
            assertion = entry.cfprefsdDomain == null || pkgs.stdenv.hostPlatform.isDarwin;
            message = ''
              ${plan.option}."${plan.name}".cfprefsdDomain is set,
              but cfprefsd and defaults exist only on macOS (this configuration
              targets ${pkgs.stdenv.hostPlatform.system}). Unset it to edit the
              plist file in place instead.
            '';
          }
        ]
        # An XML DESIRED cannot carry such a character, and the reconcile refuses
        # that write rather than emitting a file only macOS can read. Catch it at
        # build time instead of at activation. A `source` replaces `settings`
        # only, never `unprunedSettings`.
        ++
          map
            (field: {
              assertion =
                entry.binary
                || (field == "settings" && entry.source != null)
                || !(hasXmlIllegalChar (entry.${field} or { }));
              message = ''
                ${plan.option}."${plan.name}" has `${field}` holding a
                character an XML plist cannot carry (a C0 control other than tab,
                newline or carriage return -- e.g. the ESC 0x1B separators in
                `NSUserKeyEquivalents` -- or U+FFFE or U+FFFF), but `binary` is false,
                so its DESIRED would be generated as XML and the reconcile would
                refuse the write. Set `binary = true` on this entry.
              '';
            })
            [
              "settings"
              "unprunedSettings"
            ]
      ) plans
    )
    ++ map (plan: {
      assertion = !(plan.entry.settings != { } && plan.entry.source != null);
      message = ''
        ${plan.option}."${plan.name}" sets both `settings` and
        `source`; they are mutually exclusive; use one.
      '';
    }) plans;

  # Build-time guards for `whileRunning.restart` on any plan: it drives osascript
  # and open, which exist only on macOS, and a system entry acts as `restartUser`
  # (`system.primaryUser`), which must be set (`needsUser`).
  restartAssertions =
    {
      lib,
      pkgs,
      plans,
      needsUser,
      restartUser,
    }:
    lib.concatMap (
      plan:
      lib.optionals (plan.restart != [ ]) [
        {
          assertion = pkgs.stdenv.hostPlatform.isDarwin;
          message = ''
            ${plan.option}."${plan.name}".whileRunning.restart is set, but
            quitting and relaunching an app uses osascript and open, which
            exist only on macOS (this configuration targets
            ${pkgs.stdenv.hostPlatform.system}). Use whileRunning.skip instead.
          '';
        }
        {
          assertion = !needsUser || !pkgs.stdenv.hostPlatform.isDarwin || restartUser != null;
          message = ''
            ${plan.option}."${plan.name}".whileRunning.restart is set, but
            system.primaryUser is not: a system entry quits and relaunches the
            app as that user. Set system.primaryUser.
          '';
        }
      ]
    ) plans;

in
{
  inherit
    baseName
    directoryDesired
    mkDesired
    ;

  # One byte-format entry's facts, worked out once and read by every renderer: what
  # kind of entry it is, whether it does anything, its DESIRED, and the flags each
  # of its grafts takes. A platform module adds where the entry lives (`target`,
  # `domain`, `baseRel`, and on NixOS `credential`, `seed` and `leftoverBase`).
  # Every field is lazy, so reading `unit` never forces `settings`.
  planFileEntry =
    {
      lib,
      pkgs,
      format,
      option,
      name,
      entry,
    }:
    let
      unprunedSettings = entry.unprunedSettings or { };
    in
    {
      inherit
        format
        option
        name
        entry
        ;
      kind = if format.name == "plist" && entry.cfprefsdDomain != null then "domain" else "file";
      # An entry with only `unprunedSettings` (NixOS) is active too.
      active = isActive entry || unprunedSettings != { };
      removing = entry.source == null && entry.settings == null;
      desired = mkDesired {
        inherit
          lib
          pkgs
          format
          name
          entry
          ;
      };
      # Whether DESIRED comes from a build, as `sourceType` requires of an entry
      # that keeps BASE in the generation.
      desiredInStore =
        entry.source == null || builtins.isPath entry.source || lib.types.pathInStore.check entry.source;
      unpruned =
        if unprunedSettings == { } then
          null
        else
          mkDesired {
            inherit lib pkgs format;
            name = "${name}-unpruned";
            entry = entry // {
              source = null;
              settings = unprunedSettings;
            };
          };
      # Every graft of a file takes these, the main one and the unpruned one, in
      # activation and in the start path alike.
      flags = fileWriteFlags { inherit lib format entry; } ++ mergeKeyFlags { inherit lib entry; };
      # A domain's graft writes a scratch file of its own, so it takes only the
      # merge keys.
      domainFlags = mergeKeyFlags { inherit lib entry; };
      createIfMissing = entry.createIfMissing or true;
      unit = entry.systemdService or null;
      # NixOS: where a `systemdService` entry is merged, and where its start path
      # keeps BASE.
      mode = entry.mode or "activation";
      basePath = entry.basePath or null;
      inherit (entry.whileRunning) skip restart quitTimeout;
      exe = lib.getExe entry.package;
    };

  # A directory entry's facts, as `planFileEntry` gives a byte-format entry's; the
  # platform module adds `target` and `baseRel`.
  planDirectoryEntry =
    {
      lib,
      pkgs,
      option,
      name,
      entry,
    }:
    let
      removing = entry.source == null;
    in
    {
      inherit
        option
        name
        entry
        removing
        ;
      kind = "directory";
      desired = directoryDesired { inherit pkgs entry; };
      # The empty tree is a store directory, so managing the root would stamp its
      # mode and ownership onto the target.
      flags =
        lib.optional (entry.manageRoot && !removing) "--manage-root"
        ++ directoryPolicyFlags { inherit lib entry; };
      inherit (entry.whileRunning) skip restart quitTimeout;
      exe = lib.getExe entry.package;
    };

  # Build-time guard against two entries reconciling one target (or one cfprefsd
  # domain), in one format or across formats. Each reconciles against its own BASE,
  # so a key both set flips on every activation, a key moved between them is pruned
  # by one and re-added by the other, and two formats can't both parse one file.
  # Targets are compared as written, so `a` and `./a` are not caught. `entries` is a
  # list of `{ option, name, target }`, `option` the full option path; `what` names
  # the target in the message.
  mkSharedTargetAssertions =
    {
      lib,
      what,
      entries,
    }:
    lib.mapAttrsToList (target: sharing: {
      assertion = builtins.length sharing < 2;
      message = ''
        ${lib.concatMapStringsSep " and " (e: "${e.option}.\"${e.name}\"") sharing}
        reconcile the same ${what} `${target}`, each against its own BASE: a key
        both set flips on every activation, and a key moved between them is pruned
        by one and re-added by the other. Set the keys in one entry.
      '';
    }) (builtins.groupBy (e: e.target) entries);

  # What the system modules hand `defaults` for a `cfprefsdDomain`. As root,
  # `defaults <id>` addresses root's own user domain, which only root's processes
  # read (/private/var/root/Library/Preferences); the system-wide (any-user) domain
  # is the file under /Library/Preferences, which `defaults` takes as a path.
  # Anything already holding a `/` is taken to be a path and passed through.
  systemDomain =
    domain:
    if builtins.match ".*/.*" domain != null then
      domain
    else if
      builtins.elem domain [
        "NSGlobalDomain"
        "-g"
        "-globalDomain"
      ]
    then
      "/Library/Preferences/.GlobalPreferences"
    else
      "/Library/Preferences/${domain}";

  # The `attrsOf submodule` type for one format's entries. Every option is the same
  # on every platform except `target` (relative vs absolute), the `cfprefsdDomain`
  # description (per-user vs system) and `package`'s default, which the caller
  # supplies; `parent` (`home` or `environment`) names that default in the docs.
  # `unitScoped` (NixOS) adds the options of an entry tied to a systemd unit
  # (`systemdService`, `mode`, `createIfMissing`, `basePath`, `unprunedSettings`),
  # and widens `source` to a runtime path, which the system module allows only for
  # an entry merged in the unit's start path (`mkUnitReconcileScript`).
  entryType =
    {
      lib,
      pkgs,
      parent,
      defaultPackage,
      format,
      targetOption,
      cfprefsdDescription,
      unitScoped ? false,
    }:
    let
      inherit (lib) mkOption types literalExpression;
    in
    types.attrsOf (
      types.submodule (
        { name, config, ... }:
        {
          options = {
            target = targetOption;

            package = mkOption {
              type = types.package;
              default = defaultPackage;
              defaultText = literalExpression "config.${parent}.managed.package";
              description = ''
                The config-graft package used to reconcile this entry. Defaults to the
                module-level {option}`${parent}.managed.package` (itself defaulting to
                this flake's own build), which the activation script calls by store
                path, so no overlay or `PATH` entry is needed.
              '';
            };

            settings = mkOption {
              type = types.nullOr config.format.type;
              default = { };
              example = format.settingsExample;
              description = ''
                Freeform ${format.name} data reconciled into {option}`target`.

                `null` removes what this entry last applied: the entry stays
                declared and is reconciled against an empty document, so every key
                still holding the value the previous generation applied is pruned,
                and the keys the app or user wrote stay. A target or domain that
                does not exist is left alone rather than created. On the first
                generation that declares the entry there is nothing to remove from,
                so nothing is. If the entry is skipped or fails in that generation,
                the next one has nothing left to remove from: restore the previous
                value and set `null` again.

                Empty (`{}`, the default) with no {option}`source` makes the entry
                inactive, and so does removing it: the module forgets it, and every
                key it last applied stays in {option}`target` until removed by hand
                or by setting `null` first.
              '';
            };

            source = mkOption {
              type = if unitScoped then types.nullOr types.path else sourceType lib;
              default = null;
              example = literalExpression "./managed.${format.fileExtension}";
              description = ''
                A pre-built ${format.name} file to reconcile into {option}`target`,
                as an alternative to {option}`settings`, for a DESIRED built some
                other way (another generator, a rendered template, a checked-in file,
                a derivation). Mutually exclusive with {option}`settings`; setting
                either one makes the entry active. To remove what a `source` entry
                applied, drop {option}`source` and set {option}`settings` to `null`.

                It must be a path literal (`./file`) or a path inside the Nix store.
                A string naming a path outside the store is refused, since BASE and
                DESIRED would then not come from one build. A store symlink pointing
                out of the store, such as home-manager's `mkOutOfStoreSymlink` makes,
                has the same problem and is not caught.
              ''
              + lib.optionalString unitScoped ''

                An entry with {option}`systemdService` set and {option}`mode`
                `"startPath"` may name an absolute path outside the store instead,
                such as a rendered sops-nix template. The file reaches the unit as
                a credential, so one only root can read works for any unit user,
                and its BASE is kept at {option}`basePath`. A change to such a
                file restarts nothing by itself; have its producer restart the
                unit (sops-nix's `restartUnits`).
              '';
            };

            format = mkOption {
              type = types.raw;
              default = pkgs.formats.${format.generator} { };
              defaultText = literalExpression "pkgs.formats.${format.generator} { }";
              description = ''
                A `pkgs.formats`-style generator (providing `type` and `generate`)
                used to build {option}`settings`. Override to use a validating format.
              '';
            };

            whileRunning = whileRunningOption lib;

            followSymlinks = mkOption {
              type = types.bool;
              default = false;
              description = ''
                When {option}`target` is a symlink, write the file it resolves to
                (`--follow-symlinks`). Without it, an activation that would change a
                symlinked {option}`target` fails rather than replacing the link with
                a regular file; one with nothing to change still succeeds. Set it for
                a target linked to a file kept elsewhere, such as a dotfiles checkout.
                A link into {file}`/nix/store` cannot be written through even with
                this set; a former `home.file` or `environment.etc` link is removed
                by activation before this entry runs.
                Ignored when the entry reconciles through `cfprefsdDomain`.
              '';
            };

            mergeKeys = mkOption {
              type = types.listOf types.nonEmptyStr;
              default = [ ];
              example = [
                "name"
                "spec${format.pathSeparator}containers=name"
              ];
              description = ''
                Fields that identify the records of an array of objects, each passed
                as `--merge-key`, so a record whose other fields change is merged in
                place rather than kept beside DESIRED's copy. `FIELD` (or `f1,f2`,
                first present wins) applies to every such array; `PATH=FIELD` only
                to the array at `PATH`, its full path from the document root (or,
                inside a matched record, from that record) with segments joined by
                `${format.pathSeparator}`, each key written unquoted.${
                  lib.optionalString (format.name == "plist") " A `cfprefsdDomain` entry passes them too."
                }
              '';
            };
          }
          // lib.optionalAttrs unitScoped {
            systemdService = mkOption {
              type = types.nullOr types.str;
              default = null;
              example = "home-assistant";
              description = ''
                The systemd service that owns {option}`target`, without
                `.service`, for an app that keeps its configuration in memory and
                rewrites the whole file. The entry is then merged only while that
                unit is stopped, where {option}`mode` says, and a change to a
                DESIRED in the store restarts the unit, through a systemd drop-in
                ({file}`<name>.service.d/zz-config-graft.conf`) the module adds.
                A missing target is left for the app to create unless
                {option}`createIfMissing` is set, and {option}`whileRunning` does
                not apply. A name NixOS does not define gets a drop-in for no
                service, and the build warns. See the module docs for what moving
                an entry into or out of `"startPath"`, `reloadIfChanged`,
                `PermissionsStartOnly` or a change of static `User=` does.
              '';
            };

            mode = mkOption {
              type = types.enum [
                "activation"
                "startPath"
              ];
              default = "activation";
              example = "startPath";
              description = ''
                Where an entry with {option}`systemdService` is merged. Ignored
                without {option}`systemdService`, and `"startPath"` without it
                fails the build.

                - `"activation"`: during system activation, as root, with BASE
                  kept in the generation. switch-to-configuration stops a unit
                  whose DESIRED changed before activation and starts it after, so
                  the unit must keep `stopIfChanged` and `restartIfChanged` true
                  and `reloadIfChanged` false (asserted).
                  While the unit is running, on a switch that changed nothing for
                  it, the entry is left alone; a boot merges it before the unit
                  starts. A unit with `DynamicUser`, or a {option}`target` under
                  the unit's `StateDirectory`, `RuntimeDirectory`,
                  `CacheDirectory` or `LogsDirectory`, fails the build: systemd
                  sets those up for the unit at its start.
                - `"startPath"`: at every start of the unit. An `ExecStartPre`,
                  after the unit's own `preStart`, runs config-graft as the unit's
                  user, with DESIRED from `LoadCredential` and {option}`basePath`
                  as BASE, which it replaces only after a merge succeeds. A failed
                  merge fails the start. A {option}`source` outside the store
                  needs this mode.
              '';
            };

            createIfMissing = mkOption {
              type = types.bool;
              default = config.systemdService == null;
              defaultText = literalExpression "systemdService == null";
              description = ''
                Whether a missing or empty {option}`target` is created from
                DESIRED. When false the merge is skipped, with a log line, and the
                app creates the file: an entry with {option}`systemdService`
                merges at the next start of the unit (`"startPath"`), or at the
                next activation that finds the unit stopped (`"activation"`: a
                switch that changes the entry's DESIRED, or a boot); an entry
                without it, at the next activation. Use it for a file only the app
                may create, such as Home Assistant's {file}`.storage` files. In
                `"activation"` a file created here is created by root.
              '';
            };

            basePath = mkOption {
              type = types.str;
              default = "${dirOf config.target}/.${baseNameOf config.target}.config-graft-base";
              defaultText = literalExpression ''"''${dirOf target}/.''${baseNameOf target}.config-graft-base"'';
              description = ''
                For an entry merged in its {option}`systemdService`'s start path
                ({option}`mode` `"startPath"`), where the last applied DESIRED is
                kept: the BASE the next start prunes against, written (mode 0600,
                as the unit's user) only after a merge succeeds. It holds what
                DESIRED held, secrets from a runtime {option}`source` included, so
                keep it beside {option}`target`, which holds them too. An entry
                merged in activation reads it as well: once the entry has left
                `"startPath"`, the next activation takes it as BASE and deletes
                it after that merge succeeds. Removing the entry leaves it there,
                to delete by hand.
              '';
            };

            unprunedSettings = mkOption {
              type = config.format.type;
              default = { };
              example = {
                providers."spotify--abc" = {
                  domain = "spotify";
                  instance_id = "spotify--abc";
                };
              };
              description = ''
                With {option}`systemdService` set, ${format.name} data written at
                every merge but never recorded in BASE, so it is never pruned:
                dropping a key here leaves it in {option}`target` as last written.
                For keys an app cannot load a record without, such as the identity
                fields of a provider entry, which a prune of the record's other
                fields must not take with them. Dropping the whole record from both
                this and {option}`settings` leaves it holding these keys alone, so
                the app then sees it with its defaults.

                It is merged second, after {option}`settings` or
                {option}`source`, with `--no-prune` and no BASE. A key must not
                appear in both; an assertion refuses one that does in
                {option}`settings` (a runtime {option}`source` is not checked,
                and there this value wins at every start).
              '';
            };
          }
          // lib.optionalAttrs (format.name == "plist") {
            # `defaults`/`cfprefsd` are macOS-only; `mkEntryAssertions` guards a
            # Darwin host when this is set.
            cfprefsdDomain = mkOption {
              type = types.nullOr types.str;
              default = null;
              example = "com.example.app";
              description = cfprefsdDescription;
            };

            binary = mkOption {
              type = types.bool;
              default = config.cfprefsdDomain != null;
              defaultText = literalExpression "config.cfprefsdDomain != null";
              description = ''
                Generate the plist DESIRED as a binary plist and force the write
                with `--plist-format binary`, so values XML cannot represent
                (characters XML 1.0 forbids, e.g. the ESC 0x1B separators in
                `NSUserKeyEquivalents`) round-trip. When generated from
                {option}`settings` this runs the entry's {option}`format` generator
                and converts its output with `pkgs.libplist` at build time, so a
                {option}`format` override still applies; with {option}`source` it
                only forces the binary write.

                A file entry rarely needs it: at `false` the DESIRED is XML but the
                *write* follows whatever encoding the target already has, so a
                binary target (which is what macOS stores) stays binary and keeps
                its own dates and bytes intact. Set it when {option}`settings`
                themselves hold a character XML cannot carry, which an XML DESIRED
                could not express -- a build-time assertion says so.

                Defaults to `true` for a {option}`cfprefsdDomain` entry, whose whole
                round-trip is binary anyway ({command}`defaults export` produces a
                binary plist and {command}`defaults import` reads one back), so
                nothing a domain holds is squeezed through XML. Setting it to
                `false` builds that entry's DESIRED as XML again, which is fine for
                ordinary values but cannot carry a character XML 1.0 forbids -- the
                write to cfprefsd stays binary either way, so `false` narrows what
                the DESIRED can express without widening anything.
              '';
            };
          };

          config.target = lib.mkDefault name;
        }
      )
    );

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

  # The `ExecStartPre` script of a unit-scoped entry's plan (NixOS
  # `systemdService`). It runs as the unit's user with the app stopped, reads
  # DESIRED from the credential named `plan.credential`, and takes BASE from
  # `basePath`, which it replaces only after both grafts succeed, so a failed start
  # retries against the old one. With no `basePath`, BASE is the credential
  # `<credential>-seed`, which holds the BASE kept in the previous generation when
  # the entry has just entered the start path, and `none` otherwise. The unpruned
  # DESIRED is merged second, with `--no-prune` and no BASE, and never reaches
  # `basePath`. A missing or empty target is skipped unless `createIfMissing` is
  # set.
  mkUnitReconcileScript =
    {
      lib,
      pkgs,
      plan,
    }:
    let
      inherit (plan) credential removing unpruned;
      coreutils = "${pkgs.coreutils}/bin";
      graft =
        lib.escapeShellArgs [
          plan.exe
          plan.format.name
        ]
        + lib.concatMapStrings (flag: " ${flag}") plan.flags;
    in
    pkgs.writeShellScript "config-graft-unit-${lib.strings.sanitizeDerivationName plan.name}" ''
      set -euo pipefail
      umask 077
      _target=${lib.escapeShellArg plan.target}
      _base=${lib.escapeShellArg plan.basePath}
      _desired="$CREDENTIALS_DIRECTORY"/${lib.escapeShellArg credential}
      _seed="$CREDENTIALS_DIRECTORY"/${lib.escapeShellArg "${credential}-seed"}
      ${lib.optionalString (removing || !plan.createIfMissing) ''
        if [[ ! -s "$_target" ]]; then
          printf 'config-graft: %s does not exist yet or is empty; ${
            if removing then "nothing to remove" else "the app creates it, and the next start merges"
          }\n' "$_target"
          exit 0
        fi
      ''}
      _prev=""
      if [[ -e "$_base" ]]; then
        _prev=$_base
      elif [[ -s "$_seed" && "$(${coreutils}/head -c 5 -- "$_seed")" != none ]]; then
        _prev=$_seed
        printf 'config-graft: %s has no BASE yet; using what activation applied last\n' "$_target"
      fi
      printf 'config-graft: ${
        if removing then "Removing what was last applied to" else "Reconciling"
      } %s\n' "$_target"
      ${graft} "$_target" "$_desired" "$_prev"
      ${lib.optionalString (unpruned != null) ''
        ${graft} "$_target" ${lib.escapeShellArg "${unpruned}"} --no-prune
      ''}
      _tmp=$(${coreutils}/mktemp "$_base.XXXXXX")
      trap '${coreutils}/rm -f "$_tmp"' EXIT
      ${coreutils}/cat "$_desired" > "$_tmp"
      ${coreutils}/mv -fT "$_tmp" "$_base"
    '';

  # The key paths `a` and `b` both set, as dotted strings: a key whose value is an
  # attribute set in both is descended into, and any other key both hold is one
  # path. A unit entry's `settings` and `unprunedSettings` must have none.
  overlappingKeys =
    lib: a: b:
    let
      go =
        prefix: x: y:
        lib.concatMap (
          key:
          let
            path = prefix ++ [ key ];
          in
          if builtins.isAttrs x.${key} && builtins.isAttrs y.${key} then
            go path x.${key} y.${key}
          else
            [ (lib.concatStringsSep "." path) ]
        ) (builtins.attrNames (builtins.intersectAttrs x y));
    in
    if builtins.isAttrs a && builtins.isAttrs b then go [ ] a b else [ ];

  # Directory-format entry type. Unlike the byte formats there is no `settings`
  # (freeform data through a `pkgs.formats` generator): the DESIRED is a prebuilt
  # directory tree given as `source`, so the `directory` subcommand gets its own entry
  # type with the directory-specific reconcile flags. Every declared entry is
  # active (`source` is required), so there is no `settings != {}` liveness test.
  # The caller supplies `noOwner`'s default, since only it knows whether its
  # activation runs as root.
  directoryEntryType =
    {
      lib,
      pkgs,
      parent,
      defaultPackage,
      targetOption,
      sourceDescription,
      noOwnerDefault,
    }:
    let
      inherit (lib) mkOption types literalExpression;
    in
    types.attrsOf (
      types.submodule (
        { name, ... }:
        {
          options = {
            target = targetOption;

            package = mkOption {
              type = types.package;
              default = defaultPackage;
              defaultText = literalExpression "config.${parent}.managed.package";
              description = ''
                The config-graft package used to reconcile this entry. Defaults to the
                module-level {option}`${parent}.managed.package` (itself defaulting to
                this flake's own build), called by store path, so no overlay or `PATH`
                entry is needed.
              '';
            };

            source = mkOption {
              type = sourceType lib;
              example = literalExpression "./dotfiles";
              description = sourceDescription + ''

                It must be a path literal (`./dir`) or a path inside the Nix store.
                A string naming a path outside the store is refused, since BASE and
                DESIRED would then not come from one build. A store symlink pointing
                out of the store, such as home-manager's `mkOutOfStoreSymlink` makes,
                has the same problem and is not caught.

                `null` removes what this entry last applied: the target is
                reconciled against an empty tree, so every file still matching what
                the previous generation applied is pruned and the app's own files
                stay. {option}`manageRoot` is ignored then, so the target keeps its
                own attributes, and a target that does not exist is not created. On
                the first generation that declares the entry there is nothing to
                remove from, so nothing is, and if the entry is skipped or fails in
                that generation, the next one has nothing left to remove from either:
                restore the previous {option}`source` and set `null` again. Removing
                the entry instead makes the module forget it, and its files stay.
              '';
            };

            manageRoot = mkOption {
              type = types.bool;
              default = false;
              description = ''
                Also reconcile {option}`target`'s own directory attributes
                (mode/owner/xattrs), not just its contents (`--manage-root`).
              '';
            };

            noOwner = mkOption {
              type = types.bool;
              default = noOwnerDefault;
              description = ''
                Don't reconcile file/directory ownership, uid/gid (`--no-owner`). A
                store-built {option}`source` is owned by root, which a non-root
                activation can't chown to, so this defaults to `true` under
                home-manager and to `false` under NixOS and nix-darwin, which
                activate as root.
              '';
            };

            xattrs = mkOption {
              type = types.enum [
                "all"
                "safe"
                "none"
              ];
              default = "all";
              description = ''
                Which extended attributes to reconcile (`--xattrs`): `all`, `safe`
                (skip privileged/system namespaces), or `none`.
              '';
            };

            whileRunning = whileRunningOption lib;
          };

          config.target = lib.mkDefault name;
        }
      )
    );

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

  # The build-time guards both platforms run over their plans, in one order: per
  # format, the plist checks then `settings`/`source` (`fileAssertions`); per
  # format, then for the directories, `whileRunning.restart`; then two plans sharing
  # a BASE path. `fileGroups` is a list of `{ format, plans }` holding the active
  # file plans, `directoryPlans` every directory plan, and `basePlans` the plans
  # whose BASE is kept in the generation, each with its `base` path. `needsUser`
  # (the system modules) requires `restartUser` for a restart.
  mkEntryAssertions =
    {
      lib,
      pkgs,
      fileGroups,
      directoryPlans,
      basePlans,
      needsUser ? false,
      restartUser ? null,
    }:
    lib.concatMap (
      { format, plans }:
      fileAssertions {
        inherit
          lib
          pkgs
          format
          plans
          ;
      }
    ) fileGroups
    ++ lib.concatMap (
      { plans, ... }:
      restartAssertions {
        inherit
          lib
          pkgs
          plans
          needsUser
          restartUser
          ;
      }
    ) fileGroups
    ++ restartAssertions {
      inherit
        lib
        pkgs
        needsUser
        restartUser
        ;
      plans = directoryPlans;
    }
    ++ baseAssertions {
      inherit lib;
      plans = basePlans;
    };
}
