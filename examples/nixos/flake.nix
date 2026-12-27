{
  description = "config-graft NixOS example";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    config-graft = {
      url = "github:thanegill/config-graft";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { nixpkgs, config-graft, ... }:
    {
      # Build with: nixos-rebuild switch --flake .#example
      nixosConfigurations.example = nixpkgs.lib.nixosSystem {
        modules = [
          config-graft.nixosModules.default

          # --- minimal host stub so the example evaluates; replace with yours ---
          {
            nixpkgs.hostPlatform = "x86_64-linux";
            boot.loader.grub.enable = false;
            fileSystems."/" = {
              device = "/dev/disk/by-label/nixos";
              fsType = "ext4";
            };
            system.stateVersion = "24.05";
          }

          # config-graft: system files an app owns and rewrites; reconciled during
          # activation, with what each applied last as BASE. The attribute name is
          # the target's absolute path (override with `target`).

          # config-graft (1): `format`: the `pkgs.formats` generator that
          # serializes `settings` and supplies the type that validates it. Here we
          # wrap the JSON generator's type with an extra check, so `theme` must be
          # "dark" or "light"; any other value fails at build time.
          (
            { lib, pkgs, ... }:
            {
              environment.managedJson."/etc/app/config.json" = {
                format =
                  let
                    jsonFormat = pkgs.formats.json { };
                  in
                  jsonFormat
                  // {
                    type = lib.types.addCheck jsonFormat.type (
                      v:
                      !(v ? theme)
                      || builtins.elem v.theme [
                        "dark"
                        "light"
                      ]
                    );
                  };
                settings = {
                  theme = "dark";
                  editor.fontSize = 14;
                };
              };
            }
          )

          # config-graft (2): plain `settings`; comments in the live file are preserved.
          {
            environment.managedToml."/etc/app/config.toml".settings.theme = "dark";
          }

          # config-graft (3): the `directory` subcommand: reconcile a whole tree into a
          # target directory. System activation runs as root, so a store-owned
          # source applies as-is (no `noOwner` needed).
          {
            environment.managedDirectory."/etc/app/plugins".source = ./plugins;
          }

          # config-graft (4): `systemdService` ties an entry to the service that
          # owns its file, for an app that rewrites the file from memory. With
          # `mode = "startPath"` it merges in the service's start path, as its
          # dynamic user, before the app reads the file, and a change to
          # `settings` restarts the service. `sleep` stands in for the app here.
          # `createIfMissing` is off for such an entry, so the app creates the
          # file at its first start, and each later start merges into it.
          (
            { lib, pkgs, ... }:
            {
              systemd.services.example-app = {
                wantedBy = [ "multi-user.target" ];
                serviceConfig = {
                  ExecStart = "${lib.getExe' pkgs.coreutils "sleep"} infinity";
                  DynamicUser = true;
                  StateDirectory = "example-app";
                };
              };
              environment.managedJson."/var/lib/example-app/settings.json" = {
                systemdService = "example-app";
                mode = "startPath";
                settings.theme = "dark";
              };
            }
          )

          # config-graft (5): `decode` and `encode` for files config-graft can't parse
          # as they stand: a gzipped JSON file, and JSON under a comment banner, which
          # encode puts back (or a default one, on a first apply or for a file with
          # none). Both merge in (4)'s service's start path. See
          # docs/reconciler.md, "A file in a wrapper".
          (
            { lib, pkgs, ... }:
            {
              environment.managedJson."/var/lib/example-app/config.json.gz" = {
                systemdService = "example-app";
                mode = "startPath";
                settings.theme = "dark";
                decode = ''
                  ${lib.getExe pkgs.gzip} -dc "$in" >"$out"
                '';
                encode = ''
                  ${lib.getExe pkgs.gzip} -cn "$in" >"$out"
                '';
              };
              environment.managedJson."/var/lib/example-app/bannered.json" = {
                systemdService = "example-app";
                mode = "startPath";
                settings.theme = "dark";
                decode = ''
                  if [[ $(head -c 2 -- "$in") == // ]]; then
                    tail -n +2 -- "$in" >"$out"
                  else
                    cp -- "$in" "$out"
                  fi
                '';
                encode = ''
                  banner='// generated by example-app; do not edit'
                  if [[ $firstApply == 0 && $(head -c 2 -- "$original") == // ]]; then
                    banner=$(head -n 1 -- "$original")
                  fi
                  { printf '%s\n' "$banner"; cat -- "$in"; } >"$out"
                '';
              };
            }
          )

          # config-graft (6): a `reconciler` whose `preGraft` is shell that runs just
          # before the merge. AdGuard Home rewrites its AdGuardHome.yaml from its web
          # interface, so Nix sets only an upstream server, and
          # `services.adguardhome.settings` stays unset, which leaves the file to the
          # app. AdGuard Home checks each merge before it is written. See
          # docs/reconciler.md, "Examples".
          (
            { config, lib, ... }:
            {
              services.adguardhome.enable = true;
              environment.managedYaml."/var/lib/AdGuardHome/AdGuardHome.yaml" = {
                systemdService = "adguardhome";
                mode = "startPath";
                settings.dns.upstream_dns = [ "https://dns.quad9.net/dns-query" ];
                reconciler = _: {
                  preGraft = ''
                    # The merge as it will be written, in a private file that is removed when the
                    # run ends. AdGuard Home's check rewrites the file it reads, so it never gets
                    # the real one.
                    candidate=$(mktemp)
                    tempFiles+=("$candidate")
                    config-graft "$format" "$target" "$desired" "$base" "''${configGraftArgs[@]}" --stdout >"$candidate"

                    # `exit 0` skips the entry, so DNS keeps running on the old settings. `exit 1`
                    # would keep the service from starting instead.
                    if ! ${lib.getExe config.services.adguardhome.package} --check-config -c "$candidate"; then
                      warn "Leaving $target alone: AdGuard Home refuses the merged settings"
                      exit 0
                    fi
                  '';
                };
              };
            }
          )
        ];
      };
    };
}
