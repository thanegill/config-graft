# NixOS VM test for `systemdService` entries. The apps stand in for apps that keep
# their configuration in memory: each loads its files at start and rewrites them
# whole every second and on stop, so a merge made while it runs would be lost, and
# one it did not read at start would never take effect.
#
# - `app` is Music Assistant: a DynamicUser with a StateDirectory and nixpkgs'
#   hardening for it. `secrets.json` comes from a root-only file outside the
#   store, as a sops-nix template does, so its BASE is a copy at `basePath`, and
#   its link under /nix/var/nix/gcroots holds none; every other entry's BASE is that
#   link's.
# - `hass` is Home Assistant: a static user, in a group of its own and one from
#   `SupplementaryGroups`. A hook of its `created.json` writes who config-graft and
#   the hook ran as.
# - `pkgapp` is a unit a package ships, so NixOS puts its `preStart` in an
#   `overrides.conf` drop-in, which the module's own drop-in must follow. `app`
#   and `pkgapp` each have a `preStart` that overwrites a managed file.
# - `rootapp` has no `User=`, and `legacy` sets what a merge at a start has to
#   live with: `PrivateUsers`, `PermissionsStartOnly` and `RefuseManualStop`,
#   and `reloadIfChanged`, so a switch only reloads it. It has two entries,
#   `a.json.gz`, behind `decode` and `encode`, and `b-side.json`, whose BASE
#   name has an escaped `-`, which merges after it.
#
# `rootapp` and `hass` also start with a mount, or a `Group=`, that a drop-in in
# /run gives them, since what a mount leaves a `+` step to see only systemd shows.
#
# `app` and `hass` each have an entry the app creates (`createIfMissing` off,
# the default) and one config-graft creates (`createIfMissing` on). Generations,
# switched with `switch-to-configuration test`: the default one, `same` (an
# unrelated change), `updated` (another build of config-graft and no changed
# entry), and `changed`, which drops keys from both apps' `settings`, an
# identity record marked `_keep` among them, and a key from the runtime secret's
# file. `changed` also moves hass's `leave.json` from a runtime source to a
# store one, and gives `enter.json`, until then merged in activation, its
# `systemdService`, dropping a key from each in the same switch.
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

      # `enter.json`'s `skipIfRunning`, whose name the kernel cuts to 15 bytes.
      watchedApp = pkgs.writeShellScriptBin "config-graft-watched-app" ''
        ${pkgs.coreutils}/bin/sleep infinity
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

      environment.systemPackages = [ watchedApp ];

      # A store of the VM's own, so it can collect garbage.
      virtualisation.useNixStoreImage = true;
      virtualisation.writableStore = true;

      # nixpkgs' `services.music-assistant` hardening, which the merge has to work
      # beside.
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

      systemd.services.rootapp = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.coreutils ];
        serviceConfig = {
          ExecStart = "${app} /var/lib/rootapp/settings.json";
          StateDirectory = "rootapp";
        };
      };

      systemd.services.legacy = {
        wantedBy = [ "multi-user.target" ];
        reloadIfChanged = true;
        unitConfig.RefuseManualStop = true;
        serviceConfig = {
          ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
          ExecReload = "${pkgs.coreutils}/bin/true";
          Restart = "always";
          User = "hass";
          StateDirectory = "legacy";
          PrivateUsers = true;
          PermissionsStartOnly = true;
        };
      };

      users.groups.media = { };
      users.groups.shared.members = [
        "hass"
        "app"
      ];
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
          SupplementaryGroups = [ "media" ];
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
          source = "/run/fake-sops/secrets.json";
        };

        "/var/lib/app/created.json" = {
          systemdService = "app";
          createIfMissing = true;
          settings.theme = "dark";
          reconciler = _: { postGraft = "asServiceUser id -G >/tmp/app-groups"; };
        };

        "/var/lib/hass/.storage/http" = {
          systemdService = "hass";
          settings.data = hassHttp;
        };

        "/var/lib/pkgapp/settings.json" = {
          systemdService = "pkgapp";
          settings.theme = "dark";
        };

        "/var/lib/hass/created.json" = {
          systemdService = "hass";
          createIfMissing = true;
          settings.theme = "dark";
          reconciler = _: {
            postGraft = ''
              id -nu >/tmp/hook-user
              asServiceUser id >/tmp/service-user
              asServiceUser grep -E '^(Cap|NoNewPrivs|Groups)' /proc/self/status >/tmp/service-status
              stat -c '%U %a' -- "$desired" >/tmp/copy
            '';
          };
        };

        "/var/lib/rootapp/settings.json" = {
          systemdService = "rootapp";
          createIfMissing = true;
          settings.theme = "dark";
        };

        "/var/lib/legacy/a.json.gz" = {
          systemdService = "legacy";
          createIfMissing = true;
          settings.a = 1;
          decode = "${pkgs.gzip}/bin/gzip -dc \"$in\" >\"$out\"";
          encode = "${pkgs.gzip}/bin/gzip -cn \"$in\" >\"$out\"";
        };

        "/var/lib/legacy/b-side.json" = {
          systemdService = "legacy";
          createIfMissing = true;
          mergeKeys = [ "servers=name" ];
          settings.servers = [
            {
              name = "one";
              port = 1;
            }
          ];
        };

        # `changed` moves these, dropping a key in the same switch.
        "/var/lib/hass/leave.json" = {
          systemdService = "hass";
          createIfMissing = true;
          source = "/run/fake-sops/leave.json";
        };

        "/var/lib/hass/enter.json" = {
          skipIfRunning = [ "config-graft-watched-app" ];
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
            source = lib.mkForce null;
            settings.keep = 1;
          };
          "/var/lib/hass/enter.json" = {
            systemdService = "hass";
            skipIfRunning = lib.mkForce [ ];
            settings = lib.mkForce { keep = 1; };
          };
          "/var/lib/legacy/a.json.gz".settings = lib.mkForce { b = 1; };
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
    base_root = "/nix/var/nix/gcroots/config-graft"
    http = "/var/lib/hass/.storage/http"
    leave = "/var/lib/hass/leave.json"
    enter = "/var/lib/hass/enter.json"
    hass_created = "/var/lib/hass/created.json"
    app_default = {"theme": "light", "app": {"own": 1}}
    http_data = {"server_port": 8123, "use_x_forwarded_for": True, "trusted_proxies": ["127.0.0.1"]}

    def read(path):
        return json.loads(machine.succeed(f"cat {path}"))

    def base_link(target, root=base_root):
        # The entry's BASE link: its name with `/` as `-` and `-` or a leading `.` escaped.
        parts = [part.replace("-", r"\x2d") for part in target.strip("/").split("/")]
        return f"'{root}/json/{'-'.join(parts)}'"

    def base_path(target):
        return base_link(target, "/var/lib/config-graft/base")

    def read_base(target):
        return read(f"{base_link(target)}/base")

    def owner_mode(path):
        return machine.succeed(f"stat -c '%U %a' {path}").strip()

    def invocation(unit):
        return machine.succeed(f"systemctl show -P InvocationID {unit}.service").strip()

    def wait_for_apps():
        machine.wait_for_unit("app.service")
        machine.wait_for_unit("hass.service")
        machine.wait_for_unit("pkgapp.service")
        machine.wait_for_unit("rootapp.service")
        machine.wait_for_unit("legacy.service")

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

    with subtest("a missing target is skipped, and the app creates it"):
        assert read(settings) == app_default, read(settings)
        assert read(http) == app_default, read(http)
        machine.fail(f"test -e {base_link(settings)}")
        machine.succeed("journalctl -u app.service | grep -F 'settings.json alone: it does not exist yet'")

    with subtest("createIfMissing creates a missing target as the unit's user"):
        assert read(app_created) == {"theme": "dark"}, read(app_created)
        got = owner_mode(app_created)
        assert got == f"{app_user} 600", got
        assert read_base(app_created) == {"theme": "dark"}, read_base(app_created)
        assert read(hass_created) == {"theme": "dark"}, read(hass_created)
        got = owner_mode(hass_created)
        assert got == "hass 600", got

    with subtest("config-graft has the service's user and groups and no capability, and a hook is root's"):
        assert machine.succeed("cat /tmp/hook-user").strip() == "root"
        groups = machine.succeed("cat /tmp/service-user")
        pid = machine.succeed("systemctl show -P MainPID hass.service").strip()
        status = machine.succeed("cat /tmp/service-status").splitlines()
        for name in ("(hass)", "(shared)", "(media)"):
            assert name in groups, groups
        service_groups = machine.succeed(f"grep '^Groups:' /proc/{pid}/status").split()[1:]
        merge_groups = next(line for line in status if line.startswith("Groups:")).split()[1:]
        assert set(service_groups) == set(merge_groups), (service_groups, merge_groups)
        assert "NoNewPrivs:\t1" in status, status
        capabilities = [line.split()[1] for line in status if line.startswith("Cap")]
        assert len(capabilities) == 5 and set(capabilities) == {"0000000000000000"}, status
        assert machine.succeed("cat /tmp/copy").strip() == "hass 400"
        machine.succeed("test -z \"$(ls -d /run/config-graft-* 2>/dev/null)\"")

    with subtest("a unit with no User= is merged as root, and one behind decode and encode as its user"):
        got = owner_mode("/var/lib/rootapp/settings.json")
        assert got == "root 600", got
        for target in ("a.json.gz", "b-side.json"):
            got = owner_mode(f"/var/lib/legacy/{target}")
            assert got == "hass 600", got
        got = json.loads(machine.succeed("gzip -dc /var/lib/legacy/a.json.gz"))
        assert got == {"a": 1}, got
        assert read("/var/lib/legacy/b-side.json") == {"servers": [{"name": "one", "port": 1}]}

    # Stopped first: the running app copies the old mode onto each save.
    machine.succeed("systemctl stop app.service")
    machine.succeed(f"chmod 0640 {settings}")
    machine.succeed("systemctl start app.service")
    machine.succeed("systemctl restart hass.service pkgapp.service")
    wait_for_apps()
    settle()

    with subtest("the merge runs after the unit's own preStart"):
        assert read(app_created) == {"theme": "dark"}, read(app_created)
        assert read(pkgapp_settings) == {"theme": "dark"}, read(pkgapp_settings)

    with subtest("a restart merges while the app is stopped, and the app keeps it"):
        got = read(settings)
        assert got == {
            "theme": "dark",
            "app": {"own": 1},
            "editor": {"fontSize": 14},
            "providers": {"p1": {"config": {"token": "t"}, "domain": "demo", "instance_id": "p1"}},
        }, got
        got = read(secrets)
        assert got == {"theme": "light", "app": {"own": 1}, "api": {"key": "k1", "old": "o1"}}, got
        got = read(http)
        assert got == {**app_default, "data": http_data}, got

    with subtest("BASE holds settings less the kept keys, and only a runtime source's is a private copy"):
        assert read_base(settings) == {
            "theme": "dark",
            "editor": {"fontSize": 14},
            "providers": {"p1": {"config": {"token": "t"}}},
        }, read_base(settings)
        copies = sorted(machine.succeed("find /var/lib/config-graft -type f").split())
        assert copies == sorted(base_path(target).strip("'") for target in (secrets, leave)), copies
        assert read(base_path(secrets)) == {"api": {"key": "k1", "old": "o1"}}, read(base_path(secrets))
        assert machine.succeed(f"ls {base_link(secrets)}/").split() == ["target"]
        got = owner_mode(base_path(secrets))
        assert got == "root 600", got
        machine.fail(f"runuser -u {app_user} -- cat {base_path(secrets)}")
        machine.fail(f"runuser -u hass -- cat {base_path(secrets)}")

    with subtest("units that start at once each record BASE, where any user can read it"):
        machine.succeed("systemctl stop app.service hass.service pkgapp.service")
        machine.succeed(f"rm -r {base_root}")
        machine.succeed("systemctl start app.service hass.service pkgapp.service")
        wait_for_apps()
        for target in (settings, app_created, http, pkgapp_settings):
            machine.succeed(f"runuser -u hass -- cat {base_link(target)}/base")
        links = machine.succeed(f"find {base_root} -type l").split()
        assert len(links) == 7, links
        settle()

    with subtest("a crash restart merges before the app starts again"):
        machine.succeed("systemctl stop hass.service")
        machine.succeed("mkdir -p /run/systemd/system/hass.service.d")
        machine.succeed(
            "printf '[Service]\nRestart=on-failure\n' > /run/systemd/system/hass.service.d/restart.conf"
        )
        machine.succeed("systemctl daemon-reload")
        machine.succeed("systemctl start hass.service")
        before = invocation("hass")
        machine.succeed("systemctl kill --signal=SIGKILL hass.service")
        machine.wait_until_succeeds("test $(systemctl show -P NRestarts hass.service) = 1")
        machine.wait_for_unit("hass.service")
        assert invocation("hass") != before
        merges = f"journalctl _SYSTEMD_INVOCATION_ID={invocation('hass')} | grep -c 'Reconciling managed'"
        assert machine.succeed(merges).strip() == "3"
        machine.succeed("rm -r /run/systemd/system/hass.service.d; systemctl daemon-reload")

    with subtest("a merge that fails keeps its app down, and BASE as it was"):
        base_before = machine.succeed(f"readlink {base_link(http)}")
        machine.succeed("systemctl stop hass.service")
        machine.succeed(f"cp -p {http} /tmp/http; echo 'not json' > {http}")
        machine.fail("systemctl start hass.service")
        assert machine.succeed("systemctl show -P ActiveState hass.service").strip() == "failed"
        assert machine.succeed(f"cat {http}") == "not json\n"
        assert machine.succeed(f"readlink {base_link(http)}") == base_before
        machine.succeed("test -z \"$(ls -d /run/config-graft-* 2>/dev/null)\"")
        machine.succeed(f"cat /tmp/http > {http}")
        machine.succeed("systemctl reset-failed hass.service; systemctl start hass.service")
        wait_for_apps()
        settle()

    with subtest("the target keeps its owner and mode"):
        got = owner_mode(settings)
        assert got == f"{app_user} 640", got
        got = owner_mode(http)
        assert got == "hass 600", got

    def start_with(unit, *settings):
        # Starts `unit` with `settings` in its `[Service]`: whether it started, and
        # what it logged.
        drop_in = f"/run/systemd/system/{unit}.service.d/test.conf"
        machine.succeed(f"systemctl stop {unit}.service; mkdir -p $(dirname {drop_in})")
        content = "".join(f"{setting}\n" for setting in ("[Service]", *settings))
        machine.succeed(f"printf '%s' '{content}' > {drop_in}; systemctl daemon-reload")
        machine.succeed(f"systemctl reset-failed {unit}.service || true")
        cursor = machine.succeed("journalctl -n 1 --show-cursor | sed -n 's/^-- cursor: //p'").strip()
        status, _ = machine.execute(f"systemctl start {unit}.service")
        machine.succeed(f"rm {drop_in}; systemctl daemon-reload")
        return status == 0, machine.succeed(f"journalctl -u {unit}.service -o cat --after-cursor='{cursor}'")

    with subtest("a mount that keeps the merge from recording BASE fails the start, naming the service and the path"):
        machine.succeed("systemctl restart rootapp.service")
        base_before = machine.succeed(f"readlink {base_link('/var/lib/rootapp/settings.json')} {base_link(leave)}")
        links = f"{base_root}/json"
        copies = "/var/lib/config-graft/base/json"
        hides_links = f"hides {links}, where"
        hides_copies = f"hides {copies}, where"
        machine.succeed("mkdir -p /srv/a /srv/b /srv/var")
        for unit, given, reason in (
            ("rootapp", ["TemporaryFileSystem=/nix/var"], hides_links),
            ("rootapp", ["TemporaryFileSystem=/nix/var:ro"], hides_links),
            ("rootapp", ["BindPaths=/srv/a:/srv/b\t/srv/var:/nix/var"], hides_links),
            ("rootapp", ["TemporaryFileSystem=/nix/var", "PrivatePIDs=yes"], hides_links),
            ("rootapp", [f"BindReadOnlyPaths={base_root}"], f"keeps the merge from writing in {links}"),
            ("rootapp", ["TemporaryFileSystem=/:ro", "BindReadOnlyPaths=/nix/store /etc"], "hides /proc,"),
            ("rootapp", ["TemporaryFileSystem=/run"], "systemctl cannot ask systemd for its user"),
            ("rootapp", ["BindReadOnlyPaths=/run"], "keeps the merge from writing in /run"),
            ("hass", ["TemporaryFileSystem=/var/lib", "BindPaths=/var/lib/hass"], hides_copies),
            ("hass", ["TemporaryFileSystem=%S", "BindPaths=/var/lib/hass"], hides_copies),
        ):
            started, log = start_with(unit, *given)
            assert not started, (given, log)
            assert f"at the start of {unit}: " in log and reason in log, (given, log)
            assert "Reconciling managed" not in log or unit == "hass", (given, log)
        after = machine.succeed(f"readlink {base_link('/var/lib/rootapp/settings.json')} {base_link(leave)}")
        assert after == base_before, after

    with subtest("a mount that leads elsewhere below a symlink fails the start too"):
        machine.succeed("mkdir /srv/state; mv /var/lib/config-graft /srv/state/; ln -s /srv/state/config-graft /var/lib/")
        started, log = start_with("hass")
        assert started, log
        started, log = start_with("hass", "TemporaryFileSystem=/srv/state")
        assert not started and "hides /srv/state/config-graft/base/json, where" in log, log
        machine.succeed("rm /var/lib/config-graft; mv /srv/state/config-graft /var/lib/")

    with subtest("a mount that gives the path back, or one elsewhere, is fine"):
        for unit, given in (
            ("rootapp", ["TemporaryFileSystem=/nix/var", f"BindPaths={base_root}"]),
            ("rootapp", ["TemporaryFileSystem=/run", "BindReadOnlyPaths=/run/systemd"]),
            ("rootapp", ["TemporaryFileSystem=/var/lib/config-graft", "PrivatePIDs=yes"]),
            ("hass", ["TemporaryFileSystem=/var/lib", "BindPaths=/var/lib/hass /var/lib/config-graft"]),
            ("hass", ["InaccessiblePaths=/nix/var", "ReadOnlyPaths=/nix /var/lib/config-graft"]),
        ):
            started, log = start_with(unit, *given)
            assert started and "Reconciling managed" in log, (given, log)

    with subtest("a mount over the basePath of a runtime source an entry just left fails the start"):
        # As the start of `rootapp` would leave it with a source outside the store.
        rootapp_link = base_link("/var/lib/rootapp/settings.json")
        machine.succeed("mkdir /srv/record; echo /var/lib/rootapp/settings.json > /srv/record/target")
        machine.succeed(f"ln -sfn /srv/record {rootapp_link}")
        started, log = start_with("rootapp", "TemporaryFileSystem=/var/lib/config-graft")
        assert not started and hides_copies in log, log
        started, log = start_with("rootapp")
        assert started and read_base("/var/lib/rootapp/settings.json") == {"theme": "dark"}, log

    with subtest("a directory that cannot be made is not blamed on a mount"):
        machine.succeed("mv /var/lib/config-graft /srv/kept; ln -s /srv/gone /var/lib/config-graft")
        started, log = start_with("hass")
        assert not started and "/srv/gone/base/json, where the merge records what it applied, could not be made" in log, log
        assert "a mount" not in log, log
        machine.succeed("rm /var/lib/config-graft; mv /srv/kept /var/lib/config-graft")

    with subtest("a dynamic user keeps its static groups when a mount hides it from the database"):
        machine.succeed("rm /tmp/app-groups")
        started, log = start_with(
            "app", "TemporaryFileSystem=/run", "BindReadOnlyPaths=/run/systemd /run/fake-sops"
        )
        assert started, log
        shared = machine.succeed("getent group shared | cut -d: -f3").strip()
        pid = machine.succeed("systemctl show -P MainPID app.service").strip()
        service_groups = machine.succeed(f"grep '^Groups:' /proc/{pid}/status").split()[1:]
        merge_groups = machine.succeed("cat /tmp/app-groups").split()
        assert shared in merge_groups and set(merge_groups) == set(service_groups), (merge_groups, service_groups)

    with subtest("a root service's group is its created file's"):
        machine.succeed("systemctl stop rootapp.service; rm /var/lib/rootapp/settings.json")
        started, log = start_with("rootapp", "Group=media", "SupplementaryGroups=shared")
        assert started, log
        got = machine.succeed("stat -c '%U %G %a' /var/lib/rootapp/settings.json").strip()
        assert got == "root media 600", got

    for unit in ("rootapp", "hass", "app"):
        machine.succeed(f"systemctl restart {unit}.service")
    wait_for_apps()
    settle()

    # A record of the same DESIRED leaves the link alone.
    link_before = machine.succeed(f"stat -c '%i %Y' {base_link(app_created)}")
    machine.shutdown()
    machine.start()
    wait_for_apps()
    settle()

    with subtest("BASE survives a reboot"):
        assert machine.succeed(f"stat -c '%i %Y' {base_link(app_created)}") == link_before
        assert read_base(app_created) == {"theme": "dark"}, read_base(app_created)

    with subtest("a switch that changes no setting leaves both apps alone"):
        before = {unit: invocation(unit) for unit in ("app", "hass", "pkgapp")}
        switch("same")
        assert {unit: invocation(unit) for unit in ("app", "hass", "pkgapp")} == before
        entries = machine.succeed("grep -om1 '/nix/store/[^ ]*-config-graft-entries' /run/current-system/activate").strip()
        reconcilers = machine.succeed(f"ls {entries}/*/*/bin/reconcile").split()
        targets = machine.succeed("grep -h '^target=' " + " ".join(reconcilers)).replace("'", "")
        assert targets == f"target={enter}\n", targets

    with subtest("an activation leaves an entry alone while a listed process runs"):
        link = machine.succeed(f"readlink {base_link(enter)}")
        machine.succeed(f"rm {enter}")
        machine.succeed("systemd-run --unit=watched --property=Type=exec config-graft-watched-app")
        out = switch("same")
        assert f"Skipping {enter}: config-graft-watched-app is running (skipIfRunning)" in out, out
        machine.fail(f"test -e {enter}")
        assert machine.succeed(f"readlink {base_link(enter)}") == link
        machine.succeed("systemctl stop watched.service")
        out = switch("same")
        assert "skipIfRunning" not in out, out
        assert read(enter) == {"keep": 1, "drop": 1}, read(enter)

    with subtest("a rewrite by root in an activation keeps the file's owner, group and mode"):
        machine.succeed(f"echo '{{\"keep\": 0, \"drop\": 1}}' > {enter}")
        machine.succeed(f"chown hass:media {enter} && chmod 0640 {enter}")
        switch("same")
        assert read(enter) == {"keep": 1, "drop": 1}, read(enter)
        got = machine.succeed(f"stat -c '%U %G %a' {enter}").strip()
        assert got == "hass media 640", got

    with subtest("an update of config-graft restarts nothing, and the next start runs it"):
        before = {unit: invocation(unit) for unit in ("app", "hass", "pkgapp", "rootapp", "legacy")}
        switch("updated")
        assert {unit: invocation(unit) for unit in before} == before
        programs = machine.succeed(
            "systemctl cat app.service | grep ^ExecStartPre=+ | grep -o '/etc/config-graft/start/[^\"]*'"
        ).split()
        assert len(programs) == 3, programs
        for program in programs:
            machine.succeed(
                f"nix-store --query --requisites $(readlink -f {program}) | grep config-graft-updated"
            )
        machine.succeed("systemctl restart app.service")
        wait_for_apps()
        settle()
        assert read(settings)["theme"] == "dark", read(settings)

    with subtest("a settings change restarts both apps and prunes what was dropped, but no kept key"):
        before = {unit: invocation(unit) for unit in ("app", "hass")}
        legacy_before = invocation("legacy")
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

        assert read_base(settings) == {"theme": "dark"}, read_base(settings)

    with subtest("leaving a runtime source prunes against its basePath, and removes it"):
        assert read(leave) == {"keep": 1}, read(leave)
        machine.fail(f"test -e {base_path(leave)}")
        assert read_base(leave) == {"keep": 1}, read_base(leave)

    with subtest("a unit a switch only reloads applies the change at its next start"):
        packed = "gzip -dc /var/lib/legacy/a.json.gz"
        assert invocation("legacy") == legacy_before
        assert json.loads(machine.succeed(packed)) == {"a": 1}
        machine.succeed("systemctl kill --signal=SIGKILL legacy.service")
        machine.wait_until_succeeds("test $(systemctl show -P NRestarts legacy.service) = 1")
        machine.wait_for_unit("legacy.service")
        assert json.loads(machine.succeed(packed)) == {"b": 1}

    with subtest("an entry given a systemdService prunes against the BASE activation recorded"):
        assert read(enter) == {"keep": 1}, read(enter)
        assert read_base(enter) == {"keep": 1}, read_base(enter)

    with subtest("a key dropped from a runtime source outside the store is pruned"):
        got = read(secrets)
        assert got == {"theme": "light", "app": {"own": 1}, "api": {"key": "k2"}}, got
        assert read(base_path(secrets)) == {"api": {"key": "k2"}}, read(base_path(secrets))

    with subtest("garbage collection keeps a recorded BASE, and an activation forgets an undeclared entry's"):
        paths = {}
        for name in ("recorded", "unrecorded"):
            paths[name] = machine.succeed(f"echo {name} > /tmp/{name}; nix-store --add /tmp/{name}").strip()
        probe = f"{base_root}/json/probe"
        machine.succeed(f"ln -s {paths['recorded']} {probe}")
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
