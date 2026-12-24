# The build-time guards over plans that both platforms run, in one order
# (`mkEntryAssertions`), and the shared target and domain guard each platform feeds
# its own way.
let
  inherit (import ./xml.nix) xmlShape isListablePath doctypeKey;

  # Build-time guard against two entries sharing a BASE path, which happens when
  # their names are one path once simplified (`a` and `./a`, `a//b` and `a/b`).
  # home-manager would keep one link and reconcile the other entry against its BASE,
  # and the system toplevel fails to build on the second link. Each plan carries its
  # `option` path and its platform's `base`.
  baseAssertions =
    { lib, plans }:
    lib.mapAttrsToList (base: sharing: {
      assertion = builtins.length sharing < 2;
      message = ''
        ${lib.concatMapStringsSep " and " (e: "${e.option}.\"${e.name}\"") sharing} share
        the BASE path `${base}`: they name the same path once `.`, `//` and a
        leading or trailing `/` are simplified. Rename one of them.
      '';
    }) (builtins.groupBy (e: e.base) plans);

  # Build-time guards for one format's active plans: `cfprefsdDomain` drives
  # macOS-only tooling, XML settings must be generated as config-graft reads them
  # (`xmlShape`) and an XML entry's `lists` must be paths `--list` takes, and
  # `settings`/`source` are mutually exclusive.
  fileAssertions =
    {
      lib,
      pkgs,
      format,
      plans,
    }:
    lib.optionals (format.name == "plist") (
      let
        # Whether any string in `value` -- keys included -- holds a character an XML
        # plist cannot carry. Tested on the JSON rendering, where exactly those
        # characters survive as an escape: `builtins.toJSON` writes the C0 controls
        # as `\uXXXX`, `\b` or `\f`, and the three XML keeps (tab, newline, carriage
        # return) as `\t`/`\n`/`\r`. `\r` is off the list because the writer emits a
        # CR as the character reference `&#13;`. Escaped backslashes are dropped
        # first, so a value holding the literal text `\u001b` is not mistaken for a
        # control byte. Nix has no character-class regex, hence the substring test.
        hasXmlIllegalChar =
          value:
          let
            escapes = builtins.replaceStrings [ "\\\\" ] [ "" ] (builtins.toJSON value);
          in
          lib.any (needle: lib.hasInfix needle escapes) [
            "\\u00"
            "\\b"
            "\\f"
            # The two non-characters the writer also refuses. `builtins.toJSON`
            # emits these raw rather than as an escape, so they are matched as
            # themselves.
            (builtins.fromJSON ''"\uFFFE"'')
            (builtins.fromJSON ''"\uFFFF"'')
          ];
      in
      lib.concatMap (
        plan:
        let
          inherit (plan) entry;
        in
        [
          {
            assertion = entry.cfprefsdDomain == null || pkgs.stdenv.hostPlatform.isDarwin;
            message = ''
              ${plan.option}."${plan.name}".cfprefsdDomain is set,
              but cfprefsd and defaults exist only on macOS (this configuration
              targets ${pkgs.stdenv.hostPlatform.system}). Unset it to edit the
              plist file in place instead.
            '';
          }
        ]
        # An XML DESIRED cannot carry such a character, and the reconcile refuses
        # that write rather than emitting a file only macOS can read. Catch it at
        # build time instead of at activation. A `source` replaces `settings`
        # only, never `unprunedSettings`.
        ++
          map
            (field: {
              assertion =
                entry.binary
                || (field == "settings" && entry.source != null)
                || !(hasXmlIllegalChar (entry.${field} or { }));
              message = ''
                ${plan.option}."${plan.name}" has `${field}` holding a
                character an XML plist cannot carry (a C0 control other than tab,
                newline or carriage return -- e.g. the ESC 0x1B separators in
                `NSUserKeyEquivalents` -- or U+FFFE or U+FFFF), but `binary` is false,
                so its DESIRED would be generated as XML and the reconcile would
                refuse the write. Set `binary = true` on this entry.
              '';
            })
            [
              "settings"
              "unprunedSettings"
            ]
      ) plans
    )
    # `pkgs.formats.xml` writes these rather than failing, as a Python repr or as
    # mixed content config-graft refuses at activation.
    ++ lib.optionals (format.name == "xml") (
      lib.concatMap (
        plan:
        map
          (
            field:
            let
              describe =
                finding:
                "${field}.${lib.showAttrPath finding.path}: ${
                  {
                    list = "a list whose path holds an empty name or a `/`, which `--list` cannot name";
                    nested = "a list directly inside a list";
                    markup = "a list or an attribute set as an attribute's value or as `#text`";
                    undeclare = "a namespace prefix that is null or empty, which XML 1.0 cannot undeclare";
                    mixed = "text beside child elements (mixed content), which config-graft refuses";
                    doctype = "a document type that is not a string, or holds an internal subset (`[`), which config-graft refuses";
                    return = "a carriage return, which `pkgs.formats.xml` writes as itself and XML reads as a line feed (in an attribute, a space), so the file would never hold it";
                  }
                  .${finding.kind}
                }";
              unwritable = lib.unique (
                map describe (
                  builtins.filter (finding: finding.kind != "list" || !(isListablePath lib finding.path)) (
                    xmlShape lib (plan.entry.${field} or { })
                  )
                )
              );
            in
            {
              assertion = unwritable == [ ];
              message = ''
                ${plan.option}."${plan.name}" has `${field}` that config-graft cannot take as generated:
                ${lib.concatMapStringsSep "\n" (problem: "  - ${problem}") unwritable}
              '';
            }
          )
          [
            "settings"
            "unprunedSettings"
          ]
      ) plans
      # Each of the two grafts writes its own side of an element, so text in one
      # and child elements in the other undo each other at every activation, the
      # text's graft deleting the app's children each time.
      ++ map (
        plan:
        let
          tree = field: if builtins.isAttrs (plan.entry.${field} or null) then plan.entry.${field} else { };
          isNode = value: builtins.isAttrs value && !(lib.isStringLike value);
          mixedIn =
            settings:
            map (finding: finding.path) (
              builtins.filter (finding: finding.kind == "mixed") (xmlShape lib settings)
            );
          alone = mixedIn (tree "settings") ++ mixedIn (tree "unprunedSettings");
          together = builtins.filter (path: !(lib.elem path alone)) (
            mixedIn (
              lib.recursiveUpdateUntil (
                _: a: b:
                !(isNode a && isNode b)
              ) (tree "settings") (tree "unprunedSettings")
            )
          );
        in
        {
          assertion = together == [ ];
          message = ''
            ${plan.option}."${plan.name}" sets ${
              lib.concatMapStringsSep ", " (path: "`${lib.showAttrPath (lib.init path)}`") together
            } with text in one of `settings` and `unprunedSettings` and child elements in
            the other. An element holds one or the other, so each graft would replace
            what the other wrote, deleting the app's child elements every time; set the
            element in one of them.
          '';
        }
      ) plans
      # config-graft trims each name, refuses an empty one, and ignores the root
      # alone or a path from another root, but only at activation.
      ++ map (
        plan:
        let
          rootsOf =
            value:
            lib.optionals (builtins.isAttrs value && !(lib.isStringLike value)) (
              builtins.filter (name: !(lib.hasPrefix "#" name) && name != doctypeKey) (builtins.attrNames value)
            );
          roots = lib.unique (rootsOf plan.entry.settings ++ rootsOf (plan.entry.unprunedSettings or { }));
          unlistable = builtins.filter (
            path:
            let
              names = lib.splitString "/" path;
            in
            builtins.length names < 2
            || lib.any (name: builtins.match "[[:space:]]*" name != null) names
            || (roots != [ ] && !(lib.elem (lib.trim (builtins.head names)) roots))
          ) plan.entry.lists;
        in
        {
          assertion = unlistable == [ ];
          message = ''
            ${plan.option}."${plan.name}".lists has ${
              lib.concatMapStringsSep ", " (path: "`${path}`") unlistable
            }: a path names an element below the root element, starting with the
            root element's name${
              lib.optionalString (roots != [ ]) " (${lib.concatMapStringsSep ", " (root: "`${root}`") roots})"
            } and joining names with `/`, none of them empty.
          '';
        }
      ) plans
    )
    ++ map (plan: {
      assertion = !(plan.entry.settings != { } && plan.entry.source != null);
      message = ''
        ${plan.option}."${plan.name}" sets both `settings` and
        `source`; they are mutually exclusive; use one.
      '';
    }) plans;

  # Build-time guards for `whileRunning.restart` on any plan: it drives osascript
  # and open, which exist only on macOS, and a system entry acts as `restartUser`
  # (`system.primaryUser`), which must be set (`needsUser`).
  restartAssertions =
    {
      lib,
      pkgs,
      plans,
      needsUser,
      restartUser,
    }:
    lib.concatMap (
      plan:
      lib.optionals (plan.restart != [ ]) [
        {
          assertion = pkgs.stdenv.hostPlatform.isDarwin;
          message = ''
            ${plan.option}."${plan.name}".whileRunning.restart is set, but
            quitting and relaunching an app uses osascript and open, which
            exist only on macOS (this configuration targets
            ${pkgs.stdenv.hostPlatform.system}). Use whileRunning.skip instead.
          '';
        }
        {
          assertion = !needsUser || !pkgs.stdenv.hostPlatform.isDarwin || restartUser != null;
          message = ''
            ${plan.option}."${plan.name}".whileRunning.restart is set, but
            system.primaryUser is not: a system entry quits and relaunches the
            app as that user. Set system.primaryUser.
          '';
        }
      ]
    ) plans;
in
{
  # The build-time guards both platforms run over their plans, in one order: per
  # format, the plist and XML checks then `settings`/`source` (`fileAssertions`); per
  # format, then for the directories, `whileRunning.restart`; then two plans sharing
  # a BASE path. `fileGroups` is a list of `{ format, plans }` holding the active
  # file plans, `directoryPlans` every directory plan, and `basePlans` the plans
  # whose BASE is kept in the generation, each with its `base` path. `needsUser`
  # (the system modules) requires `restartUser` for a restart.
  mkEntryAssertions =
    {
      lib,
      pkgs,
      fileGroups,
      directoryPlans,
      basePlans,
      needsUser ? false,
      restartUser ? null,
    }:
    lib.concatMap (
      { format, plans }:
      fileAssertions {
        inherit
          lib
          pkgs
          format
          plans
          ;
      }
    ) fileGroups
    ++ lib.concatMap (
      { plans, ... }:
      restartAssertions {
        inherit
          lib
          pkgs
          plans
          needsUser
          restartUser
          ;
      }
    ) fileGroups
    ++ restartAssertions {
      inherit
        lib
        pkgs
        needsUser
        restartUser
        ;
      plans = directoryPlans;
    }
    ++ baseAssertions {
      inherit lib;
      plans = basePlans;
    };

  # Build-time guard against two entries reconciling one target (or one cfprefsd
  # domain), in one format or across formats. Each reconciles against its own BASE,
  # so a key both set flips on every activation, a key moved between them is pruned
  # by one and re-added by the other, and two formats can't both parse one file.
  # Targets are compared as written, so `a` and `./a` are not caught. `entries` is a
  # list of `{ option, name, target }`, `option` the full option path; `what` names
  # the target in the message.
  mkSharedTargetAssertions =
    {
      lib,
      what,
      entries,
    }:
    lib.mapAttrsToList (target: sharing: {
      assertion = builtins.length sharing < 2;
      message = ''
        ${lib.concatMapStringsSep " and " (e: "${e.option}.\"${e.name}\"") sharing}
        reconcile the same ${what} `${target}`, each against its own BASE: a key
        both set flips on every activation, and a key moved between them is pruned
        by one and re-added by the other. Set the keys in one entry.
      '';
    }) (builtins.groupBy (e: e.target) entries);
}
