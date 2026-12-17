# `settings = null` and `source = null`, which remove what an entry applied
# (#31), and an inert entry.
{ t }:
let
  inherit (t)
    configGraftLib
    directoryReconcile
    entry
    fileReconcile
    formatsByName
    hmConfig
    homeBaseLinks
    lib
    package
    pkgs
    stubDefaults
    systemConfig
    whileRunning
    ;

  # An entry with `settings = null` (or a directory entry with `source = null`),
  # through the live reconcile script, against files the builder makes. BASE is
  # `PREV`, the previous generation's BASE; each case runs under both shells,
  # then again with BASE set to the empty DESIRED this generation records, as the
  # next generation would, which must change nothing.
  removal =
    name: formatName: overrides:
    let
      removingEntry = entry (
        {
          inherit package;
          settings = null;
        }
        // overrides
      );
      format = formatsByName.${formatName};
      desired = configGraftLib.mkDesired {
        inherit lib pkgs format;
        name = "removal-${name}";
        entry = removingEntry;
      };
    in
    {
      inherit desired;
      script = pkgs.writeShellScript "removal-${name}" ''
        if [[ $STRICT == 1 ]]; then set -euo pipefail; fi
        run() { "$@"; }
        _prev=''${PREV-}
        ${fileReconcile {
          inherit
            lib
            pkgs
            format
            desired
            ;
          entry = removingEntry;
          target = "${name}.${format.fileExtension}";
        }}
        echo "reached the next entry"
      '';
    };

  directoryRemoval = {
    desired = configGraftLib.directoryDesired {
      inherit pkgs;
      entry.source = null;
    };
    script = pkgs.writeShellScript "removal-tree" ''
      if [[ $STRICT == 1 ]]; then set -euo pipefail; fi
      run() { "$@"; }
      _prev=''${PREV-}
      ${directoryReconcile {
        inherit lib pkgs;
        entry = {
          inherit package;
          source = null;
          manageRoot = true;
          noOwner = true;
          xattrs = "none";
          whileRunning = whileRunning { };
        };
        target = "tree";
      }}
      echo "reached the next entry"
    '';
  };

  removals = {
    json = removal "removed" "json" { };
    missing = removal "missing" "json" { };
    empty = removal "empty" "json" { };
    yaml = removal "removed" "yaml" { };
    toml = removal "removed" "toml" { };
    plist = removal "removed" "plist" { };
    xml = removal "pruned" "xml" { };
    binary = removal "binary" "plist" { binary = true; };
    linked = removal "linked" "json" { };
    followed = removal "followed" "json" { followSymlinks = true; };
    domain = removal "domain" "plist" { cfprefsdDomain = "com.example.app"; };
    tree = directoryRemoval;
  };

  removeRuns =
    pkgs.runCommand "config-graft-module-settings-null"
      {
        nativeBuildInputs = [
          pkgs.libplist
          pkgs.jq
        ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/log CONFIG_GRAFT_DEFAULTS=${stubDefaults}
        plist() { printf '<plist version="1.0"><dict>%s</dict></plist>' "$2" > "$1.xml"; plistutil -f bin -i "$1.xml" -o "$1"; }
        plist empty.plist ""
        plist existing.plist '<key>managed</key><integer>1</integer><key>appOwned</key><string>x</string>'
        fail() { echo "$1 (strict=$STRICT)"; cat out; exit 1; }
        json() { jq -cS . "$1"; }
        # Run one case: its script, BASE, and the status it must exit with.
        apply() {
          status=0
          PREV=$2 "$1" > out 2>&1 || status=$?
          [ "$status" = "$3" ] || fail "$1 exited $status, expected $3"
        }

        for STRICT in 1 0; do
          export STRICT
          rm -rf work && mkdir work && cd work
          mkdir -p prev dotfiles tree/sub
          echo '{"managed":1,"edited":5}' > prev/removed.json
          echo '{"managed":1,"edited":9,"app":2}' > removed.json
          printf 'managed: 1\n' > prev/removed.yaml
          printf 'managed: 1\n' > removed.yaml
          printf 'managed = 1\n' > prev/removed.toml
          printf 'managed = 1\n# app\napp = 2\n' > removed.toml
          printf '<r><managed>1</managed></r>' > prev/pruned.xml
          printf '<!-- app -->\n<r><managed>1</managed><app>2</app></r>' > pruned.xml
          plist prev/removed.plist '<key>managed</key><integer>1</integer>'
          plist removed.plist '<key>managed</key><integer>1</integer><key>app</key><integer>2</integer>'
          printf '<plist version="1.0"><dict><key>managed</key><integer>1</integer><key>app</key><integer>2</integer></dict></plist>' > binary.plist
          echo '{"managed":1}' > prev/linked.json
          echo '{"managed":1,"app":6}' > dotfiles/linked.json
          ln -s dotfiles/linked.json linked.json
          echo '{"managed":1,"app":5}' > dotfiles/followed.json
          ln -s dotfiles/followed.json followed.json
          mkdir -p prev/tree/sub
          echo v1 > prev/tree/managed.txt
          echo v2 > prev/tree/sub/nested.txt
          cp -r prev/tree/. tree/
          echo app > tree/app.txt
          chmod 700 tree

          apply ${removals.json.script} "" 0
          [ "$(json removed.json)" = '{"app":2,"edited":9,"managed":1}' ] \
            || fail "a first generation with no BASE removed something"

          apply ${removals.json.script} prev/removed.json 0
          grep -q "reached the next entry" out || fail "the json removal stopped short"
          [ "$(json removed.json)" = '{"app":2,"edited":9}' ] || fail "json: not reduced to the app's keys: $(cat removed.json)"
          apply ${removals.missing.script} prev/removed.json 0
          [ ! -e missing.json ] || fail "a missing target was created"
          : > empty.json
          apply ${removals.empty.script} prev/removed.json 0
          [ ! -s empty.json ] || fail "an empty target was written"
          apply ${removals.yaml.script} prev/removed.yaml 0
          [ "$(cat removed.yaml)" = '{}' ] || fail "yaml: an all-managed file did not become {}"
          apply ${removals.toml.script} prev/removed.toml 0
          [ "$(cat removed.toml)" = "$(printf '# app\napp = 2')" ] || fail "toml: not pruned"
          apply ${removals.xml.script} prev/pruned.xml 0
          grep -q '<!-- app -->' pruned.xml && grep -q '<app>2</app>' pruned.xml \
            && ! grep -q managed pruned.xml || fail "xml: not pruned: $(cat pruned.xml)"
          apply ${removals.plist.script} prev/removed.plist 0
          apply ${removals.binary.script} prev/removed.plist 0
          for f in removed binary; do
            [ "$(head -c 7 $f.plist)" = bplist0 ] || fail "$f.plist did not stay binary"
            plistutil -f xml -i $f.plist -o $f.xml
            ! grep -q '<key>managed</key>' $f.xml && grep -q '<key>app</key>' $f.xml || fail "$f.plist was not pruned"
          done

          if [ "$STRICT" = 1 ]; then
            apply ${removals.linked.script} prev/linked.json 1
          else
            apply ${removals.linked.script} prev/linked.json 0
          fi
          grep -q -- --follow-symlinks out || fail "a symlinked target was not refused"
          [ -L linked.json ] && [ "$(json dotfiles/linked.json)" = '{"app":6,"managed":1}' ] \
            || fail "a symlinked target was written without followSymlinks"
          apply ${removals.followed.script} prev/linked.json 0
          [ -L followed.json ] && [ "$(json dotfiles/followed.json)" = '{"app":5}' ] \
            || fail "followSymlinks did not prune through the link"

          # A domain that does not exist is config-graft-activate-cfprefsd's spec's.
          export STUB_EXPORT=existing
          rm -f "$STUB_DIR/imported.plist" "$STUB_LOG"
          apply ${removals.domain.script} prev/removed.plist 0
          plistutil -f xml -i "$STUB_DIR/imported.plist" -o imported.xml || fail "the domain was not imported"
          ! grep -q '<key>managed</key>' imported.xml && grep -q '<key>appOwned</key>' imported.xml \
            || fail "the domain was not reduced to its own keys"

          apply ${removals.tree.script} prev/tree 0
          [ ! -e tree/managed.txt ] && [ ! -e tree/sub ] || fail "the tree's managed files were not pruned"
          [ "$(cat tree/app.txt)" = app ] || fail "the tree's app file was not kept"
          [ "$(stat -c %a tree 2>/dev/null || stat -f %Lp tree)" = 700 ] || fail "the tree root took the empty tree's mode"
          rm -rf tree
          apply ${removals.tree.script} prev/tree 0
          [ ! -e tree ] || fail "a missing tree was created"
          echo 'a file now' > tree
          apply ${removals.tree.script} prev/tree 0
          [ "$(cat tree)" = 'a file now' ] || fail "a file where the tree was is not left alone"
          rm tree && mkdir tree && echo app > tree/app.txt

          checksums() { find . -path ./prev -prune -o \( -type f -o -type l \) ! -name out ! -name '*.sums' -print | sort | xargs sha256sum > "$1"; }
          checksums before.sums
          apply ${removals.json.script} ${removals.json.desired} 0
          apply ${removals.yaml.script} ${removals.yaml.desired} 0
          apply ${removals.toml.script} ${removals.toml.desired} 0
          apply ${removals.xml.script} ${removals.xml.desired} 0
          apply ${removals.plist.script} ${removals.plist.desired} 0
          apply ${removals.binary.script} ${removals.binary.desired} 0
          apply ${removals.followed.script} ${removals.followed.desired} 0
          apply ${removals.tree.script} ${removals.tree.desired} 0
          checksums after.sums
          diff before.sums after.sums || fail "the next generation changed something"
          cd ..
        done
        echo "settings = null ok" > $out
      '';
in
{
  inherit
    removal
    directoryRemoval
    removals
    removeRuns
    ;

  cases = [
    {
      name = "a null entry stays active and keeps its empty DESIRED as its BASE";
      expected = {
        json = "{}";
        tree = "empty-directory";
        active = true;
        system = true;
        systemJson = true;
      };
      actual =
        let
          home = hmConfig {
            managedJson."gone.json".settings = null;
            managedDirectory.tree.source = null;
          };
          system = systemConfig {
            managedDirectory."/srv/tree".source = null;
            managedJson."/etc/gone.json".settings = null;
          };
          emptyJson = configGraftLib.mkDesired {
            inherit lib pkgs;
            format = formatsByName.json;
            name = "/etc/gone.json";
            entry = entry { settings = null; };
          };
        in
        {
          json = (homeBaseLinks home)."managed-json/gone.json".text;
          tree = (homeBaseLinks home)."managed-directory/tree".name;
          active = home.home.activation ? managedJson;
          system = lib.hasInfix (builtins.unsafeDiscardStringContext "${pkgs.emptyDirectory} \"$out\"/config-graft/managed-directory/") system.system.systemBuilderCommands;
          systemJson = lib.hasInfix (builtins.unsafeDiscardStringContext "${emptyJson} \"$out\"/config-graft/managed-json/") system.system.systemBuilderCommands;
        };
    }
    {
      name = "an entry with empty settings and no source does nothing, on both platforms";
      expected = {
        activation = false;
        homeFiles = { };
        systemBase = false;
        systemScript = false;
      };
      actual =
        let
          home = hmConfig { managedJson."idle.json".settings = { }; };
          system = systemConfig { managedJson."/etc/idle.json".settings = { }; };
        in
        {
          activation = home.home.activation ? managedJson;
          homeFiles = homeBaseLinks home;
          systemBase = system.system.systemBuilderCommands != "";
          systemScript = system.system.activationScripts ? config-graft;
        };
    }
  ];
}
