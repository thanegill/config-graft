# Nix-side tests for the modules, exposed as flake `checks` so `nix flake
# check` runs them. `cargo test` covers the engine; nothing there exercises the
# module's own decisions, so a wrong `binary` default or a re-gated
# `--plist-format binary` would reintroduce issue #33 with the Rust suite fully
# green (the engine's floor never runs on a binary write).
#
# Almost everything here is a pure evaluation of `lib/`, so the assertions read
# as plain expected/actual. `binaryTargetRun`, `homeFileMigrationRun`,
# `homeBaseRun`, `mergeKeyRun`, `argsRun`, `xmlCommentRun`, `xmlRun`,
# `xmlSourceRun`, `xmlDoctypeRun`, `domainRuns`, `runningRuns`, `restartRuns`,
# `meetingBarRun`, `failingSystemRun`, `systemBaseRun`, `movedTargetRun`,
# `caseRenameRun`, `movedBasePathRun`, `spacedSourceRun`,
# `removeRuns`, `unitRun`, `createRuns`, `guardRun`, `leftoverRun`, `enterRun`,
# `unrecordedRun`, `dryActivateRun`, `keepRun`, `keepSkippedRun`,
# `keepSourceRun`, `keepStartRun`, `keepDomainRun`, `spacedNameRun` and
# `reconcilerOptionRun` are the exceptions: they run the generated script (for
# `unitRun`, `unrecordedRun`, `keepSourceRun` and `keepStartRun`, the drop-in's
# `ExecStartPre=` lines), with the real binary, against files the builder makes. `yamlDefaultRun` runs the real binary
# itself, on the DESIRED the module generates. A `systemdService` entry inside
# systemd is vm-units.nix's, a VM test. `hmActivation` evaluates the
# home-manager module itself, with home-manager's own pieces stubbed,
# `homeBaseRun` runs its activation, `failingSystemRun` the system module
# itself, `systemBaseRun` and `meetingBarRun` the NixOS and nix-darwin modules, and
# `realNixosConfig` the NixOS module in a real NixOS evaluation.
#
# harness.nix holds the shared helpers; each other file is one area and returns
# its bindings and its `cases`. Every file reads the others' bindings from `t`,
# all of them merged, so a binding can move between files without its users
# changing. A file's result must be an attribute set written out, never one
# built from `t` (`//`, `optionalAttrs`): `t` needs every file's names first.
{
  lib,
  pkgs,
  package,
  mkReconciler,
}:
let
  harness = import ./harness.nix { inherit t; };

  areas = map (file: import file { inherit t; }) [
    ./entries.nix
    ./flags.nix
    ./plist.nix
    ./cfprefsd.nix
    ./while-running.nix
    ./removal.nix
    ./keep.nix
    ./activation.nix
    ./units.nix
    ./xml.nix
    ./reconciler-option.nix
  ];

  inputs = {
    inherit
      lib
      pkgs
      package
      mkReconciler
      ;
  };

  files = [
    inputs
    harness
  ]
  ++ map (area: removeAttrs area [ "cases" ]) areas;

  t = lib.foldl' (all: file: all // file) { } files;

  # In one `let` a name bound twice failed to parse; across files the later one
  # would win without a word.
  duplicates = lib.attrNames (
    lib.filterAttrs (_: definitions: builtins.length definitions > 1) (lib.zipAttrs files)
  );

  cases = lib.concatMap (area: area.cases) areas;

  failures = builtins.filter (c: c.actual != c.expected) cases;
  report = c: "  ${c.name}: expected ${builtins.toJSON c.expected}, got ${builtins.toJSON c.actual}";
in
assert lib.assertMsg (duplicates == [ ]) "bound in more than one test file: ${toString duplicates}";
assert lib.assertMsg (failures == [ ]) (
  "module assertions failed:\n" + lib.concatMapStringsSep "\n" report failures
);
pkgs.runCommand "config-graft-module-tests" { } ''
  echo "${toString (builtins.length cases)} module assertions passed" > $out
  cat ${t.binaryTargetRun} >> $out
  cat ${t.domainRuns} >> $out
  cat ${t.runningRuns} >> $out
  cat ${t.homeFileMigrationRun} >> $out
  cat ${t.mergeKeyRun} >> $out
  cat ${t.argsRun} >> $out
  cat ${t.xmlCommentRun} >> $out
  cat ${t.xmlRun} >> $out
  cat ${t.xmlSourceRun} >> $out
  cat ${t.xmlDoctypeRun} >> $out
  cat ${t.restartRuns} >> $out
  cat ${t.meetingBarRun} >> $out
  cat ${t.failingSystemRun} >> $out
  cat ${t.systemBaseRun} >> $out
  cat ${t.movedTargetRun} >> $out
  cat ${t.caseRenameRun} >> $out
  cat ${t.spacedNameRun} >> $out
  cat ${t.spacedSourceRun} >> $out
  cat ${t.yamlDefaultRun} >> $out
  cat ${t.removeRuns} >> $out
  cat ${t.unitRun} >> $out
  cat ${t.createRuns} >> $out
  cat ${t.guardRun} >> $out
  cat ${t.homeBaseRun} >> $out
  cat ${t.leftoverRun} >> $out
  cat ${t.enterRun} >> $out
  cat ${t.unrecordedRun} >> $out
  cat ${t.movedBasePathRun} >> $out
  cat ${t.dryActivateRun} >> $out
  cat ${t.keepRun} >> $out
  cat ${t.keepSkippedRun} >> $out
  cat ${t.keepSourceRun} >> $out
  cat ${t.keepStartRun} >> $out
  cat ${t.keepDomainRun} >> $out
  cat ${t.reconcilerOptionRun} >> $out
''
