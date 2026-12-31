{
  installShellFiles,
  lib,
  pandoc,
  rustPlatform,
  stdenv,
}:

let
  cargoPackage = (lib.importTOML ./Cargo.toml).package;
in
rustPlatform.buildRustPackage {
  pname = cargoPackage.name;
  inherit (cargoPackage) version;
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./src
      ./tests
      ./xtask
      ./docs
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  nativeBuildInputs = [
    installShellFiles
    pandoc
  ];
  # postBuild, not postInstall: cargoInstallHook deletes target/release (the
  # host artifacts) first, so the xtask would rebuild every dependency.
  postBuild = ''
    cargo run --frozen --profile release --target ${stdenv.buildPlatform.rust.rustcTargetSpec} --package xtask -- man man
    rm target/${stdenv.buildPlatform.rust.rustcTargetSpec}/release/xtask
  '';
  postInstall = ''
    installManPage man/*.1 man/*.7
  '';
  meta.mainProgram = "config-graft";
}
