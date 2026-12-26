# An entry's reconciler: one `stdenvNoCC` derivation that reconciles one entry,
# made by the base builder every module shares (`mkBaseReconciler`). This file
# is a callPackage-style function of the packages this flake provides that
# every reconciler runs, so `.override` swaps one of them (the entry's
# config-graft), and it returns a builder made with `lib.extendMkDerivation`.
#
# - Builders. A reconciler is made by a builder over this one, each made with
#   `lib.extendMkDerivation` over the one below, as nixpkgs' `buildPythonPackage`
#   is over `stdenv.mkDerivation`, its `extendDrvArgs` in its own file and no
#   case on kind or platform inside any of them (`lib.nix`):
#   1. a format's over the base (`formats/`): `mkFileReconciler`,
#      `mkCfprefsdReconciler`, `mkDirectoryReconciler`;
#   2. a platform's over a format's (`platforms/`): `withLinux`, `withDarwin`;
#      home-manager's over a platform's (`withHomeManager`); NixOS's
#      `mkSystemdReconciler` over Linux's file builder and
#      `mkStartPathReconciler` over that;
#   3. in the modules, one call with the entry's arguments (`entryArgs`), then
#      its `reconciler` option.
#   Each attribute, phase and tool lives in the latest builder that has what it
#   needs; the base holds only what every entry has.
# - Attributes. The entry's attributes under its options' own names (`target`,
#   `desired`, `whileRunning`, ...), but for its `args`, which are
#   `configGraftArgs`, since `mkDerivation` passes `args` to its builder. A
#   builder may add attributes of its own, and adds to `readonlyAttributes`
#   (those no phase may change); docs/reconciler.md lists every variable a phase
#   reads. The modules read them back, so the derivation is the entry's plan.
# - Phases. As in stdenv, `phases` names what `bin/reconcile` runs, in order; by
#   default the slot `prePhases`, `checkPhases` (`guard`, to which a unit entry
#   adds `checkUnit`), `checkTarget`, `base`, the slot `preGraftPhases` (Darwin's
#   `quit`), `graft`, the slot `postGraftPhases`, `record`, `onChange` when
#   its phase is set, and the slot `postPhases`. Its EXIT trap runs `exitHooks`
#   after a run that succeeded and `failureHooks` after one that failed, as
#   stdenv's `exitHandler` does. Each builder adds its own phases to a slot, or
#   sets `checkPhases` as a whole, and defines the phase and its empty
#   `pre*`/`post*` hooks, which the driver runs around it (a phase never calls
#   `runHook`); a phase is skipped by taking it out of its list, with no `dont*`
#   flag. A listed phase no attribute defines fails the evaluation.
#   An attribute is a phase by stdenv's naming, `<name>Phase` with `pre<Name>`
#   and `post<Name>` (`phaseAttrsOf`). A phase calls its tools by name from
#   PATH: this function's inputs, then `runtimeInputs`, to which a platform's
#   builders add its own tools (`pgrep`, `systemctl`, `defaults`), and an
#   override what it needs.
# - Dry run. `bin/reconcile`'s second argument may be `--dry-run`, which every
#   reconciler takes: it is read before any phase, so no override can drop it.
#   `run` then reports each command instead, after `dryRunPrefix`.
# - BASE. The program's first argument is a link, whose `base` is what was last
#   applied, and whose `target` is what it was applied to: the `base` phase reads
#   it, and `record`, after the graft, points it at this run's (`baseRecord`), so
#   a run that skips, fails or is dry leaves it as it was. `base` is DESIRED, or
#   `nextBase` when the caller keeps keys of it from ever being pruned. A link for
#   another target is no BASE, since what was applied there says nothing about
#   this one. Without the argument there is no BASE, and nothing is recorded.
# - Output. Each program is a `writeShellApplication` built from the reconciler's
#   final attributes, so `overrideAttrs` reaches it; the reconciler links them,
#   and a builder's `extraApps` (`mkFileReconciler`'s `decode` and `encode`), into
#   `bin/`.
{
  lib,
  stdenvNoCC,
  writeShellApplication,
  coreutils,
  config-graft-while-running,
  config-graft-base,
  config-graft ? null,
  runCommandLocal,
}:
let
  inherit ((import ../lib { inherit lib; }).strings) capitalize;

  # A phase's attributes: its `pre*` hook, itself and its `post*` hook.
  hooksOf = phase: [
    "pre${capitalize phase}"
    "${phase}Phase"
    "post${capitalize phase}"
  ];

  # The phase attributes in `attrs`, by stdenv's naming: each `<name>Phase`, and
  # its `pre<Name>` and `post<Name>`.
  phaseAttrsOf =
    attrs:
    builtins.concatMap (attr: hooksOf (lib.removeSuffix "Phase" attr)) (
      builtins.filter (lib.hasSuffix "Phase") (builtins.attrNames attrs)
    );

  # A phase with its hooks around it, each that is set.
  phaseText =
    attrs: phase:
    lib.concatMapStrings (
      attr: lib.optionalString ((attrs.${attr} or "") != "") (lib.removeSuffix "\n" attrs.${attr} + "\n")
    ) (hooksOf phase);

  # `whileRunning.skip`: skip the entry while a listed process runs (the guard's
  # exit 1). `pgrepNameLimit` cuts each name to what the platform's pgrep
  # matches; empty, as here, cuts none.
  guardPhase = ''
    if ((''${#whileRunningSkip[@]} > 0)); then
      skipStatus=0
      config-graft-while-running skip --entry "$target" --pgrep "$(command -v pgrep)" \
        ''${pgrepNameLimit:+--name-limit "$pgrepNameLimit"} -- "''${whileRunningSkip[@]}" || skipStatus=$?
      if ((skipStatus == 1)); then
        exit 0
      elif ((skipStatus != 0)); then
        exit "$skipStatus"
      fi
    fi
  '';

  # The BASE link's `base`, when it was applied to this target. `read` keeps the
  # newlines a target may end in, which `$(...)` would drop. One with no `base`
  # is left by a DESIRED outside the store, whose BASE is not the link's to give.
  linkedBasePhase = ''
    if [[ -z $base && -L $baseLink ]]; then
      baseTarget=
      IFS= read -r -d ''' baseTarget 2>/dev/null <"$baseLink/target" || true
      baseTarget=''${baseTarget%$'\n'}
      if [[ ! -e $baseLink ]]; then
        warn "Pruning nothing from $target: what was last applied, $baseLink/base, is gone from the Nix store"
      elif [[ $baseTarget != "$target" ]]; then
        info "Starting fresh on $target: this entry last applied to ''${baseTarget:-another target}"
      elif [[ ! -e $baseLink/base ]]; then
        info "Pruning nothing from $target: what was last applied came from outside the Nix store"
      else
        base=$baseLink/base
      fi
    fi
  '';

  # Clears `changed` when the merge would change nothing. The graft is skipped
  # then, so that an app saving in between cannot make it change what the check did
  # not, and a later check never sets `changed` again. A check that fails (neither
  # 0 nor 3) is no answer: `changed` stays set, and the graft fails by itself,
  # unless the phase goes by `checkStatus` first (Darwin's `quitPhase`). What it
  # printed is shown only when there is no graft to print it.
  detectChange = mergeCommand: ''
    if [[ -n $changed ]]; then
      checkStatus=0
      checkErrors=$(${mergeCommand} --check 2>&1 >/dev/null) || checkStatus=$?
      if ((checkStatus == 0)); then
        changed=
        if [[ -n $checkErrors ]]; then
          printf '%s\n' "$checkErrors" >&2
        fi
      fi
    fi
  '';

  # The attributes that name phases.
  phaseLists = [
    "prePhases"
    "checkPhases"
    "preGraftPhases"
    "postGraftPhases"
    "postPhases"
    "phases"
    "exitHooks"
    "failureHooks"
  ];

  ## Attributes

  # What `bin/reconcile` sets before its text, through
  # `writeShellApplication`'s `runtimeEnv`: every attribute but the phases,
  # those only the modules and the build read, and stdenv's own
  # (`stdenvAttributes`), then `whileRunning.skip` as `whileRunningSkip`
  # (`toShellVar` would make the set an associative array, whose values cannot be
  # lists). `desired` is the file the run reads: DESIRED's own store path, or a
  # DESIRED outside the store where it is.
  #
  # Of stdenv's, by nixpkgs' manual, a phase would find the build's value under a
  # name it may use itself (`src`, `out`), and every tool of `nativeBuildInputs`
  # would become a runtime dependency.
  stdenvAttributes = [
    "name"
    "pname"
    "version"
    "src"
    "srcs"
    "sourceRoot"
    "unpackCmd"
    "patches"
    "env"
    "passthru"
    "meta"
    "pos"
    "outputs"
    "separateDebugInfo"
    "buildCommand"
    "buildCommandPath"
    "passAsFile"
    "strictDeps"
    "enableParallelBuilding"
    "depsBuildBuild"
    "depsBuildBuildPropagated"
    "nativeBuildInputs"
    "propagatedNativeBuildInputs"
    "depsBuildTarget"
    "depsBuildTargetPropagated"
    "depsHostHost"
    "depsHostHostPropagated"
    "buildInputs"
    "propagatedBuildInputs"
    "depsTargetTarget"
    "depsTargetTargetPropagated"
    "configureFlags"
    "cmakeFlags"
    "mesonFlags"
    "makeFlags"
    "buildFlags"
    "installFlags"
    "checkFlags"
    "installCheckFlags"
    "doCheck"
    "doInstallCheck"
    "checkInputs"
    "nativeCheckInputs"
    "installCheckInputs"
    "nativeInstallCheckInputs"
    "hardeningEnable"
    "hardeningDisable"
    "sandboxProfile"
    "propagatedSandboxProfile"
    "requiredSystemFeatures"
    "allowedReferences"
    "allowedRequisites"
    "disallowedReferences"
    "disallowedRequisites"
    "exportReferencesGraph"
    "impureEnvVars"
    "preferLocalBuild"
    "allowSubstitutes"
    "outputHash"
    "outputHashAlgo"
    "outputHashMode"
    "__structuredAttrs"
    "__darwinAllowLocalNetworking"
    "__impureHostDeps"
    "__contentAddressed"
    "finalPackage"
    "overrideAttrs"
  ];

  runtimeEnvOf =
    attrs:
    builtins.removeAttrs attrs (
      stdenvAttributes
      ++ builtins.filter (lib.hasPrefix "dont") (builtins.attrNames attrs)
      ++ [
        "active"
        "baseKey"
        "baseLinkPath"
        "nextBase"
        "isDomain"
        "readonlyAttributes"
        "runtimeInputs"
      ]
      ++ phaseLists
      ++ phaseAttrsOf attrs
      ++ [ "whileRunning" ]
    )
    // {
      whileRunningSkip = attrs.whileRunning.skip;
      # Interpolated, so a path literal is copied into the store.
      desired = if attrs.desired == null then null else "${attrs.desired}";
    };

  ## The build

  # What `bin/reconcile` starts with, `$1` being the link it keeps BASE in, or
  # nothing, and `$2` `--dry-run` on a dry run. Anything else is refused, or a
  # lone `--dry-run`, taken as the link, or a misspelt one would be a real run.
  # `changed` is whether the merge changes the target, until a phase finds that it
  # does not.
  # Then the helpers every phase may call, `info`, `warn` and `run`, which runs a
  # command, or on a dry run prints it after `dryRunPrefix`; and the header line
  # before each phase, printed only under `CONFIG_GRAFT_DEBUG`.
  preamble = ''
    if [[ ''${1-} == -* || (-n ''${2-} && $2 != --dry-run) || $# -gt 2 ]]; then
      printf 'config-graft: unexpected arguments: %s; usage: %s [<link> [--dry-run]]\n' "$*" "$0" >&2
      exit 2
    fi
    baseLink=''${1-}
    base=
    changed=1
    dryRun=
    if [[ ''${2-} == --dry-run ]]; then
      dryRun=1
    fi
    readonly dryRun
    export base baseLink changed dryRun
    info() { printf 'config-graft: %s\n' "$1"; }
    warn() { printf 'config-graft: warning: %s\n' "$1" >&2; }
    run() {
      if [[ -n $dryRun ]]; then
        printf '%s%s\n' "$dryRunPrefix" "$*"
      else
        "$@"
      fi
    }
    runningPhase() {
      if [[ -n ''${CONFIG_GRAFT_DEBUG-} ]]; then
        printf 'config-graft: running %s\n' "$1"
      fi
    }
  '';

  # A phase as a program runs it: its header, then its text with its hooks.
  runPhaseText = attrs: phase: "runningPhase ${phase}\n" + phaseText attrs phase;

  # This function's inputs that are set, on every program's PATH ahead of
  # `runtimeInputs`.
  tools = builtins.filter (tool: tool != null) [
    coreutils
    config-graft
    config-graft-while-running
    config-graft-base
  ];

in
# `__structuredAttrs` lets `whileRunning` be a set. The build only links its
# programs and DESIRED, so it runs locally (`preferLocalBuild`) and is never
# looked up in a binary cache (`allowSubstitutes = false`), which would hold
# nothing for an entry's own derivation. Every attribute here is a default the
# arguments replace, but the lists and sets each builder adds to, which take the
# arguments' after the base's own.
lib.extendMkDerivation {
  constructDrv = stdenvNoCC.mkDerivation;
  extendDrvArgs =
    finalAttrs: args:
    let
      # An entry whose `onChangePhase` is empty does not run the phase, so its merge
      # looks for no change either.
      runsOnChange = builtins.elem "onChange" finalAttrs.phases;
      # `onChangePhase` runs only once the target changed, and the EXIT trap may have
      # to run it, so it is the function `runOnChange`, and this is in its place.
      phaseTextOf = runPhaseText (
        finalAttrs
        // {
          onChangePhase = ''
            if [[ -n $changed && -n $dryRun ]]; then
              info "Would run onChange for $target"
            elif [[ -n $changed ]]; then
              runOnChange
            fi
          '';
        }
      );
      # The reconciler's programs, each a `writeShellApplication`: `reconcile`
      # always, then the builders' `extraApps`. `reconcile` starts with the
      # attributes, through `runtimeEnv`, whose values are data shellcheck would
      # read as code, so these checks are off for it, phases included:
      # - SC2054: `toShellVar` writes a list element holding a comma bare, which
      #   reads as a comma-separated array (`--merge-key` `name,id`);
      # - SC2100: it writes a value holding a `-` bare, which reads as
      #   arithmetic (`target-dir`);
      # - SC2016: it single-quotes a value holding a `$`, which reads as an
      #   expansion that will not happen (an entry named `$HOME.json`);
      # - SC2089 and SC2090: it single-quotes a value holding a quote or a
      #   backslash, which reads as quoting meant for a later command.
      # `readonlyAttributes` are read-only once the `prePhases` have run (a
      # start path's `setup` sets `desired` from its credential); `base` is not
      # among them, since `basePhase` sets it.
      apps = {
        # The EXIT trap runs `exitHooks` after a run that succeeded, whose
        # failure becomes the run's, and `failureHooks` after one that failed,
        # which keeps its own status, as stdenv's `exitHandler` does. Each hook
        # runs whatever an earlier one did, and what fails one is what errexit
        # would stop at, which is when an ERR trap runs: never a last command that
        # is a false `&&`, for which the phases end in `:` too. Before them, an
        # `onChangePhase` the run still owes (`onChangeDue`) runs, whatever ended
        # the run, since the next one sees no change: in a subshell, for errexit to
        # end it alone, whose temporary files are its own. The attributes turn
        # read-only after the `prePhases`.
        reconcile = writeShellApplication {
          name = "${finalAttrs.name}-reconcile";
          runtimeInputs = tools ++ finalAttrs.runtimeInputs;
          runtimeEnv = runtimeEnvOf finalAttrs;
          excludeShellChecks = [
            "SC2016"
            "SC2054"
            "SC2089"
            "SC2090"
            "SC2100"
          ];
          text = ''
            ${preamble}
            tempFiles=()
            # To shellcheck, an `onChangePhase` or last hook that always exits keeps
            # what follows it, and the trap, from ever running.
            ${lib.optionalString runsOnChange ''
              runOnChange() {
                onChangeDue=
                ${finalAttrs.onChangePhase}
                # shellcheck disable=SC2317
                :
              }
              # shellcheck disable=SC2329
              ownTempFiles() {
                tempFiles=()
                trap 'rm -f -- "''${tempFiles[@]}"' EXIT
              }
            ''}
            # shellcheck disable=SC2329
            finish() {
              local exitStatus=$? hookStatus=0
              set +e
              ${lib.optionalString runsOnChange ''
                if [[ -n ''${onChangeDue-} && -z $dryRun ]]; then
                  runningPhase onChange
                  (ownTempFiles; set -e; runOnChange)
                  exitStatus=$((exitStatus ? exitStatus : $?))
                fi
              ''}
              trap 'hookStatus=$((hookStatus ? hookStatus : $?))' ERR
              ${
                let
                  onExit = lib.concatMapStrings phaseTextOf finalAttrs.exitHooks;
                  onFailure = lib.concatMapStrings phaseTextOf finalAttrs.failureHooks;
                in
                lib.optionalString (onExit != "") "if ((exitStatus == 0)); then\n${onExit}fi\n"
                + lib.optionalString (onFailure != "") "if ((exitStatus != 0)); then\n${onFailure}fi\n"
              }
              exitStatus=$((exitStatus ? exitStatus : hookStatus))
              rm -f -- "''${tempFiles[@]}"
              exit "$exitStatus"
            }
            trap finish EXIT
            ${lib.concatMapStrings phaseTextOf (
              builtins.filter (phase: builtins.elem phase finalAttrs.prePhases) finalAttrs.phases
            )}
            readonly ${lib.concatStringsSep " " finalAttrs.readonlyAttributes}

            ${lib.concatMapStrings phaseTextOf (
              builtins.filter (phase: !builtins.elem phase finalAttrs.prePhases) finalAttrs.phases
            )}
            # shellcheck disable=SC2317
            :
          '';
        };
      }
      // finalAttrs.passthru.extraApps;
      undefinedPhases = lib.concatMap (
        list:
        map (phase: "`${phase}` in `${list}`") (
          builtins.filter (phase: !(finalAttrs ? "${phase}Phase")) finalAttrs.${list}
        )
      ) phaseLists;
    in
    {
      name = args.name or "config-graft-reconciler";
      format = args.format or null;
      target = args.target or null;
      desired = args.desired or null;
      # What the next run takes as BASE once this one has applied DESIRED: DESIRED
      # when null, or DESIRED less the keys no later run may prune.
      nextBase = args.nextBase or null;
      # What the link points at then: a store directory whose `base` links to it,
      # whose `target` holds the target as the entry spells it, and whose `entry`,
      # for a builder that sets `entryHash` (`platforms/systemd.nix`), holds that.
      # One of its own, since a program naming the reconciler that holds it would be
      # a cycle, and a whole store path, since `nix-store --add-root` drops what
      # follows one, as in a `source` of "${pkg}/etc/app.json". A DESIRED outside
      # the store, whose contents nothing here can keep, leaves no `base`, so that
      # the link never says an older one was applied last.
      baseRecord =
        let
          applied = if finalAttrs.nextBase != null then finalAttrs.nextBase else finalAttrs.desired;
          entryHash = finalAttrs.passthru.entryHash or null;
        in
        if applied == null then
          null
        else
          runCommandLocal "${finalAttrs.name}-base"
            {
              base = lib.optionalString (lib.types.pathInStore.check "${applied}") "${applied}";
              inherit (finalAttrs) target;
              inherit entryHash;
            }
            ''
              mkdir "$out"
              if [[ -n $base ]]; then
                ln -s "$base" "$out/base"
              fi
              printf '%s\n' "$target" >"$out/target"
              ${lib.optionalString (entryHash != null) ''printf '%s\n' "$entryHash" >"$out/entry"''}
            '';
      configGraftArgs = args.configGraftArgs or [ ];
      whileRunning = {
        skip = [ ];
      }
      // args.whileRunning or { };
      pgrepNameLimit = args.pgrepNameLimit or "";
      dryRunPrefix = args.dryRunPrefix or "";
      active = args.active or true;
      baseKey = args.baseKey or null;
      baseLinkPath = args.baseLinkPath or null;
      guardPhase = args.guardPhase or guardPhase;
      preGuard = args.preGuard or "";
      postGuard = args.postGuard or "";
      preCheckTarget = args.preCheckTarget or "";
      postCheckTarget = args.postCheckTarget or "";
      basePhase = args.basePhase or linkedBasePhase;
      preBase = args.preBase or "";
      postBase = args.postBase or "";
      recordPhase =
        args.recordPhase or ''
          if [[ -n $baseLink && -n $baseRecord ]]; then
            run config-graft-base record --link "$baseLink" --base "$baseRecord"
          fi
        '';
      preRecord = args.preRecord or "";
      postRecord = args.postRecord or "";
      preGraft = args.preGraft or "";
      postGraft = args.postGraft or "";
      onChangePhase = args.onChangePhase or "";
      preOnChange = args.preOnChange or "";
      postOnChange = args.postOnChange or "";
      prePhases = args.prePhases or [ ];
      checkPhases = args.checkPhases or [ "guard" ];
      preGraftPhases = args.preGraftPhases or [ ];
      postGraftPhases = args.postGraftPhases or [ ];
      postPhases = args.postPhases or [ ];
      phases =
        args.phases or (
          finalAttrs.prePhases
          ++ finalAttrs.checkPhases
          ++ [
            "checkTarget"
            "base"
          ]
          ++ finalAttrs.preGraftPhases
          ++ [ "graft" ]
          ++ finalAttrs.postGraftPhases
          ++ [ "record" ]
          ++ lib.optional (finalAttrs.onChangePhase != "") "onChange"
          ++ finalAttrs.postPhases
        );
      exitHooks = args.exitHooks or [ ];
      failureHooks = args.failureHooks or [ ];
      runtimeInputs = args.runtimeInputs or [ ];
      readonlyAttributes = [
        "target"
        "format"
        "desired"
        "configGraftArgs"
        "whileRunningSkip"
        "baseLink"
        "baseRecord"
      ]
      ++ args.readonlyAttributes or [ ];
      __structuredAttrs = true;
      preferLocalBuild = true;
      allowSubstitutes = false;
      passthru = {
        inherit tools apps;
        inherit
          hooksOf
          phaseText
          phaseAttrsOf
          phaseLists
          linkedBasePhase
          config-graft-base
          ;
        detectChange = detectChange finalAttrs.passthru.mergeCommand;
        # What a graft phase starts with.
        beforeGraft = lib.optionalString runsOnChange finalAttrs.passthru.detectChange;
        # What the phase that changes the target does right after it.
        afterChange = lib.optionalString runsOnChange "onChangeDue=1";
        extraApps = { };
        exportedAttributes = builtins.attrNames (runtimeEnvOf finalAttrs);
      }
      // args.passthru or { };
      # Links each program into `bin/` under its own name.
      buildCommand =
        lib.throwIf (undefinedPhases != [ ])
          "${finalAttrs.name} lists a phase no attribute defines: ${lib.concatStringsSep ", " undefinedPhases}. Set its `<name>Phase`, or take it out of the list."
          ''
            # Phase names, which stdenv would run as commands once the build ends.
            exitHooks=() failureHooks=()
            mkdir -p "$out/bin"
          ''
        + lib.concatStrings (
          lib.mapAttrsToList (program: drv: ''
            ln -s ${lib.getExe drv} "$out/bin/${program}"
          '') apps
        )
        + args.buildCommand or "";
    };
}
