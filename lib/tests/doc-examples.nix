# Adapted from thanegill/nixos-config's lib/tests/doc-examples.nix at 4071ee94, unchanged
# apart from this note.
#
# Extract the examples in the RFC 145 `/** */` doc comments of every `*.nix`
# file directly under `dir` as `{ <case name> = { expr; expected; }; }` pairs of
# source text, which ./doc-examples-eval.nix evaluates as `lib.runTests` cases
# inside the `checks.<system>.lib-tests` build, so a documented example that
# stops matching its function fails that build.
#
# The comment format is nixpkgs' (see nixpkgs lib/strings.nix): a `# Examples`
# section holding `:::{.example}` admonitions, each titled with a
# `## <title>` heading and holding a fenced `nix` block of `expr` / `=> expected`
# pairs:
#
#     ```nix
#     concatStringsSep "/" ["usr" "local" "bin"]
#     => "usr/local/bin"
#     ```
#
# An expression may span lines, but not blank ones, and runs until a line
# starting with `=>`; a blank line before that throws, which is what catches a
# dropped `=>` before the next example is read as an argument. The
# expected value is that line plus every following line that is indented
# deeper or starts with a closing bracket, so a multi-line attrset or list
# result works and pairs may sit back to back. How the text is evaluated is in
# ./doc-examples-eval.nix.
#
# nixpkgs keeps its examples and lib/tests/misc.nix in step only by review; this
# goes further and runs them. A malformed block throws rather than being
# skipped, and every doc comment must have exactly as many example lines as
# pairs extracted, so an example under a misspelled heading (`# Example`), in a
# non-`nix` fence or after a stray `# ` prose line fails the check instead of
# silently going untested. An example line is one starting `=>`, or one in the
# other styles nixpkgs uses (a `# =>` comment anywhere on the line, or a
# `nix-repl>` prompt), which are counted but never paired, so copying one
# throws. A `=>` opening a line of a multi-line string in an example is
# counted too and throws; reword it. Only `/** */` comments are read; a `#`
# comment's examples are not.
#
# Extraction is pure and needs no store, so a malformed block throws at eval
# time, `nix flake check --no-build` included. Evaluating the text needs one:
# Nix has no eval-from-string, so each snippet goes through
# `import (builtins.toFile ...)`, and `--no-build` (like plain
# `nix-instantiate --eval`) runs in read-only mode, where `toFile` writes
# nothing and the `import` then fails on the unwritten path. The build runs it
# against a store of its own instead.
lib:
let
  inherit (builtins) match;

  indentOf = line: lib.stringLength (lib.head (match "([[:space:]]*).*" line));

  # The text of each `/** ... */` comment in `source`.
  docComments =
    source:
    map (chunk: lib.head (lib.splitString "*/" chunk)) (lib.tail (lib.splitString "/**" source));

  # The fenced `nix` blocks of a comment's `# Examples` section, each as
  # `{ title; lines; }`. Headings are only recognised outside fences, so a Nix
  # `# comment` inside a block is not mistaken for one.
  exampleBlocks =
    where: comment:
    let
      step =
        state: line:
        let
          trimmed = lib.trim line;
          heading = match "#[[:space:]]+(.*)" trimmed;
          subheading = match "##[[:space:]]+(.*)" trimmed;
        in
        if state.fence != null then
          if trimmed == "```" then
            state
            // {
              fence = null;
              blocks =
                state.blocks
                ++ lib.optional (state.fence == "nix" && state.section == "Examples") {
                  inherit (state) title;
                  lines = state.current;
                };
              current = [ ];
            }
          else
            state // { current = state.current ++ [ line ]; }
        else if lib.hasPrefix "```" trimmed then
          state // { fence = if trimmed == "```nix" then "nix" else "other"; }
        else if heading != null then
          state
          // {
            section = lib.head heading;
            title = null;
            sawExamples = state.sawExamples || lib.head heading == "Examples";
          }
        else if subheading != null then
          state // { title = lib.head subheading; }
        else
          state;

      final = lib.foldl' step {
        section = null;
        title = null;
        fence = null;
        current = [ ];
        blocks = [ ];
        sawExamples = false;
      } (lib.splitString "\n" comment);
    in
    if final.fence != null then
      throw "${where}: a doc comment has an unterminated ``` fence."
    else if final.sawExamples && final.blocks == [ ] then
      throw "${where}: a `# Examples` section has no ```nix block."
    else
      map (
        block:
        if block.title == null then
          throw "${where}: an example block has no `## <title>` heading above it."
        else
          block
      ) final.blocks;

  # Split a block's lines into `{ expr; expected; }` source-text pairs.
  examplePairs =
    where: lines:
    let
      throwDangling =
        exprLines:
        let
          firstCode = lib.findFirst (line: !lib.hasPrefix "#" (lib.trim line)) (lib.head exprLines) exprLines;
        in
        throw "${where}: `${lib.trim firstCode}` has no `=> expected` line after it.";

      isContinuation =
        state: line:
        indentOf line > state.expectedIndent
        || lib.any (prefix: lib.hasPrefix prefix (lib.trim line)) [
          "}"
          "]"
          ")"
          "''"
        ];

      finish =
        state:
        if state.expected == null then
          state
        else
          state
          // {
            pairs = state.pairs ++ [
              {
                expr = lib.concatStringsSep "\n" state.expr;
                expected = lib.concatStringsSep "\n" state.expected;
              }
            ];
            expr = [ ];
            expected = null;
          };

      step =
        state: line:
        let
          trimmed = lib.trim line;
          result = match "=>(.*)" trimmed;
        in
        if trimmed == "" then
          if state.expected == null && state.expr != [ ] then throwDangling state.expr else finish state
        else if result != null then
          if state.expected != null || state.expr == [ ] then
            throw "${where}: `=> ${lib.trim (lib.head result)}` has no expression before it."
          else
            state
            // {
              expected = [ (lib.head result) ];
              expectedIndent = indentOf line;
            }
        else if state.expected != null && isContinuation state line then
          state // { expected = state.expected ++ [ line ]; }
        else
          (finish state) // { expr = (finish state).expr ++ [ line ]; };

      final = finish (
        lib.foldl' step {
          pairs = [ ];
          expr = [ ];
          expected = null;
          expectedIndent = 0;
        } lines
      );
    in
    if final.expr != [ ] then
      throwDangling final.expr
    else if final.pairs == [ ] then
      throw "${where}: an example block has no `expr` / `=> expected` pair."
    else
      final.pairs;

  # Pairs are numbered per doc comment, so two comments that reuse a title
  # produce the same case name and trip the duplicate check below.
  pairsForComment =
    file: comment:
    let
      pairs = lib.concatMap (
        block:
        map (pair: pair // { inherit (block) title; }) (examplePairs "${file}: ${block.title}" block.lines)
      ) (exampleBlocks file comment);
      arrows = lib.count (line: match "=>.*|nix-repl>.*|.*#[[:space:]]*=>.*" (lib.trim line) != null) (
        lib.splitString "\n" comment
      );
    in
    if lib.length pairs != arrows then
      throw "${file}: a doc comment has ${toString arrows} example lines (`=>`, `# =>` or `nix-repl>`) but only ${toString (lib.length pairs)} `expr` / `=> expected` pairs in a ```nix block under `# Examples`, so the rest would go untested."
    else
      lib.imap1 (n: pair: {
        name = "testDocExample ${file}: ${pair.title} #${toString n}";
        value = { inherit (pair) expr expected; };
      }) pairs;

  pairsForSource = file: source: lib.concatMap (pairsForComment file) (docComments source);

  toPairs =
    pairs:
    let
      names = map (pair: pair.name) pairs;
      duplicates = lib.unique (lib.filter (name: lib.count (other: other == name) names > 1) names);
    in
    if duplicates != [ ] then
      throw "doc examples: these names come from more than one doc comment, so give each comment's example its own `## <title>`: ${lib.concatStringsSep ", " duplicates}."
    else
      lib.listToAttrs pairs;
in
{
  # The pairs of one file's text; `file` only names them.
  pairsFromSource = file: source: toPairs (pairsForSource file source);

  # The pairs of every `*.nix` file directly under `dir`. A subdirectory or
  # symlink other than `tests` (whose sources hold doc-comment fixtures as
  # strings) throws rather than being silently left unscanned.
  pairsFromDirectory =
    dir:
    let
      entries = builtins.readDir dir;
      unscanned = lib.attrNames (
        lib.filterAttrs (name: type: type != "regular" && name != "tests") entries
      );
    in
    if unscanned != [ ] then
      throw "doc examples: ${toString dir} has entries that are not regular files (${lib.concatStringsSep ", " unscanned}), which are not scanned; teach pairsFromDirectory to read them."
    else
      toPairs (
        lib.concatMap (file: pairsForSource file (builtins.readFile (dir + "/${file}"))) (
          lib.attrNames (lib.filterAttrs (name: type: type == "regular" && lib.hasSuffix ".nix" name) entries)
        )
      );
}
