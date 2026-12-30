# Examples

Each subdirectory is a self-contained flake that wires config-graft into one platform. The options they use are described in [`docs/nix-modules.md`](../docs/nix-modules.md).

- [`home-manager/flake.nix`](home-manager/flake.nix): standalone home-manager, with targets relative to `$HOME`. It shows inline `settings` (JSON, YAML and XML), a checked-in `source` file, a `managedDirectory` tree, Firefox's lz4-compressed search engines through `decode` and `encode`, and a Chromium profile that `reconciler` leaves alone while it is open. A second, aarch64-darwin configuration (`alice-darwin`) reconciles Darwin preference domains with `cfprefsdDomain`, the Dock's with a `reloadPhase` that restarts it, and an Obsidian vault's settings with a check of its own through `reconciler`.
- [`nixos/flake.nix`](nixos/flake.nix): a NixOS host, with absolute targets reconciled during system activation. One entry overrides `format` with a validating `pkgs.formats` generator, one uses `environment.managedDirectory`, and one is tied to the systemd service that owns its file (`systemdService`), so it is merged when that service starts. Two more, merged with it, reconcile a gzipped JSON file and JSON under a comment banner through `decode` and `encode`. The last has AdGuard Home check each merge before it is written, with a `preGraft` in its `reconciler`.
- [`nix-darwin/flake.nix`](nix-darwin/flake.nix): a nix-darwin host, applied in the `postActivation` phase. It edits one preference file in place and reconciles two system-wide domains through `cfprefsdDomain`, MeetingBar's with `restartIfChanged`, which quits the app before the reconcile and relaunches it after.

Each example only imports its platform's module. The modules run config-graft from this flake's own build by store path, so there is no overlay to apply and nothing to put on `PATH`.

The NixOS and nix-darwin examples include minimal host stubs (filesystem, bootloader, `stateVersion`) so they evaluate to a complete system. Replace those with your real host configuration.

## Evaluating one

Evaluate a build without applying it:

```sh
nix eval ./examples/home-manager#homeConfigurations.alice.activationPackage.drvPath
nix eval ./examples/home-manager#homeConfigurations.alice-darwin.activationPackage.drvPath
nix eval ./examples/nixos#nixosConfigurations.example.config.system.build.toplevel.drvPath
nix eval ./examples/nix-darwin#darwinConfigurations.example.config.system.build.toplevel.drvPath
```

Each example takes config-graft from the repository it sits in (`path:../..`), so it follows the checkout, and its `flake.lock` pins only its other inputs. This needs Nix 2.26 or later. An evaluation sees only files git knows, so run `git add -N` on a new one first.

To use an example outside this repository, copy its directory and change the `config-graft` URL in its `flake.nix` to `github:thanegill/config-graft`.
