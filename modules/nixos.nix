# NixOS module: declaratively manage system-level config files an application owns
# and writes to itself, via `environment.managed{Json,Plist,Yaml,Toml,Xml}`. The
# system module is shared (./lib/system.nix); this file wires activation the NixOS
# way, a named `config-graft` activation script run via the activation topological
# sort, and declares the options of an entry tied to a systemd unit
# (`unitOptions`). The flake applies it with `self` so the default package is this
# flake's own build, so no overlay or `PATH` entry is needed.
#
# The snippets share the activate script's shell, so `config-graft-etc-static`,
# which `etc` waits for, records where /etc/static points before `etc` repoints it
# at this generation, and the reconcile reads that as its BASE root. Under an
# overlay /etc there is no /etc/static and the record stays empty.
#
# `unitScoped` has the system module read those options: such an entry is merged only
# while that systemd unit is stopped, in activation or in the unit's start path
# (`mode`), and restarts the unit when its DESIRED changes, through a drop-in in
# `systemd.packages`.
{ self }:
{
  config,
  lib,
  pkgs,
  utils,
  ...
}:
let
  configGraftLib = import ./lib { inherit lib pkgs; };
  formats = lib.attrValues configGraftLib.formats;

  # The options of an entry tied to a systemd unit, a module declaring each
  # `environment.managed<Format>` option again, whose entries merge with the
  # shared ones.
  unitOptions =
    format:
    configGraftLib.entryOptionsModule "environment" format.optionName (
      { config, ... }:
      {
        options = {
          systemdService = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
            example = "home-assistant";
            description = ''
              The systemd service that owns {option}`target`, without
              `.service`, for an app that keeps its configuration in memory and
              rewrites the whole file. The entry is then merged only while that
              unit is stopped, where {option}`mode` says, and a change to a
              DESIRED in the store restarts the unit, through a systemd drop-in
              ({file}`<name>.service.d/zz-config-graft.conf`) the module adds.
              A missing target is left for the app to create unless
              {option}`createIfMissing` is set, and {option}`whileRunning` does
              not apply. A name NixOS does not define gets a drop-in for no
              service, and the build warns. See the module docs for what moving
              an entry into or out of `"startPath"`, `reloadIfChanged`,
              `PermissionsStartOnly` or a change of static `User=` does.
            '';
          };

          mode = lib.mkOption {
            type = lib.types.enum [
              "activation"
              "startPath"
            ];
            default = "activation";
            example = "startPath";
            description = ''
              Where an entry with {option}`systemdService` is merged. Ignored
              without {option}`systemdService`, and `"startPath"` without it
              fails the build.

              - `"activation"`: during system activation, as root, with BASE
                kept in the generation. switch-to-configuration stops a unit
                whose DESIRED changed before activation and starts it after, so
                the unit must keep `stopIfChanged` and `restartIfChanged` true
                and `reloadIfChanged` false (asserted).
                While the unit is running, on a switch that changed nothing for
                it, the entry is left alone; a boot merges it before the unit
                starts. A unit with `DynamicUser`, or a {option}`target` under
                the unit's `StateDirectory`, `RuntimeDirectory`,
                `CacheDirectory` or `LogsDirectory`, fails the build: systemd
                sets those up for the unit at its start.
              - `"startPath"`: at every start of the unit. An `ExecStartPre`,
                after the unit's own `preStart`, runs config-graft as the unit's
                user, with DESIRED from `LoadCredential` and {option}`basePath`
                as BASE, which it replaces only after a merge succeeds. A failed
                merge fails the start. A {option}`source` outside the store
                needs this mode.

              With {option}`systemdService` set and `"startPath"`,
              {option}`source` may name an absolute path outside the store,
              such as a rendered sops-nix template. The file reaches the unit as
              a credential, so one only root can read works for any unit user,
              and its BASE is kept at {option}`basePath`. A change to such a
              file restarts nothing by
              itself; have its producer restart the unit (sops-nix's
              `restartUnits`).
            '';
          };

          createIfMissing = lib.mkOption {
            type = lib.types.bool;
            default = config.systemdService == null;
            defaultText = lib.literalExpression "systemdService == null";
            description = ''
              Whether a missing or empty {option}`target` is created from
              DESIRED. When false the merge is skipped, with a log line, and the
              app creates the file: an entry with {option}`systemdService`
              merges at the next start of the unit (`"startPath"`), or at the
              next activation that finds the unit stopped (`"activation"`: a
              switch that changes the entry's DESIRED, or a boot); an entry
              without it, at the next activation. Use it for a file only the app
              may create, such as Home Assistant's {file}`.storage` files. In
              `"activation"` a file created here is created by root.
            '';
          };

          basePath = lib.mkOption {
            type = lib.types.str;
            default = "${dirOf config.target}/.${baseNameOf config.target}.config-graft-base";
            defaultText = lib.literalExpression ''"''${dirOf target}/.''${baseNameOf target}.config-graft-base"'';
            description = ''
              For an entry merged in its {option}`systemdService`'s start path
              ({option}`mode` `"startPath"`), where the last applied DESIRED is
              kept: the BASE the next start prunes against, written (mode 0600,
              as the unit's user) only after a merge succeeds. It holds what
              DESIRED held, secrets from a runtime {option}`source` included, so
              keep it beside {option}`target`, which holds them too. An entry
              merged in activation reads it as well: once the entry has left
              `"startPath"`, the next activation takes it as BASE and deletes
              it after that merge succeeds. Removing the entry leaves it there,
              to delete by hand.
            '';
          };

          unprunedSettings = lib.mkOption {
            type = config.format.type;
            default = { };
            example = {
              providers."spotify--abc" = {
                domain = "spotify";
                instance_id = "spotify--abc";
              };
            };
            description = ''
              With {option}`systemdService` set, ${format.name} data written at
              every merge but never recorded in BASE, so it is never pruned:
              dropping a key here leaves it in {option}`target` as last written.
              For keys an app cannot load a record without, such as the identity
              fields of a provider entry, which a prune of the record's other
              fields must not take with them. Dropping the whole record from both
              this and {option}`settings` leaves it holding these keys alone, so
              the app then sees it with its defaults.

              It is merged second, after {option}`settings` or
              {option}`source`, with `--no-prune` and no BASE. A key must not
              appear in both; an assertion refuses one that does in
              {option}`settings` (a runtime {option}`source` is not checked,
              and there this value wins at every start).
            '';
          };
        };
      }
    );

  systemModule = import ./lib/system.nix {
    inherit
      config
      lib
      pkgs
      utils
      ;
    defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
    baseInEtc = true;
    unitScoped = true;
    activationWiring = script: {
      config-graft-etc-static.text = ''
        _configGraftEtcStatic=""
        if [[ -e /etc/static ]]; then
          _configGraftEtcStatic=$(readlink -f /etc/static)
        fi
      '';
      etc.deps = [ "config-graft-etc-static" ];
      config-graft = {
        deps = [ "etc" ];
        text = ''${script} "$systemConfig" "$_configGraftEtcStatic"'';
      };
    };
  };
in
{
  imports = [ systemModule ] ++ map unitOptions formats;
}
