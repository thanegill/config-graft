{ lib }:
{
  lists = {
    /**
      The flags of `refused` that `args` holds, alone or joined to a value by
      `=`, in the order of `refused`.

      nixpkgs' `lib.cli` writes flags but parses none, and `lib.elem` misses the
      `--flag=value` spelling.

      # Type

      ```
      heldFlags :: [String] -> [String] -> [String]
      ```

      # Examples
      :::{.example}
      ## `lib.lists.heldFlags` usage example

      ```nix
      lists.heldFlags [ "--base" "--check" ] [ "--indent" "2" "--base=old.json" ]
      => [ "--base" ]

      # A longer flag is another flag:
      lists.heldFlags [ "--base" ] [ "--base-path" "x" ]
      => [ ]
      ```

      :::
    */
    heldFlags =
      refused: args:
      builtins.filter (flag: lib.any (arg: arg == flag || lib.hasPrefix "${flag}=" arg) args) refused;
  };
}
