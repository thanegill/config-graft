# Examples

Each subdirectory is a self-contained flake that wires config-graft into one platform. The options they use are described in [`docs/nix-modules.md`](../docs/nix-modules.md).

- [`home-manager/flake.nix`](home-manager/flake.nix): standalone home-manager, with targets relative to `$HOME`. It shows inline `settings` (JSON, YAML and XML), a checked-in `source` file, a `managedDirectory` tree, Firefox's lz4-compressed search engines through `decode` and `encode`, and a Chromium profile that `reconciler` leaves alone while it is open. A second, aarch64-darwin configuration (`alice-darwin`) reconciles Darwin preference domains with `cfprefsdDomain`, the Dock's with an `onChangePhase` that restarts it, and an Obsidian vault's settings with a check of its own through `reconciler`.
- [`nixos/flake.nix`](nixos/flake.nix): a NixOS host, with absolute targets reconciled during system activation. One entry overrides `format` with a validating `pkgs.formats` generator, one uses `environment.managedDirectory`, and one is tied to the systemd service that owns its file (`systemdService` with `mode = "startPath"`). Two more, merged in the same service's start path, reconcile a gzipped JSON file and JSON under a comment banner through `decode` and `encode`. The last has AdGuard Home check each merge before it is written, with a `preGraft` in its `reconciler`.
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

The examples pull config-graft from `github:thanegill/config-graft`, at the revision each example's `flake.lock` pins, along with its nixpkgs and, where used, home-manager or nix-darwin; run `nix flake update` in an example's directory to move them. CI evaluates the examples against the checkout under test, not the pinned revision, so when an example starts using a new option, also run `nix flake update config-graft` there once that option is published. To try them against a local checkout instead, override the input:

```sh
nix eval ./examples/home-manager#homeConfigurations.alice.activationPackage.drvPath \
  --override-input config-graft git+file:///path/to/config-graft
```

Use `git+file:`, not `path:`: `path:` copies the whole directory into the Nix store on every run, `target/` included. `git+file:` sees only files git knows, so run `git add -N` on a new one first.
