# `checks.<system>.reconciler-phases`: the reconcilers' phases under shellspec.
# A probe is built by one of the reconciler's builders (`reconciler/lib.nix`),
# for each set of extensions a phase comes from, as the modules pick them: a
# file and directory reconciler under the build host's and home-manager's, and a
# `cfprefsdDomain`'s under Darwin's and home-manager's; a NixOS file reconciler
# (`mkSystemdReconciler`), and the start path's (`mkStartPathReconciler`); and
# Darwin's acting as a user. Each ends with `testExtension`: no `runtimeInputs`,
# the `setup` phase, a `preSetup` that sources the
# attributes an example sets from `$RECONCILER_ATTRS`, a `preGuard` that runs
# `$RECONCILER_PRE_GUARD`, for a hook that sets an attribute it must not, a
# `postGraft`, a `preRecord` and an `onChangePhase` that run
# `$RECONCILER_POST_GRAFT`, `$RECONCILER_PRE_RECORD` and `$RECONCILER_ON_CHANGE`,
# and an `onChangePhase`, a `postOnChange` and a `postRelease` whose last command
# is false, which fails no run.
# Each is given no input but coreutils (`.override`), so the spec's stub tools on
# PATH answer every call. phases_spec.sh runs each probe's own `bin/reconcile`,
# copied into `probes` so kcov measures those files; on a Linux build it is held
# to `coverageFloor` over them. It also runs `programs`' `bin/decode` and
# `bin/encode`, whose phases echo what they were told and wrap or unwrap a
# `wrapped:` prefix.
{ pkgs }:
let
  inherit (pkgs) lib;
  reconciler = import ../../lib.nix {
    inherit lib pkgs;
    config-graft-while-running = null;
    config-graft-base = null;
  };
  inherit (reconciler)
    mkFileReconciler
    mkCfprefsdReconciler
    mkDirectoryReconciler
    withLinux
    withDarwin
    withHomeManager
    mkSystemdReconciler
    mkStartPathReconciler
    ;

  testExtension = _finalAttrs: previousAttrs: {
    runtimeInputs = [ ];
    prePhases = lib.unique (previousAttrs.prePhases ++ [ "setup" ]);
    setupPhase = previousAttrs.setupPhase or "";
    preSetup = ''
      # shellcheck source=/dev/null
      source "$RECONCILER_ATTRS"
    '';
    preGuard = ''
      eval "''${RECONCILER_PRE_GUARD-}"
    '';
    postGraft = ''
      eval "''${RECONCILER_POST_GRAFT-}"
    '';
    preRecord = ''
      eval "''${RECONCILER_PRE_RECORD-}"
    '';
    onChangePhase = ''
      eval "''${RECONCILER_ON_CHANGE-}"
      ${endsFalse}
    '';
    postOnChange = endsFalse;
    postRelease = endsFalse;
  };

  endsFalse = ''[[ -n ''${RECONCILER_UNSET-} ]] && echo "RECONCILER_UNSET is set"'';

  # A probe: what `builder` builds from `args`, with no input but coreutils,
  # then `testExtension`.
  probe =
    builder: args:
    (
      (builder.override {
        config-graft = null;
        config-graft-while-running = null;
        config-graft-base = null;
      })
      args
    ).overrideAttrs
      testExtension;

  # The build host's builder over `builder`, as home-manager builds it.
  host =
    builder:
    withHomeManager (
      if pkgs.stdenv.hostPlatform.isDarwin then withDarwin builder else withLinux builder
    );

  # Not `active`, so the drop-in, which is no program's, names no input.
  nixosFileArgs = {
    active = false;
    systemd = null;
    escapeSystemdExecArgs = lib.escapeShellArgs;
    baseRoot = "/gcroots";
    desiredFrom = null;
    baseLinkPath = "json/probe";
    baseKey = "probe";
    format = "json";
    dryRunPrefix = "config-graft: would run ";
    unit = "app";
    desired = "/unset.json";
    credentialId = "config-graft-json-probe";
  };

  probes = {
    file = probe (host mkFileReconciler) { };
    domain = probe (withHomeManager (withDarwin mkCfprefsdReconciler)) { };
    directory = probe (host mkDirectoryReconciler) { };
    unitFile = probe mkSystemdReconciler nixosFileArgs;
    startPath = probe mkStartPathReconciler (
      nixosFileArgs
      // {
        target = "/unset";
        dryRunPrefix = "";
      }
    );
    darwinFile = probe (withDarwin mkFileReconciler) { asUser = "alice"; };
  };

  # An `onChangePhase` holding only a comment builds too.
  programs = reconciler.mkReconciler {
    onChangePhase = "# Nothing to do.";
    decodePhase = ''
      [[ $1 == "$in" && $2 == "$original" && $1 == "$2" ]]
      echo "decode format=$format target=$target resolved=$targetResolved first=$firstApply desired=$desired"
      if [[ -s $in ]]; then
        cut -c 9- "$in" >"$out"
      fi
    '';
    encodePhase = ''
      [[ $1 == "$in" && $2 == "$original" && $1 != "$2" ]]
      echo "encode in $PWD original=$(cat -- "$2")"
      if grep -q fail "$in"; then
        exit 3
      fi
      { printf 'wrapped:'; cat -- "$in"; } >"$out"
    '';
  };

  # Each probe's `bin/reconcile`, as a file of its own.
  probesTree = pkgs.runCommand "config-graft-reconciler-probes" { } (
    ''
      mkdir "$out"
    ''
    + lib.concatStrings (
      lib.mapAttrsToList (name: drv: ''
        cp ${drv}/bin/reconcile "$out/${name}"
      '') probes
    )
  );
  runShellspec = pkgs.callPackage ../../scripts/build-support/run-shellspec.nix { };
in
pkgs.runCommand "config-graft-reconciler-phases"
  {
    nativeBuildInputs = [
      pkgs.bash
      pkgs.shellspec
    ];
    passthru = {
      probes = probesTree;
      inherit programs;
    };
  }
  (
    runShellspec {
      spec = ./phases_spec.sh;
      specPath = "reconciler/tests/phases/phases_spec.sh";
      copy."reconciler/scripts/spec_helper.sh" = "${../../scripts/spec_helper.sh}";
      preRun = ''
        export RECONCILER_PROBES=${probesTree} RECONCILER_PROGRAMS=${programs}
      '';
      coverageSubject = "${probesTree}";
      coverageFloor = 100;
    }
    + ''
      touch "$out"
    ''
  )
