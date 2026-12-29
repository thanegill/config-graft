# `checks.<system>.reconciler-phases`: the reconcilers' phases under shellspec.
# A probe is built by one of the reconciler's builders (`reconciler/lib.nix`),
# for each stack of builders a phase comes from, as the modules pick them: a
# file and directory reconciler under the build host's and home-manager's, and a
# `cfprefsdDomain`'s under Darwin's and home-manager's; a NixOS file reconciler,
# and a unit entry's (`mkSystemdReconciler`); and Darwin's acting as a user. Each
# ends with `testExtension`: no `runtimeInputs`, a prologue that first sources the
# attributes an example sets from `$RECONCILER_ATTRS`, a `preGuard` that runs
# `$RECONCILER_PRE_GUARD`, for a hook that sets an attribute it must not, a
# `postGraft`, a `preRecord`, a `reloadPhase` and a `postRelease` that run
# `$RECONCILER_POST_GRAFT`, `$RECONCILER_PRE_RECORD`, `$RECONCILER_RELOAD` and
# `$RECONCILER_POST_RELEASE`, and a `reloadPhase`, a `postReload` and a
# `postRelease` whose last command is false, which fails no run. A Darwin probe
# has a `quitPhase`, which an example runs by setting `restartIfChanged`, as an
# entry that sets it does. The NixOS probes' `releasePhase`, empty for them
# otherwise, runs `$RECONCILER_RELEASE`.
# Each is given no input (`.override`), so the spec's stub tools on PATH answer
# every call. phases_spec.sh runs each probe's own `bin/reconcile`,
# copied into `probes` so kcov measures those files; on a Linux build it is held
# to `coverageFloor` over them. It also runs `programs`' `bin/decode` and
# `bin/encode`, whose phases echo what they were told and wrap or unwrap a
# `wrapped:` prefix.
{ pkgs }:
let
  inherit (pkgs) lib;
  reconciler = import ../../lib.nix {
    inherit lib pkgs;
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
    ;

  testExtension = old: {
    runtimeInputs = [ ];
    passthru = old.passthru // {
      prologue = ''
        # shellcheck source=/dev/null
        source "$RECONCILER_ATTRS"
      ''
      + old.passthru.prologue;
    };
    preGuard = ''
      eval "''${RECONCILER_PRE_GUARD-}"
    '';
    postGraft = ''
      eval "''${RECONCILER_POST_GRAFT-}"
    '';
    preRecord = ''
      eval "''${RECONCILER_PRE_RECORD-}"
    '';
    reloadPhase = ''
      eval "''${RECONCILER_RELOAD-}"
      ${endsFalse}
    '';
    postReload = endsFalse;
    postRelease = ''
      eval "''${RECONCILER_POST_RELEASE-}"
      ${endsFalse}
    '';
    quitPhase = lib.optionalString (old.quitPhase != "") ''
      if ((''${#restartIfChanged[@]} > 0)); then
        ${old.quitPhase}
      fi
    '';
  };

  endsFalse = ''[[ -n ''${RECONCILER_UNSET-} ]] && echo "RECONCILER_UNSET is set"'';

  # A probe: what `builder` builds from `args`, with no input, then
  # `testExtension`.
  probe =
    builder: args:
    (
      (builder.override {
        coreutils = null;
        config-graft = null;
        config-graft-base = null;
      })
        args
    ).overrideAttrs
      testExtension;

  releasePhase = ''
    eval "''${RECONCILER_RELEASE-}"
  '';

  darwinArgs = {
    asUser = "alice";
    restartIfChanged = [ "com.example.App" ];
  };

  # The build host's builder over `builder`, as home-manager builds it.
  host =
    builder:
    withHomeManager (
      if pkgs.stdenv.hostPlatform.isDarwin then withDarwin builder else withLinux builder
    );

  probes = {
    file = probe (host mkFileReconciler) { };
    domain = probe (withHomeManager (withDarwin mkCfprefsdReconciler)) darwinArgs;
    directory = probe (host mkDirectoryReconciler) { };
    linuxFile = probe (withLinux mkFileReconciler) {
      dryRunPrefix = "config-graft: would run ";
      inherit releasePhase;
    };
    # Not `active`, so the drop-in, which is no program's, names no input.
    unit = probe mkSystemdReconciler {
      active = false;
      systemd = null;
      escapeSystemdExecArgs = lib.escapeShellArgs;
      startDirectory = "/start";
      baseRoot = "/gcroots";
      runtimeBaseRoot = "/runtime-base";
      desiredFrom = null;
      baseLinkPath = "json/probe";
      baseKey = "probe";
      format = "json";
      unit = "app";
      target = "/unset";
      desired = "/unset.json";
      inherit releasePhase;
    };
    darwinFile = probe (withDarwin mkFileReconciler) darwinArgs;
  };

  # A `reloadPhase` holding only a comment builds too.
  programs = reconciler.mkReconciler {
    reloadPhase = "# Nothing to do.";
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
