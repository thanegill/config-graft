# Adapted from thanegill/nixos-config's lib/tests/doc-examples-parser.nix at 4071ee94, with fixture
# directories of its own.
#
# Unit tests for the doc-example extractor in ./doc-examples.nix, run against
# inline doc-comment sources rather than lib/, so each parsing rule and each
# refusal is pinned down independently of what lib/ happens to document.
# `cases` are pure and run at eval time; `evaluated` holds the fixtures whose
# snippets must be evaluated, which only the lib-tests build can do: each is a
# group whose failing cases ./doc-examples-eval.nix checks are exactly its
# `failures`.
lib:
let
  docExamples = import ./doc-examples.nix lib;

  throws = value: !(builtins.tryEval (lib.deepSeq value value)).success;

  pairsOf = docExamples.pairsFromSource "fixture.nix";

  wellFormed = ''
    {
      /**
        Prose with a fenced block that is not an example.

        ```nix
        this is not evaluated
        ```

        # Type

        ```
        f :: a -> a
        ```

        # Examples
        :::{.example}
        ## `fixture.pairs` usage example

        ```nix
        # a Nix comment, not a heading
        toUpper "a"
        => "A"
        concatStringsSep "-" [
          "a"
          "b"
        ]
        => "a-b"

        genAttrs [ "x" ] (name: name)
        => {
          x = "x";
        }
        ```

        :::
      */
      pairs = null;

      /**
        # Examples
        :::{.example}
        ## `fixture.second` usage example

        ```nix
        [ 1 2 ]
        => [
          1
          2
        ]
        ```

        :::
      */
      second = null;
    }
  '';

  block = lines: ''
    /**
      # Examples
      :::{.example}
      ## `fixture.f` usage example

      ```nix
    ${lib.concatStringsSep "\n" lines}
      ```

      :::
    */
  '';
in
{
  evaluated = {
    well-formed = {
      pairs = pairsOf wellFormed;
      failures = [ ];
    };

    wrong-expected = {
      pairs = pairsOf (block [
        ''toUpper "a"''
        ''=> "a"''
      ]);
      failures = [ "testDocExample fixture.nix: `fixture.f` usage example #1" ];
    };

    closing-paren-continues = {
      pairs = pairsOf (block [
        ''concatStrings [ "a" "b" ]''
        "=> ("
        "  \"ab\""
        ")"
      ]);
      failures = [ ];
    };

    indented-string-continues = {
      pairs = pairsOf (block [
        ''"ab\n"''
        "=> ''"
        "  ab"
        "''"
      ]);
      failures = [ ];
    };
  };

  cases = {
    testDocExamplesParserNames = {
      expr = lib.attrNames (pairsOf wellFormed);
      expected = [
        "testDocExample fixture.nix: `fixture.pairs` usage example #1"
        "testDocExample fixture.nix: `fixture.pairs` usage example #2"
        "testDocExample fixture.nix: `fixture.pairs` usage example #3"
        "testDocExample fixture.nix: `fixture.second` usage example #1"
      ];
    };

    testDocExamplesParserNoPairsThrows = {
      expr = throws (pairsOf (block [ ]));
      expected = true;
    };

    testDocExamplesParserDanglingExprThrows = {
      expr = throws (pairsOf (block [ ''toUpper "a"'' ]));
      expected = true;
    };

    testDocExamplesParserDroppedArrowThrows = {
      expr = throws (
        pairsOf (block [
          ''toUpper "a"''
          ''"A"''
          ""
          ''toLower "A"''
          ''=> "a"''
        ])
      );
      expected = true;
    };

    testDocExamplesParserOrphanResultThrows = {
      expr = throws (pairsOf (block [ ''=> "A"'' ]));
      expected = true;
    };

    testDocExamplesParserSecondResultThrows = {
      expr = throws (
        pairsOf (block [
          ''toUpper "a"''
          ''=> "A"''
          ''=> "B"''
        ])
      );
      expected = true;
    };

    testDocExamplesParserUntaggedFenceThrows = {
      expr = throws (pairsOf ''
        /**
          # Examples
          ## `fixture.f` usage example

          ```
          toUpper "a"
          => "A"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserMissingTitleThrows = {
      expr = throws (pairsOf ''
        /**
          # Examples

          ```nix
          toUpper "a"
          => "A"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserUnterminatedFenceThrows = {
      expr = throws (pairsOf ''
        /**
          # Examples
          ## `fixture.f` usage example

          ```nix
          toUpper "a"
          => "A"
        */
      '');
      expected = true;
    };

    testDocExamplesParserDuplicateTitleThrows = {
      expr = throws (
        pairsOf (
          block [
            ''toUpper "a"''
            ''=> "A"''
          ]
          + block [
            ''toLower "A"''
            ''=> "a"''
          ]
        )
      );
      expected = true;
    };

    testDocExamplesParserHeadingResetsTitle = {
      expr = throws (pairsOf ''
        /**
          # Examples
          ## `fixture.f` usage example

          ```nix
          toUpper "a"
          => "A"
          ```

          # Examples

          ```nix
          toLower "A"
          => "a"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserSingularHeadingThrows = {
      expr = throws (pairsOf ''
        /**
          # Example
          ## `fixture.f` usage example

          ```nix
          toUpper "a"
          => "A"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserProseHeadingAfterBlockThrows = {
      expr = throws (pairsOf ''
        /**
          # Examples
          ## `fixture.f` usage example

          ```nix
          toUpper "a"
          => "A"
          ```

          # Note: a prose line read as a heading

          ```nix
          toLower "A"
          => "a"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserOtherFenceBesideNixThrows = {
      expr = throws (pairsOf ''
        /**
          # Examples
          ## `fixture.f` usage example

          ```nix
          toUpper "a"
          => "A"
          ```

          ```nix-repl
          toLower "A"
          => "a"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserDocCommentOpenerInProseThrows = {
      expr = throws (pairsOf ''
        /**
          # Examples
          ## `fixture.f` usage example

          ```nix
          toUpper "a"
          => "A"
          ```

          A glob such as `src/**` splits the comment here.

          ```nix
          toLower "A"
          => "a"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserReplBlockWithoutArrowThrows = {
      expr = throws (pairsOf ''
        /**
          # Examples
          ## `fixture.f` usage example

          ```nix
          toUpper "a"
          => "A"
          ```

          ```nix-repl
          nix-repl> toLower "A"
          "a"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserCommentArrowThrows = {
      expr = throws (pairsOf ''
        /**
          # Example
          ## `fixture.f` usage example

          ```nix
          toUpper "a" # => "A"
          ```
        */
      '');
      expected = true;
    };

    testDocExamplesParserDirectoryWithoutSubdirectories = {
      expr = docExamples.pairsFromDirectory ./fixtures/flat;
      expected = { };
    };

    testDocExamplesParserSubdirectoryThrows = {
      expr = throws (docExamples.pairsFromDirectory ./fixtures/nested);
      expected = true;
    };
  };
}
