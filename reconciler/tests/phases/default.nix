# `checks.<system>.reconciler-phases`: the reconcilers' phases under shellspec.
# A probe is built by one of the reconciler's builders (`reconciler/lib.nix`),
# for each set of extensions a phase comes from, as the modules pick them: a
# file, `cfprefsdDomain` and directory reconciler under the build host's and
# home-manager's; a NixOS file reconciler (`mkSystemdReconciler`), and the start
# path's (`mkStartPathReconciler`); and Darwin's acting as a user. Each ends with
# `testExtension`:
# no `runtimeInputs`, the `setup` phase, a `preSetup` that sources the
# attributes an example sets from `$RECONCILER_ATTRS`, and a `preGuard` that
# runs `$RECONCILER_PRE_GUARD`, for a hook that sets an attribute it must not.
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
  };

  # A probe: what `builder` builds from `args`, with no input but coreutils,
  # then `testExtension`.
  probe =
    builder: args:
    (
      (builder.override {
        config-graft = null;
        config-graft-while-running = null;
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

  nixosFileArgs = {
    systemd = null;
    escapeSystemdExecArgs = lib.escapeShellArgs;
    seedRoot = "/run/config-graft/seeds";
    unit = null;
    basePath = null;
    credentialId = "config-graft-json-probe";
    unprunedDesired = null;
  };

  probes = {
    file = probe (host mkFileReconciler) { };
    domain = probe (host mkCfprefsdReconciler) { };
    directory = probe (host mkDirectoryReconciler) { };
    unitFile = probe mkSystemdReconciler nixosFileArgs;
    startPath = probe mkStartPathReconciler (nixosFileArgs // { config-graft-start-path-seed = null; });
    darwinFile = probe (withDarwin mkFileReconciler) { asUser = "alice"; };
  };

  programs = reconciler.mkReconciler {
    decodePhase = ''
      echo "decode format=$format target=$target resolved=$targetResolved first=$firstApply desired=$desired"
      if [[ -s $original ]]; then
        cut -c 9- "$original" >"$decoded"
      fi
    '';
    encodePhase = ''
      echo "encode in $PWD"
      if grep -q fail "$decoded"; then
        exit 3
      fi
      { printf 'wrapped:'; cat -- "$decoded"; } >"$result"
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
