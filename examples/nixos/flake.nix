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
          # activation with the previous generation as BASE. The attribute name is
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

          # config-graft (5): `preGraft` and `postGraft` for files config-graft
          # can't parse as they stand: a gzipped JSON file, and JSON under a
          # comment banner, which postGraft puts back (or a default one, for a
          # file with none). Both merge in (4)'s service's start path. See
          # docs/nix-modules.md, "A file in a wrapper".
          (
            { pkgs, ... }:
            {
              environment.managedJson."/var/lib/example-app/config.json.gz" = {
                systemdService = "example-app";
                mode = "startPath";
                settings.theme = "dark";
                preGraft = ''${pkgs.gzip}/bin/gzip -dc "$original" > "$decoded"'';
                postGraft = ''${pkgs.gzip}/bin/gzip -cn "$decoded" > "$out"'';
              };
              environment.managedJson."/var/lib/example-app/bannered.json" = {
                systemdService = "example-app";
                mode = "startPath";
                settings.theme = "dark";
                preGraft = ''
                  text=$(cat -- "$original")
                  if [[ $text == //* ]]; then text=''${text#*$'\n'}; fi
                  printf '%s' "$text" > "$decoded"
                '';
                postGraft = ''
                  banner=$'// generated by example-app; do not edit\n'
                  text=$(cat -- "$original")
                  if [[ $text == //* ]]; then banner=''${text%%$'\n'*}$'\n'; fi
                  { printf '%s' "$banner"; cat -- "$decoded"; } > "$out"
                '';
              };
            }
          )

          # config-graft (6): `postGenerate` edits DESIRED at build time, for a
          # value the `pkgs.formats` generator can't write: TOML has datetimes and
          # Nix has none, so the generator quotes one, and this unquotes it.
          (
            { pkgs, ... }:
            {
              environment.managedToml."/etc/example-app/backup.toml" = {
                settings.window.start = "2026-01-01T02:00:00Z";
                postGenerate = ''
                  ${pkgs.gnused}/bin/sed -i '/^\[window\]$/,/^\[/ s/^start = "\(.*\)"$/start = \1/' "$out"
                '';
              };
            }
          )
        ];
      };
    };
}
