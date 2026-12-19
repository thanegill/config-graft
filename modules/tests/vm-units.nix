# NixOS VM test for `systemdService` entries, in both modes. The apps stand in
# for apps that keep their configuration in memory: each loads its files at start
# and rewrites them whole every second and on stop, so a merge made while it runs
# would be lost, and one it did not read at start would never take effect.
#
# - `app` is Music Assistant: a DynamicUser with a StateDirectory and nixpkgs'
#   hardening for it, so its entries are merged in its start path, as its user.
#   `secrets.json` comes from a root-only file outside the store, as a sops-nix
#   template does, so a BASE kept in the generation could never prune it.
# - `hass` is Home Assistant: a static user, so its entries are merged during
#   activation, while switch-to-configuration (or a boot) has it stopped,
#   except `leave.json` and `enter-path.json`, which `changed` moves across the
#   start path.
# - `pkgapp` is a unit a package ships, so NixOS puts its `preStart` in an
#   `overrides.conf` drop-in, which the module's own drop-in must follow. `app`
#   and `pkgapp` each have a `preStart` that overwrites a managed file.
#
# `app` and `hass` each have an entry the app creates (`createIfMissing` off,
# the default) and one config-graft creates (`createIfMissing` on). Generations,
# switched with `switch-to-configuration test`: the default one, `same` (an
# unrelated change), and `changed`, which drops a key from both apps' `settings`
# and the identity record from `unprunedSettings`, and a key from the runtime
# secret's file. `changed` also moves hass's `leave.json` out of the start path
# and `enter-path.json` into it, dropping a key from each in the same switch.
{ self }:
{
  name = "config-graft-unit";

  nodes.machine =
    { lib, pkgs, ... }:
    let
      secretFile = content: pkgs.writeText "secrets.json" (builtins.toJSON content);

      fakeSops = content: ''
        install -d -m 0700 /run/fake-sops
        install -m 0400 ${secretFile content} /run/fake-sops/secrets.json
      '';

      app = pkgs.writeShellScript "app" ''
        files=("$@")
        declare -A mem
        save() {
          for f in "''${files[@]}"; do
            printf '%s\n' "''${mem[$f]}" > "$f.tmp"
            if [[ -e $f ]]; then
              chmod --reference="$f" "$f.tmp"
            fi
            mv "$f.tmp" "$f"
          done
        }
        for f in "''${files[@]}"; do
          mkdir -p "$(dirname "$f")"
          if [[ -s $f ]]; then
            mem[$f]=$(cat "$f")
          else
            mem[$f]='{"theme": "light", "app": {"own": 1}}'
          fi
        done
        trap 'save; exit 0' TERM
        save
        while true; do
          sleep 1 &
          wait $!
          save
        done
      '';

      # Overwrites `file` once it exists. The merge runs after the unit's own
      # `preStart`, so the app must still start with the merged value.
      overwriteOnStart = file: ''
        if [[ -e ${file} ]]; then
          printf '%s\n' '{"theme": "prestart"}' > ${file}
        fi
      '';

      # A unit a package ships, so NixOS puts this configuration's additions,
      # `preStart` included, in `overrides.conf` beside the module's drop-in.
      pkgappUnit = pkgs.writeTextDir "etc/systemd/system/pkgapp.service" ''
        [Unit]
        Description=config-graft test app shipped by a package

        [Service]
        DynamicUser=yes
        StateDirectory=pkgapp
        ExecStart=${app} /var/lib/pkgapp/settings.json
      '';

      hassHttp = {
        server_port = 8123;
        use_x_forwarded_for = true;
        trusted_proxies = [ "127.0.0.1" ];
      };
    in
    {
      imports = [ self.nixosModules.default ];

      system.switch.enable = true;

      # nixpkgs' `services.music-assistant` hardening, so config-graft, bash and
      # coreutils are shown to run under its system-call filter.
      systemd.services.app = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.coreutils ];
        preStart = overwriteOnStart "/var/lib/app/created.json";
        serviceConfig = {
          ExecStart = "${app} /var/lib/app/settings.json /var/lib/app/secrets.json /var/lib/app/created.json";
          DynamicUser = true;
          User = "app";
          StateDirectory = "app";
          AmbientCapabilities = "";
          CapabilityBoundingSet = [ "" ];
          DevicePolicy = "closed";
          LockPersonality = true;
          MemoryDenyWriteExecute = false;
          ProcSubset = "pid";
          ProtectClock = true;
          ProtectControlGroups = true;
          ProtectHome = true;
          ProtectHostname = true;
          ProtectKernelLogs = true;
          ProtectKernelModules = true;
          ProtectKernelTunables = true;
          ProtectProc = "invisible";
          RestrictAddressFamilies = [
            "AF_INET"
            "AF_INET6"
            "AF_NETLINK"
          ];
          RestrictNamespaces = true;
          RestrictRealtime = true;
          SystemCallArchitectures = "native";
          SystemCallFilter = [
            "@system-service"
            "~@privileged @resources"
            "mbind"
          ];
          RestrictSUIDSGID = true;
          UMask = "0077";
        };
      };

      systemd.packages = [ pkgappUnit ];
      systemd.services.pkgapp = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.coreutils ];
        preStart = overwriteOnStart "/var/lib/pkgapp/settings.json";
      };

      users.users.hass = {
        isSystemUser = true;
        group = "hass";
        home = "/var/lib/hass";
        createHome = true;
      };
      users.groups.hass = { };

      systemd.services.hass = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.coreutils ];
        serviceConfig = {
          ExecStart = "${app} /var/lib/hass/.storage/http";
          User = "hass";
          Group = "hass";
          ProtectSystem = "strict";
          ReadWritePaths = [ "/var/lib/hass" ];
          SystemCallFilter = [
            "@system-service"
            "~@privileged"
          ];
          UMask = "0077";
        };
      };

      system.activationScripts.fakeSops.text = fakeSops {
        api = {
          key = "k1";
          old = "o1";
        };
      };

      environment.managedJson = {
        "/var/lib/app/settings.json" = {
          systemdService = "app";
          mode = "startPath";
          settings = {
            theme = "dark";
            editor.fontSize = 14;
            providers.p1.config.token = "t";
          };
          unprunedSettings.providers.p1 = {
            domain = "demo";
            instance_id = "p1";
          };
        };

        "/var/lib/app/secrets.json" = {
          systemdService = "app";
          mode = "startPath";
          source = "/run/fake-sops/secrets.json";
        };

        "/var/lib/app/created.json" = {
          systemdService = "app";
          mode = "startPath";
          createIfMissing = true;
          settings.theme = "dark";
        };

        "/var/lib/hass/.storage/http" = {
          systemdService = "hass";
          settings.data = hassHttp;
        };

        "/var/lib/pkgapp/settings.json" = {
          systemdService = "pkgapp";
          mode = "startPath";
          settings.theme = "dark";
        };

        "/var/lib/hass/created.json" = {
          systemdService = "hass";
          createIfMissing = true;
          settings.theme = "dark";
        };

        # `changed` moves these across the start path, dropping a key in the
        # same switch.
        "/var/lib/hass/leave.json" = {
          systemdService = "hass";
          mode = "startPath";
          createIfMissing = true;
          settings = {
            keep = 1;
            drop = 1;
          };
        };

        "/var/lib/hass/enter-path.json" = {
          systemdService = "hass";
          createIfMissing = true;
          settings = {
            keep = 1;
            drop = 1;
          };
        };
      };

      specialisation.same.configuration.environment.etc.marker.text = "same";

      specialisation.changed.configuration = {
        environment.managedJson = {
          "/var/lib/app/settings.json" = {
            settings = lib.mkForce { theme = "dark"; };
            unprunedSettings = lib.mkForce { };
          };
          "/var/lib/hass/.storage/http".settings = lib.mkForce {
            data = removeAttrs hassHttp [ "use_x_forwarded_for" ];
          };
          "/var/lib/hass/leave.json" = {
            mode = lib.mkForce "activation";
            settings = lib.mkForce { keep = 1; };
          };
          "/var/lib/hass/enter-path.json" = {
            mode = "startPath";
            settings = lib.mkForce { keep = 1; };
          };
        };
        system.activationScripts.fakeSops.text = lib.mkForce (fakeSops {
          api.key = "k2";
        });
      };
    };

  testScript = ''
    import json

    settings = "/var/lib/app/settings.json"
    secrets = "/var/lib/app/secrets.json"
    app_created = "/var/lib/app/created.json"
    pkgapp_settings = "/var/lib/pkgapp/settings.json"
    settings_base = "/var/lib/app/.settings.json.config-graft-base"
    secrets_base = "/var/lib/app/.secrets.json.config-graft-base"
    http = "/var/lib/hass/.storage/http"
    leave = "/var/lib/hass/leave.json"
    leave_base = "/var/lib/hass/.leave.json.config-graft-base"
    enter = "/var/lib/hass/enter-path.json"
    enter_base = "/var/lib/hass/.enter-path.json.config-graft-base"
    hass_created = "/var/lib/hass/created.json"
    app_default = {"theme": "light", "app": {"own": 1}}
    http_data = {"server_port": 8123, "use_x_forwarded_for": True, "trusted_proxies": ["127.0.0.1"]}

    def read(path):
        return json.loads(machine.succeed(f"cat {path}"))

    def owner_mode(path):
        return machine.succeed(f"stat -c '%U %a' {path}").strip()

    def invocation(unit):
        return machine.succeed(f"systemctl show -P InvocationID {unit}.service").strip()

    def wait_for_apps():
        machine.wait_for_unit("app.service")
        machine.wait_for_unit("hass.service")
        machine.wait_for_unit("pkgapp.service")

    def switch(name):
        out = machine.succeed(f"/run/booted-system/specialisation/{name}/bin/switch-to-configuration test 2>&1")
        wait_for_apps()
        return out

    def settle():
        # Long enough for the apps to rewrite their files from memory a few times.
        machine.sleep(3)

    wait_for_apps()
    settle()
    app_user = machine.succeed("stat -L -c %U /var/lib/app").strip()
    assert app_user != "root", app_user

    with subtest("systemd loads the entries' drop-ins, after a package unit's overrides"):
        for unit in ("app", "hass", "pkgapp"):
            paths = machine.succeed(f"systemctl show -P DropInPaths {unit}.service").split()
            # systemd reports the resolved unit directory, a store path.
            assert any(f"/{unit}.service.d/zz-config-graft-" in path for path in paths), paths
        paths = machine.succeed("systemctl show -P DropInPaths pkgapp.service").split()
        assert "/zz-config-graft-" in paths[-1], paths
        assert any(path.endswith("/overrides.conf") for path in paths), paths

    with subtest("start path: a missing target is skipped, and the app creates it"):
        assert read(settings) == app_default, read(settings)
        machine.fail(f"test -e {settings_base}")
        machine.succeed("journalctl -u app.service | grep -F 'settings.json alone: it does not exist yet'")

    with subtest("start path: createIfMissing creates a missing target as the unit's user"):
        assert read(app_created) == {"theme": "dark"}, read(app_created)
        got = owner_mode(app_created)
        assert got == f"{app_user} 600", got

    with subtest("activation: a missing target is skipped, and the app creates it"):
        assert read(http) == app_default, read(http)
        got = owner_mode(http)
        assert got == "hass 600", got

    with subtest("activation: createIfMissing creates a missing target"):
        assert read(hass_created) == {"theme": "dark"}, read(hass_created)
        got = owner_mode(hass_created)
        assert got == "root 644", got

    # Stopped first: the running app copies the old mode onto each save.
    machine.succeed("systemctl stop app.service")
    machine.succeed(f"chmod 0640 {settings}")
    machine.succeed("systemctl start app.service")
    machine.succeed("systemctl restart hass.service pkgapp.service")
    wait_for_apps()
    settle()

    with subtest("start path: the merge runs after the unit's own preStart"):
        assert read(app_created) == {"theme": "dark"}, read(app_created)
        assert read(pkgapp_settings) == {"theme": "dark"}, read(pkgapp_settings)

    with subtest("start path: a restart merges while the app is stopped, and the app keeps it"):
        got = read(settings)
        assert got == {
            "theme": "dark",
            "app": {"own": 1},
            "editor": {"fontSize": 14},
            "providers": {"p1": {"config": {"token": "t"}, "domain": "demo", "instance_id": "p1"}},
        }, got
        got = read(secrets)
        assert got == {"theme": "light", "app": {"own": 1}, "api": {"key": "k1", "old": "o1"}}, got

    with subtest("start path: BASE holds settings, not unprunedSettings, and is private to the app"):
        assert read(settings_base) == {
            "theme": "dark",
            "editor": {"fontSize": 14},
            "providers": {"p1": {"config": {"token": "t"}}},
        }, read(settings_base)
        assert read(secrets_base) == {"api": {"key": "k1", "old": "o1"}}, read(secrets_base)
        got = owner_mode(settings_base)
        assert got == f"{app_user} 600", got

    with subtest("start path: the target keeps its owner and mode"):
        got = owner_mode(settings)
        assert got == f"{app_user} 640", got

    with subtest("activation: a restart alone does not merge"):
        assert read(http) == app_default, read(http)

    machine.shutdown()
    machine.start()
    wait_for_apps()
    settle()

    with subtest("activation: a boot merges before the app starts, and the app keeps it"):
        got = read(http)
        assert got == {**app_default, "data": http_data}, got
        got = owner_mode(http)
        assert got == "hass 600", got

    with subtest("a switch that changes no setting leaves both apps alone"):
        before = {unit: invocation(unit) for unit in ("app", "hass", "pkgapp")}
        out = switch("same")
        assert f"Leaving {http} alone: hass is running" in out, out
        assert {unit: invocation(unit) for unit in ("app", "hass", "pkgapp")} == before
        script = machine.succeed("grep -o '/nix/store/[^ ]*-config-graft-activation' /run/current-system/activate").strip()
        reconcilers = machine.succeed(f"grep -o '/nix/store/[^ ]*/bin/reconcile' {script}").split()
        targets = machine.succeed("grep -h '^target=' " + " ".join(reconcilers)).replace("'", "")
        assert f"target={http}\n" in targets, targets
        assert "target=/var/lib/app/" not in targets, targets

    with subtest("a settings change restarts both apps and prunes what was dropped"):
        before = {unit: invocation(unit) for unit in ("app", "hass")}
        switch("changed")
        settle()
        for unit in ("app", "hass"):
            assert invocation(unit) != before[unit], unit
        got = read(settings)
        assert got == {
            "theme": "dark",
            "app": {"own": 1},
            "providers": {"p1": {"domain": "demo", "instance_id": "p1"}},
        }, got
        got = read(http)
        assert got == {**app_default, "data": {"server_port": 8123, "trusted_proxies": ["127.0.0.1"]}}, got

    with subtest("leaving the start path prunes against its leftover basePath, then deletes it"):
        assert read(leave) == {"keep": 1}, read(leave)
        machine.fail(f"test -e {leave_base}")

    with subtest("entering the start path prunes against the BASE kept in the previous generation"):
        assert read(enter) == {"keep": 1}, read(enter)
        assert read(enter_base) == {"keep": 1}, read(enter_base)
        machine.succeed("journalctl -u hass.service | grep -F 'enter-path.json has no BASE yet'")

    with subtest("start path: a key dropped from a runtime source outside the store is pruned"):
        got = read(secrets)
        assert got == {"theme": "light", "app": {"own": 1}, "api": {"key": "k2"}}, got
        assert read(secrets_base) == {"api": {"key": "k2"}}, read(secrets_base)
  '';
}
