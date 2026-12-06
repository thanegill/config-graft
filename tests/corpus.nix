# Runs tests/corpus.rs against pinned copies of the suites. They are fetched
# here, not as flake inputs, so they stay out of every consumer's flake.lock and
# `nix flake update` never moves them under the test's exact counts.
{ pkgs, package }:
package.overrideAttrs (old: {
  pname = "${old.pname}-corpus";

  CORPUS_JSON_TEST_SUITE = pkgs.fetchFromGitHub {
    owner = "nst";
    repo = "JSONTestSuite";
    rev = "1ef36fa01286573e846ac449e8683f8833c5b26a";
    hash = "sha256-s2yMgVWq2DwibAjOvLKhGDbEwXm4yke/g4mp7u565H4=";
  };
  CORPUS_TOML_TEST = pkgs.fetchFromGitHub {
    owner = "toml-lang";
    repo = "toml-test";
    rev = "ce08da1ddb075d1c7596d663c7fcba9a2ae02c5c"; # v2.2.0
    hash = "sha256-GqBH657RSIK7wyRRtSn5N3wAZSJazlvcw4wp2Zhbb9o=";
  };
  # The `data` branch as built for release v2022-01-17: one directory per case,
  # with `in.yaml`, and an `error` file when the case must not parse. Pinned by
  # its tag, since the branch itself is force-pushed on every regeneration.
  CORPUS_YAML_TEST_SUITE = pkgs.fetchFromGitHub {
    owner = "yaml";
    repo = "yaml-test-suite";
    rev = "6e6c296ae9c9d2d5c4134b4b64d01b29ac19ff6f"; # data-2022-01-17
    hash = "sha256-zXJy/dvbxkR47gWcfD4iN8mdr2gGR/L37KbcdYy3rAM=";
  };
  CORPUS_SCHEMASTORE = pkgs.fetchFromGitHub {
    owner = "SchemaStore";
    repo = "schemastore";
    rev = "6f4b7463ed4c64c3fefb32c046be5ebbe38dd8df";
    hash = "sha256-0GDdrbCVCOdmYFNOxzFw5eRj9uQaAA7oGHDkIG048fo=";
  };

  cargoTestFlags = [
    "--test"
    "corpus"
  ];
  checkFlags = [
    "--ignored"
    "--nocapture"
  ];
  postBuild = "";
  postInstall = "";
})
