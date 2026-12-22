# Adapted from thanegill/nixos-config's
# pkgs/build-support/write-shellspec-application.nix at ef6ebaf9: `repoRoot` is
# this repository's, `runSpecs` and `nativeCheckInputs` are new, and comments
# are reworded to match.
#
# `writeShellApplication` for a script that carries its own shellspec suite: the
# suite runs from the checkPhase, after shellcheck, so a build that runs it
# cannot succeed unless it passes.
#
# `runSpecs = false` builds the same script with shellcheck alone. The modules
# build their scripts that way, with the user's `pkgs` and `managed.package`, so a
# switch never runs a suite; the suite runs when this flake's `checks` build the
# script.
#
# By default both files come from `src`, the package's own directory: `script`
# is `<name>.sh` and `spec`, its suite, is `<name>_spec.sh`. The suite runs with
# the repo layout reproduced under its root: the spec and every file in
# `specHelpers` are placed at their own repo-relative paths, so a spec can
# `Include` a helper (reconciler/scripts/spec_helper.sh) by its real path. It finds
# its subject in `$<NAME>_SH`, the name upper-cased with `-` -> `_`.
#
# By default that subject is the script file, not $out/bin: the wrapper puts its
# runtimeInputs ahead of $PATH and would shadow the stubs a spec installs there.
# `testWrapper = true` points it at the installed program instead, and also
# links that program at the script's repo path under the suite root, for a
# suite that stubs nothing on $PATH and wants the artifact that ships.
{
  lib,
  writeShellApplication,
  runShellspec,
  bash,
  shellspec,
}:

args@{
  name,
  # The package directory, i.e. `./.` at the call site; anywhere in the repo.
  src,
  script ? src + "/${name}.sh",
  spec ? src + "/${name}_spec.sh",
  # Files the spec `Include`s or reads, as paths, e.g. `[ ../spec_helper.sh ]`.
  specHelpers ? [ ],
  runtimeInputs ? [ ],
  runtimeEnv ? null,
  # Tools postInstall needs at build time, with or without the suite.
  nativeBuildInputs ? [ ],
  # Tools only the suite needs beyond bash and shellspec (jq, the real
  # config-graft), so a build without it does not pull them in.
  nativeCheckInputs ? [ ],
  # Shell run once $out holds the program and before the suite.
  # writeShellApplication has no install phase of its own.
  postInstall ? "",
  # Shell run before shellspec, ahead of the `<NAME>_SH` export.
  preShellspec ? "",
  testWrapper ? false,
  # The least line coverage, in whole percent, the suite must reach on a Linux
  # build; see run-shellspec.nix. Raise it as a change adds examples.
  coverageFloor ? null,
  # Whether the build runs the suite at all; shellcheck runs either way.
  runSpecs ? true,
  # Lets the suite listen on and connect to loopback inside the darwin sandbox,
  # for a spec that runs a fake server. Linux sandboxes always allow it.
  allowLocalNetworking ? false,
  passthru ? { },
  meta ? { },
}:

let
  repoRoot = ../../..;
  repoPath = path: lib.removePrefix "./" (lib.path.removePrefix repoRoot path);
  scriptVar = lib.toUpper (lib.replaceStrings [ "-" ] [ "_" ] name) + "_SH";
  installed = "$out/bin/${name}";
  subject = if testWrapper then installed else "${script}";
  # Shell fragments are spliced end to end, so one without a trailing newline
  # would run into the next and silently corrupt its last command.
  endLine = s: lib.optionalString (s != "") (lib.removeSuffix "\n" s + "\n");
in
writeShellApplication {
  inherit
    name
    runtimeInputs
    runtimeEnv
    passthru
    meta
    ;

  derivationArgs = {
    # meta.position (`nix edit`, eval error locations) should name the caller's
    # package.nix rather than this file.
    pos = builtins.unsafeGetAttrPos "name" args;

    nativeBuildInputs =
      nativeBuildInputs
      ++ lib.optionals runSpecs (
        [
          bash
          shellspec
        ]
        ++ nativeCheckInputs
      );

    # writeShellApplication's checkPhase runs shellcheck and then `runHook postCheck`.
    postCheck =
      endLine postInstall
      + lib.optionalString runSpecs (runShellspec {
        inherit spec;
        specPath = repoPath spec;
        copy = lib.listToAttrs (map (helper: lib.nameValuePair (repoPath helper) "${helper}") specHelpers);
        preRun =
          # A symlink, not a copy: kcov keys lines by file content and would
          # split the program's coverage between two identical files.
          lib.optionalString testWrapper ''
            mkdir -p "$shellspec_root/"${lib.escapeShellArg (dirOf (repoPath script))}
            ln -s "${installed}" "$shellspec_root/"${lib.escapeShellArg (repoPath script)}
          ''
          + endLine preShellspec
          + ''
            export ${scriptVar}=${subject}
          '';
        coverageSubject = subject;
        inherit coverageFloor;
      });
  }
  // lib.optionalAttrs allowLocalNetworking { __darwinAllowLocalNetworking = true; };

  text = builtins.readFile script;
}
