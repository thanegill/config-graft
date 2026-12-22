# XML entries: the `--list` paths their flags derive from `settings`, what their
# generator is handed, the settings config-graft cannot take, and a run through the
# generator and the real binary.
{ t }:
let
  inherit (t)
    assertionFailures
    configGraftLib
    entry
    filePlan
    fileReconcile
    formatsByName
    hmConfig
    lib
    package
    pkgs
    ;

  # An XML entry's graft flags, as its plan gives them.
  xmlFlags =
    overrides:
    (filePlan {
      inherit lib pkgs;
      format = formatsByName.xml;
      entry = entry ({ format = pkgs.formats.xml { }; } // overrides);
    }).flags;

  # The `--list` paths among them, in order.
  xmlLists =
    overrides:
    map (lib.removePrefix "--list=") (builtins.filter (lib.hasPrefix "--list=") (xmlFlags overrides));

  # What an entry's generator is handed, via a generator returning its input.
  xmlGenerated =
    formatName: settings:
    configGraftLib.mkDesired {
      inherit lib pkgs;
      format = formatsByName.${formatName};
      name = "probe";
      entry = entry {
        inherit settings;
        format = {
          type = lib.types.raw;
          generate = _: value: value;
        };
      };
    };

  xmlFailures =
    entries:
    assertionFailures {
      inherit entries;
      formatName = "xml";
    };

  xmlSettings = {
    configuration = {
      "@version" = 37;
      device = [ { "@id" = "nix"; } ];
      folder = [
        {
          "@id" = "music";
          device = [ { "@id" = "laptop"; } ];
        }
      ];
      gui."@enabled" = true;
      options.listenAddress = [ "default" ];
    };
  };

  # `pkgs.formats.xml` writes a `#comment` beside `#text` on lines of their own,
  # with the end tag indented on the text's line. Through the live reconcile
  # script and the real binary, none of that layout is text, so an app's file
  # holding the bare text is left as written, and a second activation too.
  xmlCommentRun =
    let
      commentEntry = entry {
        inherit package;
        format = pkgs.formats.xml { };
        settings.r.x = {
          "#text" = "t";
          "#comment" = "c";
        };
      };
      desired = configGraftLib.mkDesired {
        inherit lib pkgs;
        format = formatsByName.xml;
        name = "comment.xml";
        entry = commentEntry;
      };
      reconcile = fileReconcile {
        inherit lib pkgs desired;
        format = formatsByName.xml;
        entry = commentEntry;
        target = "target.xml";
      };
    in
    pkgs.runCommand "config-graft-module-xml-comment" { } ''
      grep -qF '<!--c-->' ${desired} \
        || { echo "the generator wrote no comment:"; cat ${desired}; exit 1; }
      run() { "$@"; }
      printf '%s' '<r><x>t</x></r>' > target.xml
      cp target.xml before.xml
      _prev=""
      {
        ${reconcile}
      } 2> stderr.log || { cat stderr.log; exit 1; }
      cmp -s before.xml target.xml \
        || { echo "the first activation rewrote the text:"; diff before.xml target.xml; exit 1; }
      _prev=${desired}
      ${reconcile}
      cmp -s before.xml target.xml \
        || { echo "a second activation rewrote the target:"; diff before.xml target.xml; exit 1; }
      echo "managedXml comment ok" > $out
    '';

  # A managed XML entry through the live reconcile script, the generator and the
  # real binary, against a target the app wrote: a comment ahead of the root, an
  # element of its own, and one sibling in each of three lists that Nix declares
  # with one item, one of them inside a folder matched by its `@id`. `--list` is
  # what keeps the app's siblings: without it each input holds one `device`, and
  # DESIRED's is merged into the app's. A `mergeKeys` field forces no list where
  # the app's element lacks it, as both app devices do, so each of those lists
  # rests on `--list` alone, one of them on a path through the folder list. No
  # `--list` may name a missing element, which the binary would warn about, and
  # the attribute bool must arrive as `true`, not Python's `True`.
  xmlRun =
    let
      xmlEntry = entry {
        inherit package;
        format = pkgs.formats.xml { };
        settings = xmlSettings;
        mergeKeys = [
          "configuration/folder=@id"
          "@id"
        ];
      };
      desired = configGraftLib.mkDesired {
        inherit lib pkgs;
        format = formatsByName.xml;
        name = "app.xml";
        entry = xmlEntry;
      };
      reconcile = fileReconcile {
        inherit lib pkgs desired;
        format = formatsByName.xml;
        entry = xmlEntry;
        target = "target.xml";
      };
    in
    pkgs.runCommand "config-graft-module-xml" { } ''
      run() { "$@"; }
      cat > target.xml <<'EOF'
      <?xml version="1.0" encoding="UTF-8"?>
      <!-- written by the app -->
      <configuration version="37">
        <device name="app"/>
        <folder id="music">
          <device name="phone"/>
        </folder>
        <options>
          <appOwned>keep</appOwned>
          <listenAddress>tcp://0.0.0.0:22000</listenAddress>
        </options>
      </configuration>
      EOF
      _prev=""
      {
        ${reconcile}
      } 2> stderr.log || { cat stderr.log; exit 1; }
      for want in \
        '<!-- written by the app -->' \
        '<device name="app"/>' \
        '<device id="nix"/>' \
        '<device name="phone"/>' \
        '<device id="laptop"/>' \
        '<appOwned>keep</appOwned>' \
        '<listenAddress>tcp://0.0.0.0:22000</listenAddress>' \
        '<listenAddress>default</listenAddress>' \
        '<gui enabled="true"'; do
        grep -qF -- "$want" target.xml \
          || { echo "missing $want:"; cat target.xml; exit 1; }
      done
      [ "$(grep -c '<folder' target.xml)" = 1 ] \
        || { echo "the folder was not matched by its id:"; cat target.xml; exit 1; }
      [ "$(grep -c '<device' target.xml)" = 4 ] \
        || { echo "a device was merged into another:"; cat target.xml; exit 1; }
      if grep -qi warning stderr.log; then
        echo "the binary warned:"; cat stderr.log; exit 1
      fi

      cp target.xml first.xml
      _prev=${desired}
      ${reconcile}
      cmp -s first.xml target.xml \
        || { echo "a second activation rewrote the target:"; diff first.xml target.xml; exit 1; }
      echo "managedXml ok" > $out
    '';

  # A `source` XML entry has no Nix lists to derive `--list` from, so `lists`
  # names them: the one `device` each side holds stays two elements, which
  # without `--list` would be merged into one.
  xmlSourceRun =
    let
      sourceEntry = entry {
        inherit package;
        source = pkgs.writeText "desired.xml" ''<configuration><device id="nix"/></configuration>'';
        lists = [ "configuration/device" ];
      };
      reconcile = fileReconcile {
        inherit lib pkgs;
        format = formatsByName.xml;
        entry = sourceEntry;
        desired = sourceEntry.source;
        target = "target.xml";
      };
    in
    pkgs.runCommand "config-graft-module-xml-source" { } ''
      run() { "$@"; }
      printf '%s' '<configuration><device name="app"/></configuration>' > target.xml
      _prev=""
      {
        ${reconcile}
      } 2> stderr.log || { cat stderr.log; exit 1; }
      grep -qF '<device name="app"/>' target.xml && grep -qF '<device id="nix"/>' target.xml \
        || { echo "the two devices were merged:"; cat target.xml; exit 1; }
      if grep -qi warning stderr.log; then
        echo "the binary warned:"; cat stderr.log; exit 1
      fi
      cp target.xml first.xml
      _prev=${sourceEntry.source}
      ${reconcile}
      cmp -s first.xml target.xml \
        || { echo "a second activation rewrote the target:"; diff first.xml target.xml; exit 1; }
      echo "managedXml lists ok" > $out
    '';

  # A document type reaches DESIRED on the line after the XML declaration, or
  # first where a `format` override writes none, with the generator never seeing
  # it as a second root. Through the live reconcile script and the real binary,
  # it replaces the app's own document type, keeping the app's elements, a second
  # activation changes nothing, and dropping it from `settings` prunes it.
  xmlDoctypeRun =
    let
      settings = {
        "!DOCTYPE" = ''fontconfig SYSTEM "urn:fontconfig:fonts.dtd"'';
        fontconfig.dir = "/a";
      };
      desired =
        format: settings:
        configGraftLib.mkDesired {
          inherit lib pkgs;
          format = formatsByName.xml;
          name = "doctype";
          entry = entry { inherit format settings; };
        };
      withoutDeclaration = {
        type = lib.types.raw;
        generate = name: _: pkgs.writeText name "<fontconfig/>\n";
      };
      reconcile =
        settings:
        let
          liveEntry = entry {
            inherit package settings;
            format = pkgs.formats.xml { };
          };
        in
        fileReconcile {
          inherit lib pkgs;
          format = formatsByName.xml;
          entry = liveEntry;
          desired = desired liveEntry.format settings;
          target = "target.xml";
        };
      withDoctype = desired (pkgs.formats.xml { }) settings;
      withoutDoctype = builtins.removeAttrs settings [ "!DOCTYPE" ];
    in
    pkgs.runCommand "config-graft-module-xml-doctype" { } ''
      printf '%s\n' '<?xml version="1.0" encoding="utf-8"?>' \
        '<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">' \
        '<fontconfig>' '  <dir>/a</dir>' '</fontconfig>' > expected.xml
      diff expected.xml ${withDoctype}
      printf '%s\n' '<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">' \
        '<fontconfig/>' > expected.xml
      diff expected.xml ${desired withoutDeclaration settings}

      run() { "$@"; }
      printf '%s\n' '<!DOCTYPE fontconfig SYSTEM "app.dtd">' \
        '<fontconfig><dir>/a</dir><cache>/c</cache></fontconfig>' > target.xml
      _prev=""
      ${reconcile settings}
      grep -qF '<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">' target.xml \
        && ! grep -qF 'app.dtd' target.xml && grep -qF '<cache>/c</cache>' target.xml \
        || { echo "the document type was not replaced, or the app's element was lost:"; cat target.xml; exit 1; }
      cp target.xml first.xml
      _prev=${withDoctype}
      ${reconcile settings}
      cmp -s first.xml target.xml \
        || { echo "a second activation rewrote the target:"; diff first.xml target.xml; exit 1; }
      ${reconcile withoutDoctype}
      ! grep -qF '<!DOCTYPE' target.xml && grep -qF '<cache>/c</cache>' target.xml \
        || { echo "the dropped document type was not pruned:"; cat target.xml; exit 1; }
      echo "managedXml doctype ok" > $out
    '';
in
{
  inherit
    xmlFlags
    xmlLists
    xmlGenerated
    xmlFailures
    xmlSettings
    xmlCommentRun
    xmlRun
    xmlSourceRun
    xmlDoctypeRun
    ;

  cases = [
    {
      name = "an XML entry passes each list below the root as `--list`, list items adding no segment";
      expected = [
        "configuration/folder"
        "configuration/folder/device"
        "configuration/options/listenAddress"
      ];
      actual = xmlLists {
        settings.configuration = {
          "@version" = 37;
          "#comment" = [ "a comment each" ];
          folder = [
            {
              "@id" = "a";
              device = [ { "@id" = "x"; } ];
            }
            {
              "@id" = "b";
              device = [ { "@id" = "y"; } ];
            }
          ];
          gui = {
            "@enabled" = true;
            "#text" = "on";
          };
          options = {
            listenAddress = [ "default" ];
            minDiskFree = {
              "@unit" = "%";
              "#text" = 1;
            };
          };
        };
      };
    }
    {
      # The root element is never a list, and an empty list writes no element, so
      # `--list` would name nothing.
      name = "an XML entry passes no `--list` for the root or an empty list";
      expected = {
        root = [ ];
        empty = [ ];
      };
      actual = {
        root = xmlLists { settings.r = [ { a = 1; } ]; };
        empty = xmlLists { settings.r.a = [ ]; };
      };
    }
    {
      name = "an XML list nested in a list item is passed, and one directly inside a list is not";
      expected = [
        "r/a"
        "r/a/b"
      ];
      actual = xmlLists {
        settings.r.a = [
          [ 1 ]
          { b = [ 2 ]; }
        ];
      };
    }
    {
      # config-graft splits `--list` on `/` and refuses an empty name (exit 2).
      name = "an XML list whose path holds an empty name or a `/` is not passed";
      expected = [ "r/c" ];
      actual = xmlLists {
        settings.r = {
          "a/b" = [ 1 ];
          "" = [ 2 ];
          c = [ 3 ];
        };
      };
    }
    {
      # A derivation refers to itself (`drv.out`), so walking it would not end.
      name = "an XML value that is a derivation is a leaf";
      expected = [ ];
      actual = xmlLists { settings.r.a = pkgs.writeText "probe" ""; };
    }
    {
      # The two grafts take one flags list, so a list either declares is a list
      # in both.
      name = "an XML entry passes the lists of `settings` and `unprunedSettings`, each once";
      expected = [
        "r/a"
        "r/b"
      ];
      actual = xmlLists {
        settings.r.a = [ 1 ];
        unprunedSettings.r = {
          a = [ 2 ];
          b = [ 3 ];
        };
      };
    }
    {
      # Nothing to derive: a `source` is built elsewhere, and `null` is empty.
      name = "an XML entry with `source` or `settings = null`, and a JSON entry, pass no `--list`";
      expected = [ ];
      actual =
        xmlLists {
          source = "/nix/store/app.xml";
          settings = { };
        }
        ++ xmlLists { settings = null; }
        ++
          builtins.filter (lib.hasPrefix "--list")
            (filePlan {
              inherit lib pkgs;
              format = formatsByName.json;
              entry = entry { settings.a = [ 1 ]; };
            }).flags;
    }
    {
      name = "an XML entry passes `mergeKeys` as `--merge-key=`, ahead of its `--list`";
      expected = [
        "--merge-key=configuration/folder=@id"
        "--list=configuration/folder"
      ];
      actual = xmlFlags {
        settings.configuration.folder = [ { "@id" = "a"; } ];
        mergeKeys = [ "configuration/folder=@id" ];
      };
    }
    {
      name = "an XML attribute's bool and null reach the generator as text, element values as they are";
      expected = {
        r = {
          "@a" = "true";
          "@b" = "false";
          "@c" = "";
          "@n" = 1;
          "#text" = "";
          "@xmlns" = {
            "" = "";
            x = "true";
            z = "urn:z";
          };
          d = true;
          e = null;
          f = [ { "@g" = "true"; } ];
        };
      };
      actual = xmlGenerated "xml" {
        r = {
          "@a" = true;
          "@b" = false;
          "@c" = null;
          "@n" = 1;
          "#text" = null;
          "@xmlns" = {
            "" = null;
            x = true;
            z = "urn:z";
          };
          d = true;
          e = null;
          f = [ { "@g" = true; } ];
        };
      };
    }
    {
      name = "a JSON entry's `@` keys reach the generator untouched";
      expected = {
        "@a" = true;
      };
      actual = xmlGenerated "json" { "@a" = true; };
    }
    {
      name = "a `source` XML entry passes its `lists` as `--list`";
      expected = [
        "configuration/folder"
        "configuration/folder/device"
      ];
      actual = xmlLists {
        source = "/nix/store/app.xml";
        lists = [
          "configuration/folder"
          "configuration/folder/device"
        ];
      };
    }
    {
      name = "an XML entry's `lists` add to the lists in its settings, each passed once";
      expected = [
        "r/a"
        "r/b"
        "r/c"
      ];
      actual = xmlLists {
        settings.r.a = [ 1 ];
        unprunedSettings.r.b = [ 2 ];
        lists = [
          "r/c"
          "r/b"
          "r/a"
        ];
      };
    }
    {
      name = "an XML entry with `settings = null` passes its `lists`";
      expected = [ "r/a" ];
      actual = xmlLists {
        settings = null;
        lists = [ "r/a" ];
      };
    }
    {
      # Only `settings` and `unprunedSettings` say what the root is.
      name = "an XML `lists` path from another root than its settings' fails evaluation";
      expected = {
        settings = [ "`x/a`" ];
        unpruned = [ "`x/a`" ];
        source = [ ];
      };
      actual =
        let
          named =
            probe:
            builtins.filter
              (
                path:
                lib.hasInfix path (
                  lib.concatStrings (xmlFailures {
                    inherit probe;
                  })
                )
              )
              [
                "`r/a`"
                "` r /a`"
                "`x/a`"
              ];
        in
        {
          settings = named {
            settings.r.b = 1;
            lists = [
              "r/a"
              " r /a"
              "x/a"
            ];
          };
          unpruned = named {
            unprunedSettings.r.b = 1;
            lists = [
              "r/a"
              "x/a"
            ];
          };
          source = named {
            source = "/nix/store/app.xml";
            lists = [ "x/a" ];
          };
        };
    }
    {
      name = "an XML `lists` path that is the root alone or holds an empty name fails evaluation";
      expected = {
        failures = 1;
        named = [
          true
          true
          true
          true
          true
        ];
        valid = false;
      };
      actual =
        let
          verticalTab = builtins.fromJSON ''"\u000b"'';
          failures = xmlFailures {
            probe = {
              source = "/nix/store/app.xml";
              lists = [
                "r"
                "r//a"
                "r/"
                " /a"
                "r/${verticalTab}"
                "r/b"
              ];
            };
          };
          message = lib.concatStrings failures;
        in
        {
          failures = builtins.length failures;
          named = map (path: lib.hasInfix "`${path}`" message) [
            "r"
            "r//a"
            "r/"
            " /a"
            "r/${verticalTab}"
          ];
          valid = lib.hasInfix "`r/b`" message;
        };
    }
    {
      # Through the real module, so the option cannot move out of the XML-only
      # block unnoticed, or into every format's.
      name = "`lists` reaches home-manager activation on an XML entry, and is no JSON option";
      expected = {
        xml = true;
        json = false;
        jsonWithout = true;
      };
      actual = {
        xml =
          lib.hasInfix " '--list=r/a'"
            (hmConfig {
              managedXml."app.xml" = {
                source = pkgs.writeText "app.xml" "<r/>";
                lists = [ "r/a" ];
              };
            }).home.activation.managedXml.data;
        json =
          (builtins.tryEval
            (hmConfig {
              managedJson."app.json" = {
                settings.a = 1;
                lists = [ "a" ];
              };
            }).home.activation.managedJson.data
          ).success;
        # The same entry without `lists` evaluates, so `json` fails for `lists`.
        jsonWithout =
          (builtins.tryEval
            (hmConfig {
              managedJson."app.json".settings.a = 1;
            }).home.activation.managedJson.data
          ).success;
      };
    }
    {
      name = "XML settings config-graft cannot take fail evaluation, naming each path";
      expected = {
        failures = 1;
        named = [
          true
          true
          true
          true
          true
          true
          true
          true
        ];
        problems = 8;
        namespaces = false;
      };
      actual =
        let
          failures = xmlFailures {
            probe.settings.r = {
              a = [ [ 1 ] ];
              "@b" = [ 1 ];
              "@c".x = 1;
              "#text" = [ "t" ];
              "@xmlns".x = "urn:x";
              "d/e" = [ 1 ];
              "" = [ 2 ];
              f."@g" = true;
              g."@xmlns".y = [ 1 ];
              h = [
                { "@id" = [ 1 ]; }
                { "@id" = [ 2 ]; }
              ];
            };
          };
          message = lib.concatStrings failures;
        in
        {
          failures = builtins.length failures;
          named = map (path: lib.hasInfix "settings.${path}:" message) [
            "r.a"
            "r.\"@b\""
            "r.\"@c\""
            "r.\"#text\""
            "r.\"d/e\""
            "r.\"\""
            "r.g.\"@xmlns\""
            "r.h.\"@id\""
          ];
          problems = builtins.length (lib.filter (lib.hasPrefix "  - ") (lib.splitString "\n" message));
          namespaces = lib.hasInfix "settings.r.\"@xmlns\"" message;
        };
    }
    {
      name = "an XML namespace prefix that is null or empty fails evaluation, the default namespace passes";
      expected = [
        "r.\"@xmlns\".x"
        "r.\"@xmlns\".y"
      ];
      actual =
        let
          message = lib.concatStrings (xmlFailures {
            probe.settings.r."@xmlns" = {
              "" = null;
              x = null;
              y = "";
              z = "urn:z";
              w = false;
            };
          });
        in
        builtins.filter (path: lib.hasInfix "settings.${path}:" message) [
          "r.\"@xmlns\""
          "r.\"@xmlns\".\"\""
          "r.\"@xmlns\".x"
          "r.\"@xmlns\".y"
          "r.\"@xmlns\".z"
          "r.\"@xmlns\".w"
        ];
    }
    {
      # A bool or a number is text once written, and an empty attribute set is an
      # empty child element.
      name = "XML text beside a child element fails evaluation as mixed content, naming each path";
      expected = {
        failures = 1;
        named = [
          true
          true
          true
          true
          true
        ];
        problems = 5;
      };
      actual =
        let
          failures = xmlFailures {
            probe.settings.r = {
              text = {
                "#text" = "t";
                b = 1;
              };
              bool = {
                "#text" = false;
                "@a" = 1;
                b = 1;
              };
              number = {
                "#text" = 0;
                b = [ { } ];
              };
              emptyChild = {
                "#text" = "t";
                b = { };
              };
              item = [
                {
                  "#text" = "t";
                  b = 1;
                }
              ];
            };
          };
          message = lib.concatStrings failures;
        in
        {
          failures = builtins.length failures;
          named =
            map (path: lib.hasInfix "settings.r.${path}.\"#text\": text beside child elements" message)
              [
                "text"
                "bool"
                "number"
                "emptyChild"
                "item"
              ];
          problems = builtins.length (lib.filter (lib.hasPrefix "  - ") (lib.splitString "\n" message));
        };
    }
    {
      # Whitespace beside children is layout to config-graft, and an empty list
      # writes none.
      name = "XML text beside no child element, or only whitespace beside one, passes evaluation";
      expected = [ ];
      actual = xmlFailures {
        probe.settings.r = {
          empty = {
            "#text" = "";
            b = 1;
          };
          null = {
            "#text" = null;
            b = 1;
          };
          whitespace = {
            "#text" = " \n\t";
            b = 1;
          };
          attributes = {
            "#text" = "t";
            "@a" = 1;
          };
          emptyList = {
            "#text" = "t";
            b = [ ];
          };
        };
      };
    }
    {
      name = "XML text or an attribute value holding a carriage return fails evaluation, naming each path";
      expected = [
        true
        true
        true
        true
      ];
      actual =
        let
          message = lib.concatStrings (xmlFailures {
            probe.settings.r = {
              text = "a\rb";
              attr."@a" = "a\r\nb";
              mixed = {
                "@a" = 1;
                "#text" = "\r";
              };
              item = [ "\r" ];
            };
          });
        in
        map (path: lib.hasInfix "settings.${path}: a carriage return" message) [
          "r.text"
          "r.attr.\"@a\""
          "r.mixed.\"#text\""
          "r.item"
        ];
    }
    {
      # Neither alone is mixed content, but each graft replaces the other's side.
      name = "XML text in `settings` beside child elements in `unprunedSettings` fails evaluation";
      expected = [
        [ true ]
        [ true ]
        [ ]
      ];
      actual =
        map
          (
            probe:
            map (lib.hasInfix "sets `r.x` with text in one of `settings` and `unprunedSettings`") (xmlFailures {
              inherit probe;
            })
          )
          [
            {
              settings.r.x."#text" = "t";
              unprunedSettings.r.x.c = 1;
            }
            {
              settings.r.x.c = 1;
              unprunedSettings.r.x = {
                "@a" = 1;
                "#text" = "t";
              };
            }
            {
              settings.r.x."#text" = "t";
              unprunedSettings.r.x."@a" = 1;
            }
          ];
    }
    {
      name = "XML `unprunedSettings` config-graft cannot take fail evaluation under their own name";
      expected = [ true ];
      actual = map (lib.hasInfix "has `unprunedSettings` that config-graft cannot take") (xmlFailures {
        probe = {
          settings.r.a = 1;
          unprunedSettings.r.b = [ [ 1 ] ];
        };
      });
    }
    {
      name = "XML settings config-graft can take, and `settings = null`, pass the XML assertion";
      expected = [ ];
      actual = xmlFailures {
        good.settings = xmlSettings;
        removed.settings = null;
      };
    }
    {
      name = "an XML document type that is not a string or holds an internal subset fails evaluation";
      expected = [
        false
        true
        true
      ];
      actual =
        map
          (
            doctype:
            lib.hasInfix "settings.\"!DOCTYPE\": a document type" (
              lib.concatStrings (xmlFailures {
                probe.settings = {
                  "!DOCTYPE" = doctype;
                  r.a = 1;
                };
              })
            )
          )
          [
            ''r PUBLIC "-//p//EN" "r.dtd"''
            ''r [ <!ENTITY e "x"> ]''
            { name = "r"; }
          ];
    }
    {
      # Beside the root it is no element, so no second root, list or mixed text.
      name = "an XML document type is neither an element nor a root `lists` may start at";
      expected = {
        failures = [ "`!DOCTYPE/a`" ];
        lists = [ "r/a" ];
      };
      actual = {
        failures =
          builtins.filter
            (
              path:
              lib.hasInfix path (
                lib.concatStrings (xmlFailures {
                  probe = {
                    settings = {
                      "!DOCTYPE" = "r";
                      r.a = [ 1 ];
                    };
                    lists = [
                      "r/a"
                      "!DOCTYPE/a"
                    ];
                  };
                })
              )
            )
            [
              "`r/a`"
              "`!DOCTYPE/a`"
              "settings."
            ];
        lists = xmlLists {
          settings = {
            "!DOCTYPE" = "r";
            r.a = [ 1 ];
          };
        };
      };
    }
  ];
}
