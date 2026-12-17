Describe 'shellspec-fixture, held to a greeting it never prints'
  sut="${SHELLSPEC_FIXTURE_SH:?set by the shellspec-fixture checkPhase}"

  It 'fails, so the build that runs it must fail'
    When run bash "$sut" world
    The output should equal 'goodbye world'
  End
End
