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
#      `mkSystemdReconciler` over Linux's file builder, and
#      `mkStartPathReconciler` over that;
#   3. in the modules, one call with the entry's arguments (`entryArgs`), then
#      its `reconciler` option.
#   Each attribute, phase and tool lives in the latest builder that has what it
#   needs; the base holds only what every entry has.
# - Attributes. The entry's attributes under its options' own names (`target`,
#   `desired`, `whileRunning`, ...), but for its `args`, which are
#   `configGraftArgs`, since `mkDerivation` passes `args` to its builder. A
#   builder may add attributes of its own, and adds to `readonlyAttributes`
#   (those no phase may change) and `safetyPhases` (those whose override warns);
#   docs/reconciler.md lists every variable a phase reads. The modules read them
#   back, so the derivation is the entry's plan.
# - Phases. As in stdenv, `phases` names what `bin/reconcile` runs, in order;
#   by default the main sequence `guard`, `checkTarget`, `graft`, with the slots
#   `prePhases` before it, `preGraftPhases` before `graft` and `postGraftPhases`
#   after it. Its EXIT trap runs `exitHooks` after a run that succeeded and
#   `failureHooks` after one that failed, as stdenv's `exitHandler` does, and
#   `bin/activate` runs `activatePhases`. Each builder appends its own phases
#   to a slot, and defines the phase and its empty `pre*`/`post*` hooks, which
#   the driver runs around it (a phase never calls `runHook`); a phase is
#   skipped by taking it out of its slot or the sequence, with no `dont*` flag.
#   An attribute is a phase by stdenv's naming, `<name>Phase` with `pre<Name>`
#   and `post<Name>` (`phaseAttrsOf`). A phase calls its tools by name from
#   PATH: this function's inputs, then `runtimeInputs`, to which a platform's
#   builders add its own tools (`pgrep`, `systemctl`, `defaults`), and an
#   override what it needs.
# - Output. Each program is a `writeShellApplication` built from the reconciler's
#   final attributes, so `overrideAttrs` reaches it; the reconciler links them,
#   and a builder's `extraApps` (`mkFileReconciler`'s `decode` and `encode`), into
#   `bin/`, with its DESIRED as `share/desired`.
{
  lib,
  stdenvNoCC,
  writeShellApplication,
  coreutils,
  config-graft-while-running,
  config-graft ? null,
}:
let
  inherit (import ../lib/strings.nix { inherit lib; }) capitalize;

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
  # exit 1). Linux's builder writes its own guard, which cuts each name to
  # pgrep's limit, and Darwin's its own, which adds the quit half of
  # `whileRunning.restart`.
  guardPhase = ''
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
  '';

  ## Attributes

  # What `bin/reconcile` and `bin/activate` set before their text, through
  # `writeShellApplication`'s `runtimeEnv`: every attribute but the phases and
  # those a program does not set (the build's own, and the ones only the modules
  # and the build read), then `whileRunning.skip` as `whileRunningSkip`
  # (`toShellVar` would make the set an associative array, whose values cannot be
  # lists). `desired` is the file the run reads: DESIRED's own store path, or a
  # DESIRED outside the store where it is.
  runtimeEnvOf =
    attrs:
    builtins.removeAttrs attrs (
      [
        "name"
        "active"
        "baseKey"
        "baseLinkPath"
        "isDomain"
        "phases"
        "prePhases"
        "preGraftPhases"
        "postGraftPhases"
        "exitHooks"
        "failureHooks"
        "activatePhases"
        "readonlyAttributes"
        "safetyPhases"
        "runtimeInputs"
        "buildCommand"
        "passthru"
        "meta"
        "preferLocalBuild"
        "allowSubstitutes"
        "__structuredAttrs"
        "finalPackage"
        "overrideAttrs"
      ]
      ++ phaseAttrsOf attrs
      ++ [ "whileRunning" ]
    )
    // {
      whileRunningSkip = attrs.whileRunning.skip;
      # Interpolated, so a path literal is copied into the store.
      desired = if attrs.desired == null then null else "${attrs.desired}";
    };

  ## The build

  # What `bin/reconcile` and `bin/activate` start with, BASE being `$1`: the
  # helpers every phase may call, `info`, `warn` and `run`, which runs a command,
  # or once a phase sets `dryRun` hands it to `dryRunReport` instead, which
  # prints it and which an extension that sets `dryRun` may define again; and
  # the header line before each phase, printed only under `CONFIG_GRAFT_DEBUG`.
  preamble = ''
    base=''${1-}
    dryRun=
    export base dryRun
    info() { printf 'config-graft: %s\n' "$1"; }
    warn() { printf 'config-graft: warning: %s\n' "$1" >&2; }
    run() {
      if [[ -n $dryRun ]]; then
        dryRunReport "$@"
      else
        "$@"
      fi
    }
    dryRunReport() { echo "$@"; }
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
  ];

in
# `__structuredAttrs` lets `whileRunning` be a set. The build only links its
# programs and DESIRED, so it runs locally (`preferLocalBuild`) and is never
# looked up in a binary cache (`allowSubstitutes = false`), which would hold
# nothing for an entry's own derivation. `safetyPhases` names each phase that
# carries a safety rule, and the rule, for the phases the reconciler runs: an
# override that drops one of them is warned about (`modules/lib/entry.nix`).
# Every attribute here is a default the arguments replace, but the lists and
# sets each builder adds to, which take the arguments' after the base's own.
lib.extendMkDerivation {
  constructDrv = stdenvNoCC.mkDerivation;
  extendDrvArgs =
    finalAttrs: args:
    let
      # The reconciler's programs, each a `writeShellApplication`: `reconcile`
      # always, `activate` when `activatePhases` is set, then the builders'
      # `extraApps`. `reconcile` and `activate` start with the attributes,
      # through `runtimeEnv`, whose values are data shellcheck would read as
      # code, so these checks are off for those two programs, phases included:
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
      apps =
        let
          runtimeEnv = runtimeEnvOf finalAttrs;
          app =
            program: text:
            writeShellApplication {
              name = "${finalAttrs.name}-${program}";
              runtimeInputs = tools ++ finalAttrs.runtimeInputs;
              inherit runtimeEnv text;
              excludeShellChecks = [
                "SC2016"
                "SC2054"
                "SC2089"
                "SC2090"
                "SC2100"
              ];
            };
        in
        {
          # The EXIT trap runs `exitHooks` after a run that succeeded, whose
          # status becomes the run's, and `failureHooks` after one that failed,
          # which keeps its own, as stdenv's `exitHandler` does. The attributes
          # turn read-only after the `prePhases`.
          reconcile = app "reconcile" ''
            ${preamble}
            tempFiles=()
            finish() {
              local exitStatus=$?
              set +e
              ${
                let
                  onExit = lib.concatMapStrings (runPhaseText finalAttrs) finalAttrs.exitHooks;
                  onFailure = lib.concatMapStrings (runPhaseText finalAttrs) finalAttrs.failureHooks;
                in
                if onExit != "" && onFailure != "" then
                  "if ((exitStatus == 0)); then\n${onExit}exitStatus=$?\nelse\n${onFailure}fi\n"
                else if onExit != "" then
                  "if ((exitStatus == 0)); then\n${onExit}exitStatus=$?\nfi\n"
                else if onFailure != "" then
                  "if ((exitStatus != 0)); then\n${onFailure}fi\n"
                else
                  ""
              }
              rm -f -- "''${tempFiles[@]}"
              exit "$exitStatus"
            }
            trap finish EXIT
            ${lib.concatMapStrings (runPhaseText finalAttrs) (
              builtins.filter (phase: builtins.elem phase finalAttrs.prePhases) finalAttrs.phases
            )}
            readonly ${lib.concatStringsSep " " finalAttrs.readonlyAttributes}

            ${lib.concatMapStrings (runPhaseText finalAttrs) (
              builtins.filter (phase: !builtins.elem phase finalAttrs.prePhases) finalAttrs.phases
            )}
          '';
        }
        // lib.optionalAttrs (finalAttrs.activatePhases != [ ]) {
          activate = app "activate" (
            preamble
            + "readonly ${lib.concatStringsSep " " finalAttrs.readonlyAttributes}\n"
            + lib.concatMapStrings (runPhaseText finalAttrs) finalAttrs.activatePhases
          );
        }
        // finalAttrs.passthru.extraApps;
      runs =
        phase:
        builtins.elem phase (
          map (name: "${name}Phase") (
            finalAttrs.phases ++ finalAttrs.exitHooks ++ finalAttrs.failureHooks ++ finalAttrs.activatePhases
          )
        );
    in
    {
      name = args.name or "config-graft-reconciler";
      format = args.format or null;
      target = args.target or null;
      desired = args.desired or null;
      configGraftArgs = args.configGraftArgs or [ ];
      whileRunning = {
        skip = [ ];
      }
      // args.whileRunning or { };
      active = args.active or true;
      baseKey = args.baseKey or null;
      baseLinkPath = args.baseLinkPath or null;
      guardPhase = args.guardPhase or guardPhase;
      preGuard = args.preGuard or "";
      postGuard = args.postGuard or "";
      preCheckTarget = args.preCheckTarget or "";
      postCheckTarget = args.postCheckTarget or "";
      preGraft = args.preGraft or "";
      postGraft = args.postGraft or "";
      prePhases = args.prePhases or [ ];
      preGraftPhases = args.preGraftPhases or [ ];
      postGraftPhases = args.postGraftPhases or [ ];
      phases =
        args.phases or (
          finalAttrs.prePhases
          ++ [
            "guard"
            "checkTarget"
          ]
          ++ finalAttrs.preGraftPhases
          ++ [ "graft" ]
          ++ finalAttrs.postGraftPhases
        );
      exitHooks = args.exitHooks or [ ];
      failureHooks = args.failureHooks or [ ];
      activatePhases = args.activatePhases or [ ];
      runtimeInputs = args.runtimeInputs or [ ];
      readonlyAttributes = [
        "target"
        "format"
        "desired"
        "configGraftArgs"
        "whileRunningSkip"
      ]
      ++ args.readonlyAttributes or [ ];
      safetyPhases = lib.filterAttrs (phase: _: runs phase) (
        {
          guardPhase = "leaves the entry alone while a `whileRunning.skip` process runs";
        }
        // args.safetyPhases or { }
      );
      __structuredAttrs = true;
      preferLocalBuild = true;
      allowSubstitutes = false;
      passthru = {
        inherit tools apps;
        inherit hooksOf phaseText phaseAttrsOf;
        extraApps = { };
        exportedAttributes = builtins.attrNames (runtimeEnvOf finalAttrs);
        # DESIRED as the reconciler holds it, which the generation's BASE links.
        desiredCopy = "${finalAttrs.finalPackage}/share/desired";
        # What the generation's BASE tree links, at the entry's `baseLinkPath`.
        baseLink = {
          name = finalAttrs.baseLinkPath;
          path = finalAttrs.finalPackage.desiredCopy;
        };
      }
      // args.passthru or { };
      # Links each program into `bin/` under its own name, and DESIRED as
      # `share/desired`: a link, so a DESIRED outside the store (a NixOS
      # start-path runtime `source`) is never copied into it.
      buildCommand = ''
        mkdir -p "$out/bin" "$out/share"
      ''
      + lib.concatStrings (
        lib.mapAttrsToList (program: drv: ''
          ln -s ${lib.getExe drv} "$out/bin/${program}"
        '') apps
      )
      + lib.optionalString (finalAttrs.desired != null) ''
        ln -s ${lib.escapeShellArg "${finalAttrs.desired}"} "$out/share/desired"
      ''
      + args.buildCommand or "";
    };
}
