# `checks.<system>.reconciler-phases`: the reconcilers' phases under shellspec.
# A probe is built by one of the reconciler's builders (`reconciler/lib.nix`),
# for each set of extensions a phase comes from: a
# file, `cfprefsdDomain` and directory reconciler. Each ends with
# `testExtension`:
# no `runtimeInputs`, the `setup` phase, a `preSetup` that sources the
# attributes an example sets from `$RECONCILER_ATTRS`, and a `preGuard` that
# runs `$RECONCILER_PRE_GUARD`, for a hook that sets an attribute it must not.
# Each is given no input but coreutils (`.override`), so the spec's stub tools on
# PATH answer every call. phases_spec.sh runs each probe's own `bin/reconcile`,
# copied into `probes` so kcov measures those files; on a Linux build it is held
# to `coverageFloor` over them.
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
  };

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

  probes = {
    file = probe mkFileReconciler { };
    domain = probe mkCfprefsdReconciler { };
    directory = probe mkDirectoryReconciler { };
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
    passthru.probes = probesTree;
  }
  (
    runShellspec {
      spec = ./phases_spec.sh;
      specPath = "reconciler/tests/phases/phases_spec.sh";
      copy."reconciler/scripts/spec_helper.sh" = "${../../scripts/spec_helper.sh}";
      preRun = ''
        export RECONCILER_PROBES=${probesTree}
      '';
      coverageSubject = "${probesTree}";
      coverageFloor = 100;
    }
    + ''
      touch "$out"
    ''
  )
