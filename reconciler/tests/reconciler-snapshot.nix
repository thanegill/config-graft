# `checks.<system>.reconciler-snapshot`: what each level of the reconciler makes
# of the base, diffed against reconciler-snapshot.json, as module-snapshot.json
# is for the modules. For each builder the modules call (a file, domain and
# directory reconciler, and a file one under each platform's), it records
# the attributes that differ from the base's, the inputs (`tools`) by name,
# every phase and hook that is set, and the order each program runs its phases
# in (`runs`). It evaluates for x86_64-linux whatever the
# host, so one file serves every check; store hashes are a placeholder.
{
  lib,
  pkgs,
  linuxPkgs,
}:
let
  reconciler = import ../lib.nix {
    inherit lib;
    pkgs = linuxPkgs;
    inherit
      (import ../scripts {
        pkgs = linuxPkgs;
        runSpecs = false;
      })
      config-graft-while-running
      config-graft-base
      ;
  };
  inherit (reconciler)
    mkBaseReconciler
    mkFileReconciler
    mkCfprefsdReconciler
    mkDirectoryReconciler
    withLinux
    withDarwin
    withHomeManager
    mkNixosFileReconciler
    mkSystemdReconciler
    mkStartPathReconciler
    ;
  base = mkBaseReconciler { };
  inherit (base) phaseAttrsOf;

  withoutStoreHashes =
    text:
    lib.concatMapStrings (piece: if builtins.isList piece then "/nix/store/<hash>-" else piece) (
      builtins.split "/nix/store/[0-9a-z]{32}-" text
    );

  # Derivations become their store paths, strings lose their context and store
  # hashes, and multi-line text becomes a list of lines.
  withoutContext =
    value:
    if lib.isDerivation value then
      withoutStoreHashes (builtins.unsafeDiscardStringContext "${value}")
    else if builtins.isString value then
      let
        text = withoutStoreHashes (builtins.unsafeDiscardStringContext value);
      in
      if lib.hasInfix "\n" text then lib.splitString "\n" text else text
    else if builtins.isList value then
      map withoutContext value
    else if builtins.isAttrs value then
      builtins.mapAttrs (_: withoutContext) value
    else
      value;

  buildAttrs = [
    "buildCommand"
    "args"
    "builder"
    "stdenv"
    "system"
  ];

  record =
    drv:
    let
      phaseAttrs = phaseAttrsOf drv.drvAttrs;
    in
    {
      attributes = lib.filterAttrs (
        name: value:
        !(builtins.elem name (buildAttrs ++ phaseAttrs)) && (base.drvAttrs.${name} or null) != value
      ) drv.drvAttrs;
      tools = map lib.getName drv.tools;
      phases = lib.filterAttrs (name: value: builtins.elem name phaseAttrs && value != "") drv.drvAttrs;
      runs = {
        reconcile = drv.phases;
        inherit (drv) exitHooks failureHooks;
      };
    };

  nixosArgs = {
    systemd = "/systemd";
    escapeSystemdExecArgs = lib.escapeShellArgs;
    baseRoot = "/gcroots";
    baseLinkPath = "json/app.json";
    unit = "app";
    basePath = "/srv/.app.json.config-graft-base";
    credentialId = "config-graft-json-app";
    createIfMissing = false;
  };

  # What each builder makes, as the modules call them.
  recorded = {
    inherit base;
    file = mkFileReconciler { };
    domain = mkCfprefsdReconciler { };
    directory = mkDirectoryReconciler { };
    homeManager = withHomeManager (withLinux mkFileReconciler) { };
    darwin = withDarwin mkFileReconciler { asUser = "alice"; };
    nixosFile = mkNixosFileReconciler { inherit (nixosArgs) basePath; };
    nixosActivation = mkSystemdReconciler nixosArgs;
    nixosStartPath = mkStartPathReconciler nixosArgs;
  };

  generated = (pkgs.formats.json { }).generate "reconciler-snapshot.json" (
    withoutContext (lib.mapAttrs (_: record) recorded)
  );

  regenerate = ''cat "$(nix build --no-link --print-out-paths ".#checks.$(nix config show system).reconciler-snapshot.json")" > reconciler/tests/reconciler-snapshot.json'';
in
pkgs.runCommand "config-graft-reconciler-snapshot" { passthru.json = generated; } ''
  if ! diff -u ${./reconciler-snapshot.json} ${generated}; then
    echo "reconciler/tests/reconciler-snapshot.json does not match what the reconciler makes (diff above)."
    echo "If the change is intended, regenerate it and commit the diff:"
    echo ${lib.escapeShellArg "  ${regenerate}"}
    exit 1
  fi
  touch $out
''
