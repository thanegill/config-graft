Include modules/scripts/spec_helper.sh

Describe 'shellspec-fixture'
  # From the dev shell:
  #   SHELLSPEC_FIXTURE_SH=modules/scripts/build-support/fixture/shellspec-fixture.sh \
  #     shellspec --shell bash modules/scripts/build-support/fixture/shellspec-fixture_spec.sh
  sut="${SHELLSPEC_FIXTURE_SH:?set by the shellspec-fixture checkPhase}"

  setup() {
    stub_tool greeter <<'STUB'
printf '%s\n' "$*"
STUB
    GREETER=$(command -v greeter)
    export GREETER
  }
  BeforeEach 'setup'

  greet() { run_script "$sut" "$@"; }

  It 'greets the name through the greeter'
    When call greet world
    The status should be success
    The output should equal 'hello world'
    Assert called 'greeter hello world'
  End

  It 'refuses to run without a name'
    When call greet
    The status should be failure
    The stderr should include 'usage: shellspec-fixture <name>'
    Assert not_called greeter
  End
End
