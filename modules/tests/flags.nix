# How an entry's options reach config-graft: the flags (`followSymlinks`,
# `mergeKeys` and `args`, a directory's `manageRoot`, `noOwner` and `xattrs`),
# and the YAML entry's default `format`, whose DESIRED the binary must read as
# written.
{ t }:
let
  inherit (t)
    evalEntries
    fileReconcile
    entry
    failedAssertions
    hmReconcilers
    hmConfig
    homeBaseLinks
    lib
    package
    pkgs
    reconcilerOf
    resolvedEntry
    setBase
    systemConfig
    ;

  # `mergeKeys` through the live reconcile script and the real binary: a record
  # DESIRED and the app both changed is merged into one, which value matching
  # would keep twice. The scope's path holds a space, so it reaches the binary as
  # one word only if the module quotes it, and the field starts with `-`, so it
  # reads as a value only when joined to its flag by `=`. `my.items` is a quoted
  # key, matched by a nested field with a quoted key in it.
  mergeKeyRun =
    let
      reconcile = fileReconcile {
        inherit lib pkgs;
        format = {
          name = "json";
        };
        entry = entry {
          inherit package;
          format = pkgs.formats.json { };
          mergeKeys = [
            "-id"
            "my servers=-id"
            "\"my.items\"=meta.\"a.id\""
          ];
        };
        desired = pkgs.writeText "desired.json" ''
          {"my servers":[{"-id":"a","port":2}],"my.items":[{"meta":{"a.id":1},"v":2}]}
        '';
        target = "target.json";
      };
    in
    pkgs.runCommand "config-graft-module-merge-keys" { nativeBuildInputs = [ pkgs.jq ]; } ''
      run() { "$@"; }
      printf '%s' '{"my servers":[{"-id":"a","port":1}]}' > last.json
      printf '%s' '{"my servers":[{"-id":"a","port":1,"app":true}],
        "my.items":[{"meta":{"a.id":1,"uid":7},"v":1}]}' > target.json
      ${setBase}
      set_base last.json target.json
      ${reconcile}
      jq -e '. == {"my servers":[{"-id":"a","port":2,"app":true}],
        "my.items":[{"meta":{"a.id":1,"uid":7},"v":2}]}' target.json > /dev/null \
        || { echo "a record was not merged by its key:"; cat target.json; exit 1; }
      echo "mergeKeys ok" > $out
    '';

  # `args` through the live reconcile script and the real binary: an entry's own
  # `--indent 4` lays out what it writes.
  argsRun =
    let
      reconcile = fileReconcile {
        inherit lib pkgs;
        format = {
          name = "json";
        };
        entry = entry {
          inherit package;
          format = pkgs.formats.json { };
          args = [
            "--indent"
            "4"
          ];
        };
        desired = pkgs.writeText "desired.json" ''{"a":1}'';
        target = "target.json";
      };
    in
    pkgs.runCommand "config-graft-module-args" { } ''
      run() { "$@"; }
      ${reconcile}
      printf '{\n    "a": 1\n}\n' | cmp -s - target.json \
        || { echo "--indent 4 did not reach config-graft:"; cat target.json; exit 1; }
      echo "args ok" > $out
    '';

  # A YAML entry at its default `format`: strings that are numbers in YAML 1.2,
  # which config-graft reads, must reach the target as strings, as values and as
  # keys. The first apply writes them, the next run finds nothing to change, and
  # what was written matches a target holding them quoted by hand.
  yamlDefaultDesired =
    (homeBaseLinks (hmConfig {
      managedYaml."app.yaml".settings = {
        a = "1e3";
        b = "0o17";
        c = "-.5";
        d = "+.inf";
        "1e3" = "key";
        "0o17" = "octal";
        "+.inf" = "infinity";
      };
    }))."yaml/app.yaml";

  yamlDefaultRun = pkgs.runCommand "config-graft-module-yaml-default" { } ''
    graft() { ${lib.getExe package} yaml "$@"; }
    fail() { echo "$1"; cat ${yamlDefaultDesired}; exit 1; }
    graft target.yaml ${yamlDefaultDesired} "" || fail "the first apply failed on:"
    graft --check --diff target.yaml ${yamlDefaultDesired} ${yamlDefaultDesired} \
      || fail "the next run would change what the first wrote, from:"
    printf 'a: "1e3"\nb: "0o17"\nc: "-.5"\nd: "+.inf"\n"1e3": key\n"0o17": octal\n"+.inf": infinity\n' > expected.yaml
    graft --check --diff expected.yaml target.yaml "" || fail "numbers were written, from:"
    echo "YAML 1.2 default ok" > $out
  '';

  # A directory entry's flags, as its options define them in `args`.
  directoryFlags =
    overrides:
    (evalEntries "environment" "directory" {
      environment.managedDirectory.probe = {
        source = pkgs.emptyDirectory;
      }
      // overrides;
    }).config.environment.managedDirectory.probe.args;
in
{
  inherit
    argsRun
    mergeKeyRun
    yamlDefaultDesired
    yamlDefaultRun
    directoryFlags
    ;

  cases = [
    {
      name = "managedDirectory maps manageRoot/noOwner/xattrs to flags";
      expected = [
        "--manage-root"
        "--no-owner"
        "--xattrs"
        "safe"
      ];
      actual = directoryFlags {
        manageRoot = true;
        noOwner = true;
        xattrs = "safe";
      };
    }
    {
      name = "managedDirectory omits every flag when all are off";
      expected = [ ];
      actual = directoryFlags { };
    }
    {
      name = "file path passes `--follow-symlinks` when `followSymlinks` is set";
      expected = [ "--follow-symlinks" ];
      actual = (reconcilerOf { followSymlinks = true; }).configGraftArgs;
    }
    {
      name = "file path passes each `mergeKeys` spec as its own `--merge-key=`, and no flag by default";
      expected = {
        keyed = [
          "--merge-key=-id"
          "--merge-key=my servers=name"
        ];
        default = [ ];
      };
      actual = {
        keyed =
          (reconcilerOf {
            mergeKeys = [
              "-id"
              "my servers=name"
            ];
          }).configGraftArgs;
        default = (reconcilerOf { }).configGraftArgs;
      };
    }
    {
      name = "`mergeKeys` defaults to empty";
      expected = [ ];
      actual = (resolvedEntry "home" { settings.a = 1; }).mergeKeys;
    }
    {
      # Through the real module and a non-plist entry, so neither option can move
      # into the plist-only block unnoticed.
      name = "a home-manager managedJson entry maps `followSymlinks` and `mergeKeys` to their flags";
      expected = [
        "--follow-symlinks"
        "--merge-key=name"
      ];
      actual = hmReconcilers.managedJson.probe.configGraftArgs;
    }
    {
      name = "an entry's own `args` follow its options' flags, and `mkForce` replaces them all";
      expected = {
        added = [
          "--follow-symlinks"
          "--merge-key=id"
          "--plist-format"
          "xml"
        ];
        forced = [ "--no-prune" ];
      };
      actual = {
        added =
          (resolvedEntry "home" {
            settings.a = 1;
            followSymlinks = true;
            mergeKeys = [ "id" ];
            args = [
              "--plist-format"
              "xml"
            ];
          }).args;
        forced =
          (resolvedEntry "home" {
            settings.a = 1;
            followSymlinks = true;
            args = lib.mkForce [ "--no-prune" ];
          }).args;
      };
    }
    {
      # Its graft writes a binary scratch file and passes `--plist-format binary`
      # itself (cfprefsd.nix).
      name = "a `cfprefsdDomain` entry's `binary` and `followSymlinks` put no flag in `args`, its `mergeKeys` do";
      expected = [ "--merge-key=id" ];
      actual =
        (resolvedEntry "home" {
          cfprefsdDomain = "com.example";
          settings.a = 1;
          followSymlinks = true;
          mergeKeys = [ "id" ];
        }).args;
    }
    {
      name = "a flag in `args` that makes config-graft print and exit is refused";
      expected = [
        "--help"
        "-h"
        "--version"
        "-V"
      ];
      actual =
        builtins.filter
          (
            flag:
            lib.any (lib.hasInfix "holds `${flag}`, which") (
              failedAssertions (hmConfig {
                managedJson."app.json" = {
                  settings.a = 1;
                  args = [ flag ];
                };
              })
            )
          )
          [
            "--help"
            "-h"
            "--version"
            "-V"
          ];
    }
    {
      name = "`followSymlinks` defaults to false";
      expected = false;
      actual = (resolvedEntry "home" { settings.a = 1; }).followSymlinks;
    }
    {
      # A non-root activation can't chown files to root, a store tree's owner.
      name = "managedDirectory.noOwner defaults to true under home-manager and false on a system";
      expected = {
        home = true;
        system = false;
      };
      actual = {
        home =
          (hmConfig { managedDirectory.tree.source = pkgs.emptyDirectory; })
          .home.managedDirectory.tree.noOwner;
        system =
          (systemConfig { managedDirectory."/srv/tree".source = pkgs.emptyDirectory; })
          .environment.managedDirectory."/srv/tree".noOwner;
      };
    }
  ];
}
