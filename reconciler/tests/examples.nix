# docs/reconciler.md's examples for real apps, run as an entry's builder would run
# them, with the real binary: each entry's options are in examples/, and `shown`
# holds the page's copy and the example flake's to them. Each run also sees its
# hook decide, so an example whose hook stopped working fails.
{
  lib,
  pkgs,
  reconciler,
}:
let
  # A file's text without its indentation, and the options in an entry's file.
  textOf =
    file: lib.concatMapStringsSep "\n" lib.strings.trim (lib.splitString "\n" (builtins.readFile file));
  optionsText = file: lib.removeSuffix "\n}\n" (lib.last (lib.splitString ":\n{\n" (textOf file)));

  shown = app: flake: {
    name = "docs/reconciler.md and ${flake} show ${app}'s entry as it is tested";
    expected = [ ];
    actual =
      builtins.filter
        (file: !lib.hasInfix (optionsText (./examples + "/${app}.nix")) (textOf (../.. + "/${file}")))
        [
          "docs/reconciler.md"
          flake
        ];
  };

  # Darwin's build sandbox does not let AdGuard Home read /etc/hosts, which it
  # otherwise does before anything else.
  adguardhome = import ./examples/adguardhome.nix {
    inherit lib;
    config.services.adguardhome.package =
      if pkgs.stdenv.hostPlatform.isDarwin then
        pkgs.writeShellScriptBin "AdGuardHome" ''
          exec ${lib.getExe pkgs.adguardhome} --no-etc-hosts "$@"
        ''
      else
        pkgs.adguardhome;
  };

  adguardhomeRun =
    let
      # The entry's own settings, or a `dns.port` AdGuard Home can't read.
      reconcileWith =
        settings:
        (reconciler.mkReconciler {
          format = "yaml";
          target = "AdGuardHome.yaml";
          desired = (pkgs.formats.yaml { }).generate "AdGuardHome.yaml" settings;
        }).overrideAttrs
          adguardhome.reconciler;
      accepted = reconcileWith adguardhome.settings;
      refused = reconcileWith (lib.recursiveUpdate adguardhome.settings { dns.port = "notaport"; });
      quad9 = "https://dns.quad9.net/dns-query";
    in
    pkgs.runCommand "config-graft-reconciler-adguardhome" { nativeBuildInputs = [ pkgs.yq-go ]; } ''
      set -euo pipefail
      fail() { echo "$1"; exit 1; }
      export TMPDIR=$PWD/tmp
      mkdir "$TMPDIR"
      noCandidate() { [ -z "$(ls -A "$TMPDIR")" ] || fail "$1: the candidate was left"; }
      # Runs `refused`, with the arguments given, which must leave the file and BASE
      # alone without failing.
      refuses() {
        cp -a AdGuardHome.yaml before.yaml
        linkBefore=$(readlink link || true)
        ${refused}/bin/reconcile "$PWD/link" "$@" > refused.log 2>&1 \
          || fail "a refused merge failed the run: $(cat refused.log)"
        grep -q 'warning: Leaving AdGuardHome.yaml alone: AdGuard Home refuses' refused.log \
          || fail "no warning: $(cat refused.log)"
        grep -q 'cannot construct .*notaport' refused.log || fail "refused for another reason: $(cat refused.log)"
        cmp before.yaml AdGuardHome.yaml || fail "a refused merge changed the file"
        [ "$(stat -c '%i %a %Y' AdGuardHome.yaml)" = "$inode 600 $(stat -c %Y before.yaml)" ] \
          || fail "a refused merge replaced the file"
        [ "$(readlink link || true)" = "$linkBefore" ] || fail "a refused merge recorded BASE"
        noCandidate "a refused merge"
      }

      # An older schema, which the check migrates in the file it is given.
      cat > AdGuardHome.yaml <<'EOF'
      # kept
      schema_version: 27
      dns:
        port: 5353
        upstream_dns:
          - 9.9.9.10
      users:
        - name: admin
          password: hash
      EOF
      chmod 600 AdGuardHome.yaml
      inode=$(stat -c %i AdGuardHome.yaml)
      refuses

      cp -a AdGuardHome.yaml before.yaml
      ${accepted}/bin/reconcile "$PWD/link" --dry-run > dry.log 2>&1 || fail "the dry run failed: $(cat dry.log)"
      grep -q '^config-graft yaml AdGuardHome.yaml' dry.log || fail "the dry run did not report the merge: $(cat dry.log)"
      cmp before.yaml AdGuardHome.yaml || fail "the dry run wrote the file"
      [ ! -L link ] || fail "the dry run recorded BASE"
      noCandidate "the dry run"
      refuses --dry-run

      ${accepted}/bin/reconcile "$PWD/link"
      [ "$(readlink link)" = ${accepted.baseRecord} ] || fail "BASE was not recorded"
      [ "$(yq -o=json -I=0 '[.schema_version, .dns, .users[0].password]' AdGuardHome.yaml)" \
        = '[27,{"port":5353,"upstream_dns":["9.9.9.10","${quad9}"]},"hash"]' ] \
        || fail "not merged, or merged into what the check rewrote: $(cat AdGuardHome.yaml)"
      grep -qx '# kept' AdGuardHome.yaml || fail "a comment was lost"
      noCandidate "an accepted merge"

      inode=$(stat -c %i AdGuardHome.yaml)
      cp -a AdGuardHome.yaml before.yaml
      ${accepted}/bin/reconcile "$PWD/link"
      [ "$(stat -c '%i %Y' AdGuardHome.yaml)" = "$(stat -c "$inode %Y" before.yaml)" ] \
        || fail "an unchanged merge wrote the file"
      refuses
      echo "AdGuard Home example ok" > $out
    '';
in
{
  runs = [ adguardhomeRun ];
  cases = [ (shown "adguardhome" "examples/nixos/flake.nix") ];
}
