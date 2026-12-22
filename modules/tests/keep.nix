# `_keep` markers in `settings`: what each gives the reconciler, which are
# refused, and what becomes of a key over the activations that follow one.
# Splitting the markers out is lib/tests/attrsets.nix's, and `--keep` itself the
# engine's.
{ t }:
let
  inherit (t)
    configGraftLib
    credentialOf
    darwinConfig
    entry
    failedAssertions
    fileReconciler
    formatsByName
    hmConfig
    lib
    nixosConfig
    package
    pkgs
    scenario
    setBase
    snippetScript
    startUnit
    systemdUnitDropInsOf
    testBaseLink
    unitConfig
    unitEntry
    ;

  kept = value: {
    _keep = true;
    inherit value;
  };
  handedOver = {
    _keep = true;
  };

  # One JSON file per case, each with its `settings` at the first, second and
  # third activation.
  jsonGenerations = {
    # Applied unmarked, then marked, then its line deleted. `plain` is the same
    # without the mark.
    marked = [
      {
        a = 1;
        theme = "dark";
        plain = 1;
      }
      {
        a = 1;
        theme = kept "dark";
        plain = 1;
      }
      { a = 1; }
    ];
    # The mark goes and the line stays, then the line goes too.
    unmarked = [
      {
        a = 1;
        theme = kept "dark";
      }
      {
        a = 1;
        theme = "dark";
      }
      { a = 1; }
    ];
    # An object handed over whole, while its siblings are dropped.
    handed = [
      {
        a = 1;
        ui = {
          font = {
            family = "mono";
            size = 1;
          };
          zoom = 1;
        };
      }
      {
        a = 1;
        ui.font = handedOver;
      }
      { a = 1; }
    ];
    # Every child of a parent marked, then the parent deleted.
    parent = [
      {
        a = 1;
        ui = {
          x = kept 1;
          y = kept { z = 2; };
        };
      }
      { a = 1; }
      { a = 1; }
    ];
    # Nothing but keys handed over.
    only = [
      { theme = "dark"; }
      { theme = handedOver; }
      { theme = handedOver; }
    ];
    absent = [
      { theme = handedOver; }
      { theme = handedOver; }
      { theme = handedOver; }
    ];
    # The activation that would have applied the mark fails.
    missed = [
      {
        a = 1;
        theme = "dark";
      }
      {
        a = 1;
        theme = kept "dark";
      }
      { a = 1; }
    ];
  };

  # The same key handed over in the other formats, each with a key beside it that
  # is dropped, and plist's under a key that holds another format's separator.
  # XML's are attributes, a list, an element's text and a document type.
  otherFormats = {
    Xml = [
      {
        "!DOCTYPE" = ''r SYSTEM "r.dtd"'';
        r = {
          ui = {
            "@kept" = 1;
            "@dropped" = 1;
          };
          size = {
            "@unit" = "%";
            "#text" = 5;
          };
          device = [ "a" ];
          folder = kept [ { "@id" = "f"; } ];
        };
      }
      {
        "!DOCTYPE" = handedOver;
        r = {
          ui."@kept" = handedOver;
          size = {
            "@unit" = "%";
            "#text" = handedOver;
          };
          device = handedOver;
          folder = kept [ { "@id" = "f"; } ];
        };
      }
      { r.a = 1; }
    ];
  }
  // lib.genAttrs [ "Yaml" "Toml" "Plist" ] (format: [
    {
      "com.app" = {
        kept = 1;
        dropped = 1;
      };
      ui = {
        kept = 1;
        dropped = 1;
      };
    }
    (
      if format == "Plist" then
        {
          "com.app".kept = handedOver;
          ui.kept = handedOver;
        }
      else
        {
          "com.app".kept = 1;
          ui.kept = handedOver;
        }
    )
    { a = 1; }
  ]);

  generation =
    index:
    snippetScript "keep-${toString index}" (
      nixosConfig (_: {
        environment = {
          managedJson = lib.mapAttrs' (
            name: generations:
            lib.nameValuePair "${name}.json" { settings = builtins.elemAt generations index; }
          ) jsonGenerations;
        }
        // lib.mapAttrs' (
          format: generations:
          lib.nameValuePair "managed${format}" {
            "app.${lib.toLower format}".settings = builtins.elemAt generations index;
          }
        ) otherFormats;
      })
    );

  # NixOS's activation of three generations in turn, with the real binary.
  keepRun =
    pkgs.runCommand "config-graft-module-keep"
      {
        nativeBuildInputs = [
          pkgs.jq
          pkgs.libplist
          pkgs.yq-go
        ];
      }
      ''
        fail() { echo "$1"; cat out; exit 1; }
        activate() { "$1" > out 2>&1; }
        holds() {
          [ "$(jq -cS . "$2.json")" = "$3" ] || fail "$1: $2.json is $(cat "$2.json"), expected $3"
        }
        xml_holds() {
          [ "$(tail -n +2 app.xml | tr -d '\n' | sed 's/> *</></g')" = "<!DOCTYPE r SYSTEM \"r.dtd\"><r>$2</r>" ] \
            || fail "$1: app.xml is $(cat app.xml), expected $2"
        }
        base() {
          [ "$(jq -cS . "gcroots/json/$2.json/base")" = "$3" ] \
            || fail "$1: the BASE of $2.json is $(cat "gcroots/json/$2.json/base"), expected $3"
        }

        activate ${generation 0} || fail "the first activation failed"
        [ ! -e absent.json ] || fail "an entry with nothing to write created its target"
        base first parent '{"a":1}'
        base first unmarked '{"a":1}'
        holds first parent '{"a":1,"ui":{"x":1,"y":{"z":2}}}'

        # The app changes a key while it is marked, and one before it is handed over.
        jq '.theme = "app"' unmarked.json > edited && cp edited unmarked.json
        jq '.ui.font.size = 9' handed.json > edited && cp edited handed.json
        cp missed.json missed.whole
        echo 'not json' > missed.json
        ! activate ${generation 1} || fail "a refused target did not fail the activation"
        holds second marked '{"a":1,"plain":1,"theme":"dark"}'
        base second marked '{"a":1,"plain":1}'
        holds second unmarked '{"a":1,"theme":"dark"}'
        base second unmarked '{"a":1,"theme":"dark"}'
        holds second handed '{"a":1,"ui":{"font":{"family":"mono","size":9}}}'
        base second handed '{"a":1}'
        holds second parent '{"a":1,"ui":{"x":1,"y":{"z":2}}}'
        holds second only '{"theme":"dark"}'
        base second only '{}'
        for format in yaml toml; do
          [ "$(yq -p "$format" -o json -I 0 . "app.$format")" = '{"com.app":{"kept":1},"ui":{"kept":1}}' ] \
            || fail "$format: $(cat "app.$format")"
        done
        plistutil -f json -i app.plist -o app.json
        holds second app '{"com.app":{"kept":1},"ui":{"kept":1}}'
        xml_holds second '<device>a</device><folder id="f"/><size unit="%">5</size><ui kept="1"/>'

        cp missed.whole missed.json
        activate ${generation 2} || fail "the third activation failed"
        holds third marked '{"a":1,"theme":"dark"}'
        holds third unmarked '{"a":1}'
        holds third handed '{"a":1,"ui":{"font":{"family":"mono","size":9}}}'
        holds third parent '{"a":1,"ui":{"x":1,"y":{"z":2}}}'
        holds third only '{"theme":"dark"}'
        # BASE is still what the last activation to succeed applied, unmarked.
        holds third missed '{"a":1}'
        [ ! -e absent.json ] || fail "an entry with nothing to write created its target"
        [ "$(yq -p yaml -o json -I 0 . app.yaml)" = '{"ui":{"kept":1},"a":1}' ] || fail "yaml: $(cat app.yaml)"
        xml_holds third '<device>a</device><folder id="f"/><size>5</size><ui kept="1"/><a>1</a>'
        echo "_keep ok" > $out
      '';

  # A marker counts only once a run has applied it: three activations that apply a
  # key, mark it and delete its line, the second skipped by a running unit or not.
  keepSkippedRun =
    let
      activation =
        index: settings:
        snippetScript "keep-skipped-${toString index}" (
          nixosConfig (_: {
            systemd.package = pkgs.writeShellScriptBin "systemctl" ''echo "$FAKE_STATE"'';
            environment.managedJson."app.json" = unitEntry // {
              inherit settings;
            };
          })
        );
    in
    pkgs.runCommand "config-graft-module-keep-skipped" { nativeBuildInputs = [ pkgs.jq ]; } ''
      fail() { echo "$1"; cat out; exit 1; }
      expect() {
        rm -rf gcroots
        echo '{"app":1}' > app.json
        FAKE_STATE=inactive ${
          activation 1 {
            a = 1;
            theme = "dark";
          }
        } > out 2>&1 || fail "the first activation failed"
        FAKE_STATE=$1 ${
          activation 2 {
            a = 1;
            theme = kept "dark";
          }
        } > out 2>&1 || fail "the second activation failed"
        FAKE_STATE=inactive ${activation 3 { a = 1; }} > out 2>&1 || fail "the third activation failed"
        [ "$(jq -cS . app.json)" = "$2" ] || fail "marked while $1: app.json is $(cat app.json), expected $2"
      }
      expect inactive '{"a":1,"app":1,"theme":"dark"}'
      expect active '{"a":1,"app":1}'
      echo "a skipped _keep ok" > $out
    '';

  # An entry with a `source` holds no marker, so its `args` name the key: here a
  # runtime source, which drops two keys between starts.
  keepSourceRun =
    let
      dropIns = systemdUnitDropInsOf (nixosConfig (_: {
        systemd.services.app.serviceConfig.ExecStart = "/bin/app";
        environment.managedJson."app.json" = {
          systemdService = "app";
          mode = "startPath";
          source = "/run/secrets/app.json";
          args = [
            "--keep"
            "ui.theme"
          ];
        };
      })) "app";
    in
    pkgs.runCommand "config-graft-module-keep-source" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${startUnit}
      fail() { echo "$1"; cat out; exit 1; }
      startWith() {
        printf '%s' "$1" > source.json
        start ${lib.escapeShellArgs dropIns.preStartLines} || fail "a start failed"
        [ "$(jq -cS . app.json)" = "$2" ] || fail "app.json is $(cat app.json), expected $2"
      }
      export CREDENTIALS_DIRECTORY=$PWD/creds
      mkdir creds
      ln -s "$PWD/source.json" creds/${credentialOf "app.json"}
      echo '{"app": 1}' > app.json
      startWith '{"a":1,"ui":{"theme":"dark","zoom":1}}' '{"a":1,"app":1,"ui":{"theme":"dark","zoom":1}}'
      startWith '{"a":1}' '{"a":1,"app":1,"ui":{"theme":"dark"}}'
      startWith '{"b":1}' '{"app":1,"b":1,"ui":{"theme":"dark"}}'
      echo "--keep beside a runtime source ok" > $out
    '';

  # A start-path entry's starts: a key marked, then its line deleted; another
  # handed over.
  keepStartRun =
    let
      startsWith =
        settings:
        systemdUnitDropInsOf (nixosConfig (_: {
          systemd.services.app.serviceConfig.ExecStart = "/bin/app";
          environment.managedJson."app.json" = unitEntry // {
            mode = "startPath";
            inherit settings;
          };
        })) "app";
      startScript =
        settings:
        let
          dropIns = startsWith settings;
        in
        ''
          rm -rf creds
          credentials ${lib.escapeShellArgs dropIns.credentials}
          start ${lib.escapeShellArgs dropIns.preStartLines} || fail "a start failed"
        '';
    in
    pkgs.runCommand "config-graft-module-keep-start-path" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${startUnit}
      fail() { echo "$1"; cat out; exit 1; }
      holds() { [ "$(jq -cS . app.json)" = "$1" ] || fail "app.json is $(cat app.json), expected $1"; }
      echo '{"app": 1}' > app.json
      ${startScript {
        a = 1;
        id = kept "p1";
        theme = "dark";
      }}
      holds '{"a":1,"app":1,"id":"p1","theme":"dark"}'
      ${startScript {
        a = 1;
        theme = handedOver;
      }}
      holds '{"a":1,"app":1,"id":"p1","theme":"dark"}'
      ${startScript { b = 1; }}
      holds '{"app":1,"b":1,"id":"p1","theme":"dark"}'
      echo "_keep in the start path ok" > $out
    '';

  # A domain's reconciler, through the stub `defaults`: one managed key handed
  # over and another dropped.
  keepDomainRun =
    let
      script = scenario "keep-domain" (
        configGraftLib.activationLine {
          reconciler = fileReconciler {
            inherit lib pkgs;
            format = formatsByName.plist;
            entry = entry {
              inherit package;
              cfprefsdDomain = "com.example.app";
              binary = true;
              settings = {
                a = 1;
                "com.app".kept = handedOver;
              };
            };
          };
          baseLink = testBaseLink;
        }
      );
    in
    pkgs.runCommand "config-graft-module-keep-domain"
      {
        nativeBuildInputs = [
          pkgs.jq
          pkgs.libplist
        ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/log STUB_EXPORT=existing STRICT=1
        printf '<plist version="1.0"><dict><key>com.app</key><dict><key>kept</key><integer>1</integer><key>dropped</key><integer>1</integer></dict></dict></plist>' > existing.xml
        plistutil -f bin -i existing.xml -o existing.plist
        ${setBase}
        set_base existing.plist com.example.app
        _base=$_base ${script} > out 2>&1 || { cat out; exit 1; }
        plistutil -f json -i imported.plist -o imported.json
        [ "$(jq -cS . imported.json)" = '{"a":1,"com.app":{"kept":1}}' ] \
          || { echo "the domain is $(cat imported.json)"; cat out; exit 1; }
        echo "_keep in a domain ok" > $out
      '';

  # The failed assertions of a JSON entry with `settings`.
  refusals =
    settings:
    failedAssertions (unitConfig {
      "/srv/a.json".settings = settings;
    });
in
{
  inherit
    keepRun
    keepSkippedRun
    keepSourceRun
    keepStartRun
    keepDomainRun
    ;

  cases = [
    {
      name = "a marker splits into DESIRED, the next BASE and `--keep`, through the entry's own generator";
      expected = {
        desired = ''{"a":1,"b":{"c":2}}'';
        nextBase = ''{"a":1}'';
        args = [
          "--merge-key=x=id"
          "--keep=ui.theme"
        ];
        create = true;
      };
      actual =
        let
          reconciler =
            (hmConfig {
              managedJson."app.json" = {
                mergeKeys = [ "x=id" ];
                settings = {
                  a = 1;
                  b.c = kept 2;
                  ui.theme = handedOver;
                };
                format = pkgs.formats.json { } // {
                  generate = name: value: pkgs.writeText name (builtins.toJSON value);
                };
              };
            }).home.managed.reconcilers.managedJson."app.json";
        in
        {
          desired = reconciler.desired.text;
          nextBase = reconciler.nextBase.text;
          args = reconciler.configGraftArgs;
          create = reconciler.createIfMissing;
        };
    }
    {
      # `lib.mkForce` on `args` replaces the options' flags, not the markers'.
      name = "settings without a marker record DESIRED itself, and a forced `args` keeps `--keep`";
      expected = {
        nextBase = null;
        recordsDesired = true;
        forced = [
          "--indent=4"
          "--keep=b"
        ];
      };
      actual =
        let
          reconcilers =
            (hmConfig {
              managedJson = {
                "plain.json".settings = {
                  a = 1;
                  b = { };
                };
                "forced.json" = {
                  args = lib.mkForce [ "--indent=4" ];
                  mergeKeys = [ "x=id" ];
                  settings = {
                    a = 1;
                    b = handedOver;
                  };
                };
              };
            }).home.managed.reconcilers.managedJson;
          plain = reconcilers."plain.json";
        in
        {
          inherit (plain) nextBase;
          recordsDesired = plain.baseRecord.base == "${plain.desired}";
          forced = reconcilers."forced.json".configGraftArgs;
        };
    }
    {
      name = "two modules may set one marker, and `lib.mkForce` its value";
      expected = ''{"id":"p1","theme":"light"}'';
      actual =
        let
          module = value: {
            home.managedJson."app.json".settings = {
              id = kept "p1";
              theme = kept value;
            };
          };
        in
        (hmConfig (_: {
          imports = [
            (module "dark")
            (module (lib.mkForce "light"))
          ];
        })).home.managed.reconcilers.managedJson."app.json".desired.value;
    }
    {
      name = "an entry that only hands keys over is active and creates nothing";
      expected = {
        active = true;
        create = false;
        # `{ }` is a value to write, so this one creates its file.
        written = true;
      };
      actual =
        let
          reconcilers =
            (hmConfig {
              managedJson = {
                "only.json".settings.a.b = handedOver;
                "written.json".settings.a = kept { };
              };
            }).home.managed.reconcilers.managedJson;
        in
        {
          inherit (reconcilers."only.json") active;
          create = reconcilers."only.json".createIfMissing;
          written = reconcilers."written.json".createIfMissing;
        };
    }
    {
      name = "a marker that cannot be used is refused, with its entry and its path";
      expected = {
        beside = true;
        notTrue = true;
        list = true;
        nested = true;
        root = true;
        both = true;
        valid = [ ];
      };
      actual =
        let
          refuses =
            settings: text:
            builtins.any (
              message: lib.hasInfix ''managedJson."/srv/a.json"'' message && lib.hasInfix text message
            ) (refusals settings);
        in
        {
          beside = refuses {
            ui.theme = {
              _keep = true;
              values = 1;
            };
          } "- at `ui.theme`, it holds `values` beside `_keep` and `value`";
          notTrue = refuses { ui.theme._keep = "yes"; } "- at `ui.theme`, its `_keep` is not `true`";
          list = refuses { users = [ (kept "a") ]; } "- at `users`, it is inside a list";
          nested = refuses {
            ui = kept { theme = handedOver; };
          } "- at `ui`, its `value` holds another marker";
          root = refuses handedOver "it marks the whole of the settings";
          both = refuses {
            a._keep = false;
            b._keep = false;
          } "- at `a`, its `_keep` is not `true`\n- at `b`, its `_keep` is not `true`";
          valid = refusals {
            a = kept [ 1 ];
            b = handedOver;
          };
        };
    }
    {
      name = "a key handed over must be one `--keep` can name, in the format's own separator";
      expected = {
        dotted = true;
        empty = true;
        # A key kept with its value needs no `--keep`.
        dottedValue = [ ];
        plistDotted = [ ];
        plistColon = true;
      };
      actual =
        let
          plistRefusals =
            settings:
            failedAssertions (
              nixosConfig (_: {
                environment.managedPlist."/etc/app.plist".settings = settings;
              })
            );
          unnameable = builtins.any (lib.hasInfix "cannot be told to keep a key");
        in
        {
          dotted = unnameable (refusals {
            "com.app" = handedOver;
          });
          empty = unnameable (refusals {
            a."" = handedOver;
          });
          dottedValue = refusals { "com.app" = kept 1; };
          plistDotted = plistRefusals { "com.app" = handedOver; };
          plistColon = unnameable (plistRefusals {
            "a:b" = handedOver;
          });
        };
    }
    {
      # `settings` is read without its markers for the lists too.
      name = "an XML entry's markers give `--keep` and `--list` their paths, on every platform";
      expected = lib.genAttrs [ "home" "nixos" "darwin" ] (_: {
        args = [
          "--list=r/b"
          "--keep=r/c/@d"
        ];
        nextBase = true;
      });
      actual =
        let
          managedXml."app.xml".settings.r = {
            a = 1;
            b = kept [ 1 ];
            c."@d" = handedOver;
          };
          given = managed: {
            args = managed.reconcilers.managedXml."app.xml".configGraftArgs;
            nextBase = managed.reconcilers.managedXml."app.xml".nextBase != null;
          };
        in
        {
          home = given (hmConfig { inherit managedXml; }).home.managed;
          nixos = given (nixosConfig { inherit managedXml; }).environment.managed;
          darwin = given (darwinConfig { inherit managedXml; }).environment.managed;
        };
    }
    {
      name = "an XML marker config-graft cannot name, or that leaves no root element, is refused";
      expected = {
        doctypeAlone = true;
        doctypeOnly = true;
        doctypeInBase = true;
        doctypeMarked = [ ];
        soleText = true;
        prefix = true;
        valid = [ ];
      };
      actual =
        let
          xmlRefusals =
            settings:
            failedAssertions (nixosConfig {
              managedXml."/etc/app.xml".settings = settings;
            });
          refuses = settings: text: builtins.any (lib.hasInfix text) (xmlRefusals settings);
        in
        {
          doctypeAlone = refuses { "!DOCTYPE" = "r"; } "with no root element";
          doctypeOnly = refuses {
            "!DOCTYPE" = "r";
            r = handedOver;
          } "with no root element";
          doctypeInBase = refuses {
            "!DOCTYPE" = "r";
            r.a = kept 1;
          } "with no root element";
          doctypeMarked = xmlRefusals {
            "!DOCTYPE" = kept "r";
            r.a = kept 1;
          };
          soleText = refuses { r.a."#text" = handedOver; } "- `r/a/#text`: mark the element, `r/a`";
          prefix = refuses {
            r."@xmlns".x = handedOver;
          } "- `r/@xmlns/x`: mark `\"@xmlns:x\"` beside";
          valid = xmlRefusals {
            r = {
              "@xmlns:x" = handedOver;
              a = {
                "@b" = 1;
                "#text" = handedOver;
              };
            };
          };
        };
    }
    {
      name = "an XML-illegal character in a kept value is rejected with `binary = false`";
      expected = {
        xml = true;
        binary = [ ];
      };
      actual =
        let
          plistRefusals =
            binary:
            failedAssertions (
              nixosConfig (_: {
                environment.managedPlist."/etc/app.plist" = {
                  inherit binary;
                  settings.keys = kept (builtins.fromJSON ''"\u001bWindow"'');
                };
              })
            );
        in
        {
          xml = builtins.any (lib.hasInfix "character an XML plist cannot carry") (plistRefusals false);
          binary = plistRefusals true;
        };
    }
  ];
}
