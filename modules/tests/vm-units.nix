# NixOS VM test for `systemdService` entries, in both modes. The apps stand in
# for apps that keep their configuration in memory: each loads its files at start
# and rewrites them whole every second and on stop, so a merge made while it runs
# would be lost, and one it did not read at start would never take effect.
#
# - `app` is Music Assistant: a DynamicUser with a StateDirectory and nixpkgs'
#   hardening for it, so its entries are merged in its start path, as its user.
#   `secrets.json` comes from a root-only file outside the store, as a sops-nix
#   template does, so its BASE is a copy at `basePath`; every other entry's is a
#   link under /nix/var/nix/gcroots.
# - `hass` is Home Assistant: a static user, so its entries are merged during
#   activation, while switch-to-configuration (or a boot) has it stopped,
#   except `leave.json` and `enter-path.json`, which `changed` moves across the
#   start path.
# - `hub` has only an entry merged during activation, so no update of
#   config-graft restarts it.
# - `pkgapp` is a unit a package ships, so NixOS puts its `preStart` in an
#   `overrides.conf` drop-in, which the module's own drop-in must follow. `app`
#   and `pkgapp` each have a `preStart` that overwrites a managed file.
#
# `app` and `hass` each have an entry the app creates (`createIfMissing` off,
# the default) and one config-graft creates (`createIfMissing` on). Generations,
# switched with `switch-to-configuration test`: the default one, `same` (an
# unrelated change), `updated` (another build of config-graft and no changed
# entry), and `changed`, which drops keys from both apps' `settings`,
# an identity record marked `_keep` among them, and a key from the runtime
# secret's file. `changed` also moves hass's `leave.json` from a runtime source in
# the start path to a store one in activation, and `enter-path.json` into the
# start path, dropping a key from each in the same switch.
{ self }:
{
  name = "config-graft-unit";

  nodes.machine =
    { lib, pkgs, ... }:
    let
      # Root-only files outside the store, by name.
      fakeSops =
        files:
        ''
          install -d -m 0700 /run/fake-sops
        ''
        + lib.concatStrings (
          lib.mapAttrsToList (name: content: ''
            install -m 0400 ${pkgs.writeText name (builtins.toJSON content)} /run/fake-sops/${name}
          '') files
        );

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
        trap 'trap "" TERM; save; exit 0' TERM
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

      # A store of the VM's own, so it can collect garbage.
      virtualisation.useNixStoreImage = true;
      virtualisation.writableStore = true;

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

      systemd.services.hub = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.coreutils ];
        serviceConfig = {
          ExecStart = "${app} /var/lib/hass/hub.json";
          User = "hass";
          Group = "hass";
        };
      };

      system.activationScripts.fakeSops.text = fakeSops {
        "secrets.json".api = {
          key = "k1";
          old = "o1";
        };
        "leave.json" = {
          keep = 1;
          drop = 1;
        };
      };

      environment.managedJson = {
        "/var/lib/app/settings.json" = {
          systemdService = "app";
          mode = "startPath";
          settings = {
            theme = "dark";
            editor.fontSize = 14;
            providers.p1 = {
              config.token = "t";
              domain = {
                _keep = true;
                value = "demo";
              };
              instance_id = {
                _keep = true;
                value = "p1";
              };
            };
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

        "/var/lib/hass/hub.json" = {
          systemdService = "hub";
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
          source = "/run/fake-sops/leave.json";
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

      specialisation.updated.configuration.environment.managed.package = lib.mkForce (
        pkgs.symlinkJoin {
          name = "config-graft-updated";
          paths = [ self.packages.${pkgs.stdenv.hostPlatform.system}.default ];
        }
      );

      specialisation.changed.configuration = {
        environment.managedJson = {
          "/var/lib/app/settings.json".settings = lib.mkForce { theme = "dark"; };
          "/var/lib/hass/.storage/http".settings = lib.mkForce {
            data = removeAttrs hassHttp [ "use_x_forwarded_for" ];
          };
          "/var/lib/hass/leave.json" = {
            mode = lib.mkForce "activation";
            source = lib.mkForce null;
            settings.keep = 1;
          };
          "/var/lib/hass/enter-path.json" = {
            mode = "startPath";
            settings = lib.mkForce { keep = 1; };
          };
        };
        system.activationScripts.fakeSops.text = lib.mkForce (fakeSops {
          "secrets.json".api.key = "k2";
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
    base_root = "/nix/var/nix/gcroots/config-graft"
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

    def base_link(target):
        # The entry's BASE link: its name with `/` as `-` and `-` or a leading `.` escaped.
        parts = [part.replace("-", r"\x2d") for part in target.strip("/").split("/")]
        return f"'{base_root}/json/{'-'.join(parts)}'"

    def read_base(target):
        return read(f"{base_link(target)}/base")

    def owner_mode(path):
        return machine.succeed(f"stat -c '%U %a' {path}").strip()

    def invocation(unit):
        return machine.succeed(f"systemctl show -P InvocationID {unit}.service").strip()

    def wait_for_apps():
        machine.wait_for_unit("app.service")
        machine.wait_for_unit("hass.service")
        machine.wait_for_unit("hub.service")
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
        machine.fail(f"test -e {base_link(settings)}")
        machine.succeed("journalctl -u app.service | grep -F 'settings.json alone: it does not exist yet'")

    with subtest("start path: createIfMissing creates a missing target as the unit's user"):
        assert read(app_created) == {"theme": "dark"}, read(app_created)
        got = owner_mode(app_created)
        assert got == f"{app_user} 600", got
        assert read_base(app_created) == {"theme": "dark"}, read_base(app_created)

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

    with subtest("start path: BASE holds settings less the kept keys, and only a runtime source's is a private copy"):
        assert read_base(settings) == {
            "theme": "dark",
            "editor": {"fontSize": 14},
            "providers": {"p1": {"config": {"token": "t"}}},
        }, read_base(settings)
        machine.fail(f"test -e {settings_base}")
        machine.fail(f"test -e {settings_base}.applied")
        assert read(secrets_base) == {"api": {"key": "k1", "old": "o1"}}, read(secrets_base)
        machine.fail(f"test -e {base_link(secrets)}")
        got = owner_mode(secrets_base)
        assert got == f"{app_user} 600", got

    with subtest("units that start at once each record BASE, where any user can read it"):
        machine.succeed("systemctl stop app.service hass.service pkgapp.service")
        machine.succeed(f"rm -r {base_root}")
        machine.succeed("systemctl start app.service hass.service pkgapp.service")
        wait_for_apps()
        for target in (settings, app_created, pkgapp_settings):
            machine.succeed(f"runuser -u hass -- cat {base_link(target)}/base")
        links = machine.succeed(f"find {base_root} -type l").split()
        assert len(links) == 3, links
        settle()

    with subtest("start path: the target keeps its owner and mode"):
        got = owner_mode(settings)
        assert got == f"{app_user} 640", got

    with subtest("activation: a restart alone does not merge"):
        assert read(http) == app_default, read(http)

    # A record of the same DESIRED leaves the link alone.
    link_before = machine.succeed(f"stat -c '%i %Y' {base_link(app_created)}")
    machine.shutdown()
    machine.start()
    wait_for_apps()
    settle()

    with subtest("BASE survives a reboot"):
        assert machine.succeed(f"stat -c '%i %Y' {base_link(app_created)}") == link_before
        assert read_base(app_created) == {"theme": "dark"}, read_base(app_created)

    with subtest("activation: a boot merges before the app starts, and the app keeps it"):
        assert read_base(http) == {"data": http_data}, read_base(http)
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

    with subtest("an update of config-graft restarts only the units whose start path runs it"):
        before = {unit: invocation(unit) for unit in ("app", "hub", "pkgapp")}
        out = switch("updated")
        script = machine.succeed("grep -o '/nix/store/[^ ]*-config-graft-activation' /run/current-system/activate").strip()
        machine.succeed(f"nix-store --query --requisites {script} | grep config-graft-updated")
        for unit in ("app", "pkgapp"):
            assert invocation(unit) != before[unit], unit
        assert invocation("hub") == before["hub"]
        assert "Leaving /var/lib/hass/hub.json alone: hub is running" in out, out

    with subtest("a settings change restarts both apps and prunes what was dropped, but no kept key"):
        before = {unit: invocation(unit) for unit in ("app", "hass")}
        # As a runtime source this entry once had leaves its BASE, with no link.
        leftover = json.dumps(read_base(settings))
        machine.succeed(f"echo '{leftover}' > {settings_base}")
        machine.succeed(f"chown --reference={settings} {settings_base} && rm {base_link(settings)}")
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

    with subtest("start path: the step after the merge deletes a leftover basePath"):
        machine.fail(f"test -e {settings_base}")
        assert read_base(settings) == {"theme": "dark"}, read_base(settings)

    with subtest("leaving the start path prunes against its leftover basePath, then deletes it"):
        assert read(leave) == {"keep": 1}, read(leave)
        machine.fail(f"test -e {leave_base}")
        assert read_base(leave) == {"keep": 1}, read_base(leave)

    with subtest("entering the start path prunes against the BASE activation recorded"):
        assert read(enter) == {"keep": 1}, read(enter)
        assert read_base(enter) == {"keep": 1}, read_base(enter)
        machine.fail(f"test -e {enter_base}")

    with subtest("start path: a key dropped from a runtime source outside the store is pruned"):
        got = read(secrets)
        assert got == {"theme": "light", "app": {"own": 1}, "api": {"key": "k2"}}, got
        assert read(secrets_base) == {"api": {"key": "k2"}}, read(secrets_base)

    with subtest("garbage collection keeps a recorded BASE, and an activation forgets an undeclared entry's"):
        recorder = machine.succeed(
            "systemctl cat app.service | grep -o '/nix/store/[^ \"]*/bin/config-graft-base' | head -n 1"
        ).strip()
        paths = {}
        for name in ("recorded", "unrecorded"):
            paths[name] = machine.succeed(f"echo {name} > /tmp/{name}; nix-store --add /tmp/{name}").strip()
        probe = f"{base_root}/json/probe"
        machine.succeed(f"{recorder} record --link {probe} --base {paths['recorded']}")
        machine.succeed("nix-store --gc")
        machine.succeed(f"test -e {paths['recorded']}")
        machine.fail(f"test -e {paths['unrecorded']}")
        roots = machine.succeed("nix-store --gc --print-roots")
        # Nix versions differ in whether they quote a root, and so escape a `\`.
        for target in (settings, http):
            assert base_link(target).strip("'") in roots, roots
        switch("changed")
        machine.fail(f"test -L {probe}")
        assert read_base(settings) == {"theme": "dark"}, read_base(settings)
  '';
}
