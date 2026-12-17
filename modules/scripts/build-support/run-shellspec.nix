# Adapted from thanegill/nixos-config's pkgs/build-support/run-shellspec.nix at
# ef6ebaf9, unchanged apart from this note.
#
# Shell for running a shellspec suite from a package's own `postCheck`, which is
# where the script packages test themselves (writeShellspecApplication, next to
# this file, is the usual caller): `writeShellApplication` has no install phase,
# but its checkPhase ends in `runHook postCheck`, and by then $out holds the
# built script. Running the suite there rather than as a separate
# derivation means the package cannot build unless it passes.
#
# On a Linux build platform the suite runs under kcov, which measures line
# coverage of `coverageSubject` alone, prints the lines no example reached and
# fails the build below `coverageFloor`. The gate is the build platform because
# kcov runs there, and kcov is Linux-only in nixpkgs, so a darwin build runs the
# same suite without it.
#
# Returns a string to splice into `derivationArgs.postCheck`; add `shellspec` to
# `derivationArgs.nativeBuildInputs`.
{
  lib,
  stdenv,
  buildPackages,
}:

{
  # The *_spec.sh file.
  spec,
  # Where to place it under the suite root. shellspec resolves the paths a spec
  # references relative to that root, so a spec that reads its subject by a
  # repo-relative path wants the repo layout reproduced here.
  specPath,
  # Extra files the spec needs: destination under the suite root -> a shell
  # expression for the source, so a caller can pass "$target" (the built script)
  # as readily as a store path.
  copy ? { },
  # Setup the suite needs before shellspec runs, e.g. exporting a path to the
  # built binary or neutralising ambient config.
  preRun ? "",
  # The script the suite exercises, by its absolute path as a shell expression
  # like `copy`'s sources. Coverage counts this file alone; null, none at all.
  # kcov keys lines by file content, so the suite must not also run a copy of
  # it: place a symlink instead.
  coverageSubject ? null,
  # The least line coverage of it, in whole percent, the suite must reach.
  coverageFloor ? null,
}:

let
  measureCoverage = coverageSubject != null && stdenv.buildPlatform.isLinux;
  kcov = lib.getExe' buildPackages.kcov "kcov";
  jq = lib.getExe buildPackages.jq;
  # shellspec traces only the spec's own process, and a script that
  # `run script` starts; kcov's helper unsets BASH_ENV in that first bash. A
  # spec that runs its subject as `bash "$sut"` would count no line of it, so
  # this shellspec module hands every later bash the same DEBUG trap.
  traceChildren = buildPackages.writeTextDir "kcov_trace_children.sh" ''
    if [ -n "''${KCOV_BASH_XTRACEFD:-}" ]; then
      export BASH_ENV="$SHELLSPEC_LIB/cov/kcov/.bashenv"
    fi
  '';
in
assert lib.assertMsg (
  coverageFloor == null || coverageSubject != null
) "runShellspec: coverageFloor needs a coverageSubject to measure";
''
  shellspec_root=$TMPDIR/shellspec-suite
  mkdir -p "$shellspec_root/$(dirname ${lib.escapeShellArg specPath})"
  # shellspec refuses to run outside a project directory.
  touch "$shellspec_root/.shellspec"
  cp ${spec} "$shellspec_root/"${lib.escapeShellArg specPath}
''
+ lib.concatStrings (
  lib.mapAttrsToList (dest: src: ''
    mkdir -p "$shellspec_root/$(dirname ${lib.escapeShellArg dest})"
    cp ${src} "$shellspec_root/"${lib.escapeShellArg dest}
  '') copy
)
+ preRun
+ (
  if !measureCoverage then
    ''
      (
        cd "$shellspec_root"
        shellspec --shell bash --no-banner ${lib.escapeShellArg specPath}
      )
    ''
  else
    ''
      coverage_subject=${coverageSubject}
      coverage_dir=$TMPDIR/shellspec-coverage
      (
        cd "$shellspec_root"
        # shellspec's own kcov defaults count *.sh under the suite root, and the
        # subject is not there; every traced path kcov resolves contains `/`.
        shellspec --shell bash --no-banner \
          --kcov --kcov-path ${kcov} --covdir "$coverage_dir" \
          --load-path ${traceChildren} --require kcov_trace_children \
          --kcov-options "--include-path=$coverage_subject --include-pattern=/" \
          ${lib.escapeShellArg specPath}
      )
      coverage_report="$coverage_dir/$(basename "$shellspec_root") [specfiles]"
      ${jq} -r '
        .coverage | to_entries[]
        | .key as $file
        | [.value | to_entries[] | select(.value == 0) | .key | tonumber] | sort
        | reduce .[] as $line ([];
            if length > 0 and .[-1][1] == $line - 1 then .[-1][1] = $line else . + [[$line, $line]] end)
        | map(if .[0] == .[1] then "\(.[0])" else "\(.[0])-\(.[1])" end)
        | "kcov: \($file): lines no example reached: \(if length == 0 then "none" else join(", ") end)"
      ' "$coverage_report/codecov.json"
      ${jq} -r -e --arg subject "$coverage_subject" --argjson floor ${
        toString (if coverageFloor == null then 0 else coverageFloor)
      } '
        if .files == [] then
          "kcov: no line of \($subject) was traced; the suite never ran it\n" | halt_error(1)
        else
          ("kcov: \(.covered_lines) of \(.total_lines) lines covered (\(.percent_covered)%)"
            + (if $floor > 0 then ", floor \($floor)%" else ", no floor" end)) as $summary
          | if .covered_lines * 100 < $floor * .total_lines then
              "\($summary): below the floor\n" | halt_error(1)
            else $summary end
        end
      ' "$coverage_report/coverage.json"
    ''
)
