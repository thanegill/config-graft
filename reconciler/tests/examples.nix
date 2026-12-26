# docs/reconciler.md's examples for real apps, run as an entry's builder would run
# them, with the real binary: each entry's options are in examples/, and `shown`
# holds the copies in the docs and the example flake to them. Each run also sees its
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
  optionsText =
    file:
    lib.removeSuffix "\n}\n" (
      lib.last (lib.splitString ":\n{\n" (lib.replaceStrings [ ": {\n" ] [ ":\n{\n" ] (textOf file)))
    );

  shown = app: files: {
    name = "docs/reconciler.md and ${toString files} show ${app}'s entry as it is tested";
    expected = [ ];
    actual = builtins.filter (
      file: !lib.hasInfix (optionsText (./examples + "/${app}.nix")) (textOf (../.. + "/${file}"))
    ) ([ "docs/reconciler.md" ] ++ files);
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

  dock = import ./examples/dock.nix { };

  # The domain is prefs.plist, which a stub `defaults` exports and imports, and
  # the entry's `killall` a stub that logs its call and fails, as the real one does
  # with no Dock running.
  dockRun =
    let
      stubKillall = pkgs.writeShellScript "stub-killall" ''
        echo "$*" >>"$STUB_DIR/killall.log"
        exit 1
      '';
      onChangePhase =
        lib.replaceStrings [ "/usr/bin/killall" ] [ "${stubKillall}" ]
          (dock.reconciler { }).onChangePhase;
      reconcile =
        (reconciler.withDarwin reconciler.mkCfprefsdReconciler {
          format = "plist";
          target = dock.cfprefsdDomain;
          desired = (pkgs.formats.plist { }).generate "dock.plist" dock.settings;
        }).overrideAttrs
          (old: {
            inherit onChangePhase;
            runtimeInputs = [
              (pkgs.writeShellScriptBin "defaults" ''
                echo "$1 $2" >>"$STUB_DIR/defaults.log"
                case $1 in
                  export) cp "$STUB_DIR/prefs.plist" "$3" ;;
                  import) cp "$3" "$STUB_DIR/prefs.plist" ;;
                esac
              '')
            ]
            ++ old.runtimeInputs;
          });
    in
    assert lib.assertMsg (
      !lib.hasInfix "/usr/bin/" onChangePhase
    ) "the Dock example would run a real tool: ${onChangePhase}";
    pkgs.runCommand "config-graft-reconciler-dock" { nativeBuildInputs = [ pkgs.libplist ]; } ''
      set -euo pipefail
      fail() { echo "$1"; cat out; exit 1; }
      export STUB_DIR=$PWD
      dock() { ${reconcile}/bin/reconcile "$PWD/link" "$@" >out 2>&1 || fail "the run failed"; }
      # The commands a run called, with the logs cleared for the next one.
      calls() {
        cat defaults.log killall.log 2>/dev/null | paste -sd , - || true
        rm -f defaults.log killall.log
      }
      expect() { [ "$1" = "$2" ] || fail "$3: called $1, not $2"; }

      printf '<plist version="1.0"><dict><key>autohide</key><false/><key>tilesize</key><integer>48</integer></dict></plist>' >prefs.xml
      plistutil -f bin -i prefs.xml -o prefs.plist
      cp prefs.plist before.plist

      dock --dry-run
      expect "$(calls)" "export com.apple.dock" "a dry run"
      cmp before.plist prefs.plist || fail "a dry run changed the domain"
      grep -q 'Would run onChange for com.apple.dock' out || fail "a dry run did not say it would restart the Dock"

      dock
      expect "$(calls)" "export com.apple.dock,import com.apple.dock,Dock" "a merge that changes the Dock"
      plistutil -f xml -i prefs.plist -o prefs.xml
      for value in 'autohide</key><true/>' 'show-recents</key><false/>' 'tilesize</key><integer>48<'; do
        tr -d '\n\t ' <prefs.xml | grep -qF "<key>$value" || fail "not merged: $(cat prefs.xml)"
      done

      dock
      expect "$(calls)" "export com.apple.dock" "a merge that changes nothing"
      echo "Dock example ok" > $out
    '';

  obsidian = import ./examples/obsidian.nix { };

  # Obsidian is running when a stub `osascript` says so.
  obsidianRun =
    let
      reconcile =
        (reconciler.withDarwin reconciler.mkFileReconciler {
          format = "json";
          target = "Vault/.obsidian/app.json";
          desired = (pkgs.formats.json { }).generate "app.json" obsidian.settings;
          inherit (obsidian) skipIfRunning;
        }).overrideAttrs
          obsidian.reconciler;
    in
    pkgs.runCommand "config-graft-reconciler-obsidian"
      {
        nativeBuildInputs = [ pkgs.jq ];
        env.CONFIG_GRAFT_OSASCRIPT = pkgs.writeShellScript "stub-osascript" ''
          case "$*" in
            *com.apple.loginwindow*) echo true ;;
            *md.obsidian*) echo "$OBSIDIAN_RUNS" ;;
            *) exit 1 ;;
          esac
        '';
      }
      ''
        set -euo pipefail
        fail() { echo "$1"; cat out; exit 1; }
        export OBSIDIAN_RUNS=false
        obsidian() { ${reconcile}/bin/reconcile "$PWD/link" "$@" >out 2>&1 || fail "the run failed"; }

        for dryRun in "" --dry-run; do
          obsidian $dryRun
          grep -q 'warning: Leaving Vault/.obsidian/app.json alone: there is no vault at Vault' out \
            || fail "no warning about the missing vault"
          [ ! -e Vault ] && [ ! -L link ] || fail "a vault was made up"
        done

        mkdir -p Vault/.obsidian
        echo '{"alwaysUpdateLinks": false, "spellcheck": true}' >Vault/.obsidian/app.json
        OBSIDIAN_RUNS=true obsidian
        grep -q 'md.obsidian is running (skipIfRunning)' out || fail "no warning about the open app"
        obsidian --dry-run
        [ "$(jq -c . Vault/.obsidian/app.json)" = '{"alwaysUpdateLinks":false,"spellcheck":true}' ] \
          || fail "merged under the open app, or on a dry run"

        obsidian
        [ "$(jq -c . Vault/.obsidian/app.json)" = '{"alwaysUpdateLinks":true,"spellcheck":true}' ] || fail "not merged"
        merged=$(stat -c '%i %Y' Vault/.obsidian/app.json)
        obsidian
        [ "$(stat -c '%i %Y' Vault/.obsidian/app.json)" = "$merged" ] || fail "an unchanged merge wrote the file"
        echo "Obsidian example ok" > $out
      '';
in
{
  runs = [
    adguardhomeRun
    dockRun
    obsidianRun
  ];
  cases = [
    (shown "adguardhome" [ "examples/nixos/flake.nix" ])
    (shown "dock" [ "examples/home-manager/flake.nix" ])
    (shown "obsidian" [
      "docs/nix-modules.md"
      "examples/home-manager/flake.nix"
    ])
  ];
}
