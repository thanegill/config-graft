# nixpkgs' `lib` with this repo's functions in their categories
# (`lib.strings.capitalize`), the names their doc comments use.
lib:
lib.extend (
  _final: previous:
  builtins.mapAttrs (category: ours: previous.${category} or { } // ours) (
    import ../. { lib = previous; }
  )
)
