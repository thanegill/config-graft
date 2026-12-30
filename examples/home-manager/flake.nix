{
  description = "config-graft standalone home-manager example";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    config-graft = {
      # In a copy outside this repository, use "github:thanegill/config-graft".
      url = "path:../..";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      home-manager,
      config-graft,
      ...
    }:
    {
      # Activate with: home-manager switch --flake .#alice
      homeConfigurations."alice" = home-manager.lib.homeManagerConfiguration {
        pkgs = import nixpkgs { system = "x86_64-linux"; };

        modules = [
          config-graft.homeManagerModules.default

          # --- minimal home stub so the example evaluates; replace with yours ---
          {
            home.username = "alice";
            home.homeDirectory = "/home/alice";
            home.stateVersion = "24.05";
          }

          # config-graft (1): graft a few keys into a JSON file the app rewrites;
          # keys the app owns are preserved, keys you drop here are pruned on the
          # next switch (BASE is what the entry applied last). The attribute name
          # is the target path, relative to $HOME (override with `target`).
          {
            home.managedJson.".config/app/config.json".settings = {
              theme = "dark";
              editor.fontSize = 14;
            };
          }

          # config-graft (2): YAML; comments in the live file are preserved.
          {
            home.managedYaml.".config/tool/config.yaml".settings.plugins = [ "git" ];
          }

          # config-graft (3): XML, in the mapping `pkgs.formats.xml` writes: `@name`
          # is an attribute, `#text` the text beside attributes, and a list repeats
          # its element. Each list is a list in the merge, so the app's own folders
          # stay beside this one, and `mergeKeys` matches folders by their `id`.
          {
            home.managedXml.".local/state/syncthing/config.xml" = {
              settings.configuration = {
                gui."@enabled" = true;
                options.minHomeDiskFree = {
                  "@unit" = "%";
                  "#text" = 1;
                };
                folder = [
                  {
                    "@id" = "music";
                    "@path" = "/home/alice/Music";
                  }
                ];
              };
              mergeKeys = [ "configuration/folder=@id" ];
            };
          }

          # config-graft (4): `source`: reconcile a file built some other way
          # (checked in here, but it could be any generator, rendered template, or
          # derivation) instead of inline `settings`.
          {
            home.managedJson.".config/widget/config.json".source = ./widget.json;
          }

          # config-graft (5): the `directory` subcommand: reconcile a whole *tree* into a
          # target directory. Files the app adds under it are kept; files you drop
          # from `source` are pruned on the next switch. A store-built `source` is
          # root-owned, so `noOwner` defaults to true on this (non-root) activation.
          {
            home.managedDirectory.".config/app/plugins".source = ./plugins;
          }

          # config-graft (6): `decode` and `encode` for a file config-graft can't
          # parse as it stands. Firefox lz4-compresses its search engines; `decode`
          # unwraps the file before the merge and `encode` wraps the result
          # again. This hides a built-in engine and leaves the rest, the default
          # included (which Firefox guards with a hash), to Firefox. See
          # docs/reconciler.md, "A file in a wrapper".
          (
            { lib, pkgs, ... }:
            {
              home.managedJson.".mozilla/firefox/default/search.json.mozlz4" = {
                settings.engines = [
                  {
                    id = "bing";
                    _metaData.hidden = true;
                  }
                ];
                mergeKeys = [ "engines=id" ];
                # nixpkgs' wrapper makes Firefox run as `.firefox-wrapped`.
                skipIfRunning = [
                  "firefox"
                  ".firefox-wrapped"
                ];
                decode = ''
                  ${lib.getExe pkgs.mozlz4a} -d "$in" "$out"
                '';
                encode = ''
                  ${lib.getExe pkgs.mozlz4a} "$in" "$out"
                '';
              };
            }
          )

          # `reconciler` fills in a hook that no option has: a Chromium profile in a
          # data directory of its own is left alone while its lock says it is open.
          # See docs/reconciler.md, "Examples".
          {
            home.managedJson.".config/chromium-work/Default/Preferences" = {
              settings = {
                bookmark_bar.show_on_all_tabs = true;
                download.prompt_for_download = true;
              };
              reconciler = _: {
                postGuard = ''
                  # A link to `<host>-<pid>`, which Chromium makes in the data directory it has
                  # open and a crash leaves behind.
                  lock=$(readlink "''${target%/Default/*}/SingletonLock" || true)
                  host=''${lock%-*} pid=''${lock##*-}
                  if [[ -n $lock && $host != "$(uname -n)" ]]; then
                    warn "Leaving $target alone: Chromium on $host has the profile open"
                    exit 0
                  elif [[ -n $lock ]] && kill -0 "$pid" 2>/dev/null; then
                    warn "Leaving $target alone: Chromium has the profile open, as process $pid"
                    exit 0
                  fi
                '';
              };
            };
          }
        ];
      };

      # Activate with: home-manager switch --flake .#alice-darwin
      #
      # Darwin-only: `cfprefsdDomain` reconciles a per-user preference domain through
      # cfprefsd (defaults export -> config-graft -> defaults import) instead of
      # editing the plist file in place, so a running app's cached prefs adopt the
      # merged result. It asserts a Darwin host, so it lives in its own aarch64-darwin
      # configuration rather than the linux `alice` above.
      homeConfigurations."alice-darwin" = home-manager.lib.homeManagerConfiguration {
        pkgs = import nixpkgs { system = "aarch64-darwin"; };

        modules = [
          config-graft.homeManagerModules.default

          # --- minimal home stub so the example evaluates; replace with yours ---
          {
            home.username = "alice";
            home.homeDirectory = "/Users/alice";
            home.stateVersion = "24.05";
          }

          {
            home.managedPlist."Library/Preferences/com.example.app.plist" = {
              cfprefsdDomain = "com.example.app";
              settings = {
                ShowStatusBar = true;
                FontSize = 13;
              };
              # The import replaces the whole domain, so a write the running app
              # makes mid-switch would be lost; skip the domain while it runs.
              skipIfRunning = [ "com.example.app" ];
            };
          }

          # `reloadPhase` runs only when the merge changed something, so a switch
          # that leaves the Dock's settings alone doesn't restart it. See
          # docs/reconciler.md, "Examples".
          {
            home.managedPlist."com.apple.dock" = {
              cfprefsdDomain = "com.apple.dock";
              settings = {
                autohide = true;
                show-recents = false;
              };
              reconciler = _: { reloadPhase = "/usr/bin/killall Dock || true"; };
            };
          }

          # `reconciler` fills in a hook that no option has: an Obsidian vault that is
          # not there is left alone, where a merge would create it. On Linux
          # `skipIfRunning` takes process names, and nixpkgs' Obsidian runs as
          # `electron`. See docs/reconciler.md, "Examples".
          {
            home.managedJson."Vault/.obsidian/app.json" = {
              settings.alwaysUpdateLinks = true;
              skipIfRunning = [ "md.obsidian" ];
              reconciler = _: {
                preCheckTarget = ''
                  vault=''${target%/.obsidian/*}
                  if [[ ! -d $vault ]]; then
                    warn "Leaving $target alone: there is no vault at $vault"
                    exit 0
                  fi
                '';
              };
            };
          }

          # Some Darwin values contain bytes illegal in XML 1.0 and so cannot live in
          # an XML DESIRED at all. Per-app menu shortcuts (`NSUserKeyEquivalents`)
          # key on menu paths joined by an ESC (0x1B) byte, so they need the binary
          # DESIRED that `binary` selects, generated via libplist at build time. A
          # `cfprefsdDomain` entry gets that by default (its whole `defaults`
          # export and import is binary). A plain file target does not, so it needs
          # `binary = true` spelled out -- a build-time assertion says so rather
          # than letting the ESC bytes reach an XML DESIRED.
          # Reconciling through cfprefsd also *merges* the dict instead of clobbering
          # it like `defaults write -dict`. `esc` is the 0x1B separator; Nix source
          # can only carry it via a JSON unicode escape decoded by `builtins.fromJSON`.
          (
            let
              esc = builtins.fromJSON ''"\u001b"'';
            in
            {
              home.managedPlist."Library/Preferences/com.example.editor.plist" = {
                cfprefsdDomain = "com.example.editor";
                settings.NSUserKeyEquivalents = {
                  "${esc}Window${esc}New Window" = "@~n";
                };
              };
            }
          )
        ];
      };
    };
}
