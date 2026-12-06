# NixOS VM test for `unit` entries: the merge runs in the unit's start path, as its
# DynamicUser, with DESIRED from a credential and BASE beside the target. The app
# stands in for Music Assistant: it loads its files at start, keeps them in memory
# and rewrites each one whole every second and on stop, so a merge made while it
# runs would be lost, and one it did not read at start would never take effect.
#
# Generations, switched with `switch-to-configuration test`: the default one,
# `same` (an unrelated change), and `changed` (a key dropped from `settings`, the
# identity record dropped from `unprunedSettings`, and the runtime secret's file
# with a key dropped). `secrets.json` comes from a root-only file outside the store,
# as a sops-nix template is, so a generation snapshot could never prune it.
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
        save() {
          for f in settings secrets; do
            printf '%s\n' "''${mem[$f]}" > /var/lib/app/$f.json.tmp
            if [[ -e /var/lib/app/$f.json ]]; then
              chmod --reference=/var/lib/app/$f.json /var/lib/app/$f.json.tmp
            fi
            mv /var/lib/app/$f.json.tmp /var/lib/app/$f.json
          done
        }
        declare -A mem
        for f in settings secrets; do
          if [[ -s /var/lib/app/$f.json ]]; then
            mem[$f]=$(cat /var/lib/app/$f.json)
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
    in
    {
      imports = [ self.nixosModules.default ];

      system.switch.enable = true;

      systemd.services.app = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.coreutils ];
        serviceConfig = {
          DynamicUser = true;
          User = "app";
          StateDirectory = "app";
          ExecStart = app;
        };
      };

      system.activationScripts.fakeSops.text = fakeSops {
        api = {
          key = "k1";
          old = "o1";
        };
      };

      environment.managedJson."/var/lib/app/settings.json" = {
        unit = "app";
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

      environment.managedJson."/var/lib/app/secrets.json" = {
        unit = "app";
        source = "/run/fake-sops/secrets.json";
      };

      specialisation.same.configuration.environment.etc.marker.text = "same";

      specialisation.changed.configuration = {
        environment.managedJson."/var/lib/app/settings.json" = {
          settings = lib.mkForce { theme = "dark"; };
          unprunedSettings = lib.mkForce { };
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
    settings_base = "/var/lib/app/.settings.json.config-graft-base"
    secrets_base = "/var/lib/app/.secrets.json.config-graft-base"

    def read(path):
        return json.loads(machine.succeed(f"cat {path}"))

    def invocation():
        return machine.succeed("systemctl show -P InvocationID app.service").strip()

    def switch(name):
        machine.succeed(f"/run/booted-system/specialisation/{name}/bin/switch-to-configuration test")
        machine.wait_for_unit("app.service")

    def settle():
        # Long enough for the app to rewrite its files from memory a few times.
        machine.sleep(3)

    machine.wait_for_unit("app.service")
    settle()

    with subtest("a missing target is skipped, and the app creates it"):
        assert read(settings) == {"theme": "light", "app": {"own": 1}}, read(settings)
        machine.fail(f"test -e {settings_base}")
        machine.succeed("journalctl -u app.service | grep -F 'settings.json does not exist yet'")

    machine.succeed(f"chmod 0640 {settings}")
    machine.succeed("systemctl restart app.service")
    machine.wait_for_unit("app.service")
    settle()

    with subtest("the merge ran while the app was stopped, and the app kept it"):
        got = read(settings)
        assert got == {
            "theme": "dark",
            "app": {"own": 1},
            "editor": {"fontSize": 14},
            "providers": {"p1": {"config": {"token": "t"}, "domain": "demo", "instance_id": "p1"}},
        }, got
        got = read(secrets)
        assert got == {"theme": "light", "app": {"own": 1}, "api": {"key": "k1", "old": "o1"}}, got

    with subtest("BASE holds settings, not unprunedSettings, and is private to the app"):
        assert read(settings_base) == {
            "theme": "dark",
            "editor": {"fontSize": 14},
            "providers": {"p1": {"config": {"token": "t"}}},
        }, read(settings_base)
        assert read(secrets_base) == {"api": {"key": "k1", "old": "o1"}}, read(secrets_base)
        assert machine.succeed(f"stat -c %a {settings_base}").strip() == "600"

    with subtest("the target keeps its owner and mode"):
        owner = machine.succeed("stat -L -c %U /var/lib/app").strip()
        assert owner != "root", owner
        assert machine.succeed(f"stat -c '%U %a' {settings}").strip() == f"{owner} 640"
        assert machine.succeed(f"stat -c %U {settings_base}").strip() == owner

    with subtest("a switch that changes no setting leaves the running app alone"):
        before = invocation()
        machine.fail("grep -q config-graft-activation /run/booted-system/activate")
        switch("same")
        assert invocation() == before

    with subtest("a settings change restarts the app and prunes what was dropped"):
        before = invocation()
        switch("changed")
        settle()
        assert invocation() != before
        got = read(settings)
        assert got == {
            "theme": "dark",
            "app": {"own": 1},
            "providers": {"p1": {"domain": "demo", "instance_id": "p1"}},
        }, got

    with subtest("a key dropped from a runtime source outside the store is pruned"):
        got = read(secrets)
        assert got == {"theme": "light", "app": {"own": 1}, "api": {"key": "k2"}}, got
        assert read(secrets_base) == {"api": {"key": "k2"}}, read(secrets_base)
  '';
}
