# Runs tests/corpus.rs, and the unit tests that need a corpus, against pinned
# copies of the suites. They are fetched here, not as flake inputs, so they stay
# out of every consumer's flake.lock and `nix flake update` never moves them
# under the tests' exact counts.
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
  # The W3C XML Conformance Test Suite, release 2013-09-23 (the latest; W3C test
  # suite licence, with Sun, OASIS, IBM and others' tests): an `xmlconf.xml`
  # catalog whose sub-catalogs give each test's TYPE (valid, invalid, not-wf,
  # error) and file.
  CORPUS_XML_CONFORMANCE = pkgs.fetchzip {
    url = "https://www.w3.org/XML/Test/xmlts20130923.tar.gz";
    hash = "sha256-ryzoKs0z5s0wPqAljrJ2uJtLnR8XitmpYZ6evLajDYo=";
  };
  # Real XML config, read as test data only: Syncthing's config test fixtures
  # (MPL-2.0), Tomcat's shipped `conf/` (Apache-2.0), Maven's default
  # `settings.xml` and `toolchains.xml` (Apache-2.0) and fontconfig's `conf.d`
  # (MIT-style).
  CORPUS_XML_SYNCTHING = pkgs.fetchFromGitHub {
    owner = "syncthing";
    repo = "syncthing";
    rev = "4c7658921531133bfcb7f73679bf4263555d5332"; # main, 2026-12-08
    sparseCheckout = [ "lib/config/testdata" ];
    hash = "sha256-TaChPI/gN3K0yH8NwcWvdYWBOJ3RNS3PyfABkL8hIiU=";
  };
  CORPUS_XML_TOMCAT = pkgs.fetchFromGitHub {
    owner = "apache";
    repo = "tomcat";
    rev = "a1b52708215dacc8d0458e18b5fada5644cf99fd"; # main, 2026-12-08
    sparseCheckout = [ "conf" ];
    hash = "sha256-o8FcSnVW2he3+mv5ustlekq0jirGlgomPl3orrVuFOo=";
  };
  CORPUS_XML_MAVEN = pkgs.fetchFromGitHub {
    owner = "apache";
    repo = "maven";
    rev = "62f93cd12037dc95f18ec13d956b811ae9daab33"; # master, 2026-12-07
    sparseCheckout = [ "apache-maven/src/assembly/maven/conf" ];
    hash = "sha256-ZzK2lg+DTIPRloOQep+SMevLlzZpYfDQaHE0Rw6iFFs=";
  };
  CORPUS_XML_FONTCONFIG = pkgs.fetchFromGitLab {
    domain = "gitlab.freedesktop.org";
    owner = "fontconfig";
    repo = "fontconfig";
    rev = "2be020f4742399522b8a4cb8e8146dd1d6fe7656"; # main, 2026-12-08
    sparseCheckout = [ "conf.d" ];
    hash = "sha256-q22SIX1ojf5zVMbdI6bYK5nfcOMZIVrQ1LVwsLjCW7s=";
  };
  CORPUS_SCHEMASTORE = pkgs.fetchFromGitHub {
    owner = "SchemaStore";
    repo = "schemastore";
    rev = "6f4b7463ed4c64c3fefb32c046be5ebbe38dd8df";
    hash = "sha256-0GDdrbCVCOdmYFNOxzFw5eRj9uQaAA7oGHDkIG048fo=";
  };

  cargoTestFlags = [
    "--lib"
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
