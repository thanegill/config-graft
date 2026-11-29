# `escapeSystemdPath`, copied verbatim from nixpkgs' nixos/lib/utils.nix at commit
# 1e7ede313f504bbce3d3ddcdcbda924ca7925121 (2026-08-12), with `isAbsolute`, the one
# local helper it uses. NixOS's `utils` can't be imported here, since the
# home-manager and nix-darwin modules need it too.
#
# Copyright (c) 2003-2026 Eelco Dolstra and the Nixpkgs/NixOS contributors
#
# Permission is hereby granted, free of charge, to any person obtaining
# a copy of this software and associated documentation files (the
# "Software"), to deal in the Software without restriction, including
# without limitation the rights to use, copy, modify, merge, publish,
# distribute, sublicense, and/or sell copies of the Software, and to
# permit persons to whom the Software is furnished to do so, subject to
# the following conditions:
#
# The above copyright notice and this permission notice shall be
# included in all copies or substantial portions of the Software.
#
# THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
# EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
# MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
# NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE
# LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
# OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION
# WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
lib:
let
  inherit (lib)
    concatStringsSep
    filter
    foldl'
    hasPrefix
    removePrefix
    replaceStrings
    splitString
    stringToCharacters
    ;
  inherit (lib.strings) escapeC;

  isAbsolute = hasPrefix "/";
in
{
  # Escape a path according to the systemd rules.
  # The rules are described in systemd.unit(5) as follows:
  # The escaping algorithm operates as follows: given a string, any "/" character is replaced by "-", and all other characters which are not ASCII alphanumerics, ":", "_" or "." are replaced by C-style "\x2d" escapes. In addition, "." is replaced with such a C-style escape when it would appear as the first character in the escaped string.
  # When the input qualifies as absolute file system path, this algorithm is extended slightly: the path to the root directory "/" is encoded as single dash "-". In addition, any leading, trailing or duplicate "/" characters are removed from the string before transformation. Example: /foo//bar/baz/ becomes "foo-bar-baz".
  escapeSystemdPath =
    let
      # These don't depend on the path being escaped, so build them once
      # rather than on every call.
      escapeChar = escapeC (stringToCharacters " !\"#$%&'()*+,;<=>?@[\\]^`{|}~-");
      escapeLeadingDot = escapeC [ "." ] ".";
      slashesToDashes = replaceStrings [ "/" ] [ "-" ];
      replacePrefix =
        p: r: s:
        (if hasPrefix p s then r + removePrefix p s else s);
    in
    s:
    let
      # path_simplify(): collapse duplicate slashes and drop "." components.
      rawComponents = filter (c: c != "" && c != ".") (splitString "/" s);
      # systemd accepts ".." only where it is redundant: a leading ".." in an
      # absolute path refers to the root's parent, i.e. the root itself, and is
      # dropped. Any other ".." cannot be resolved without the filesystem, so
      # the path is not normalized and systemd-escape errors on it.
      simplified =
        foldl'
          (
            acc: c:
            if c == ".." then
              # A leading ".." in an absolute path is the only redundant case.
              if isAbsolute s && acc.components == [ ] then acc else acc // { normalized = false; }
            else
              acc // { components = acc.components ++ [ c ]; }
          )
          {
            components = [ ];
            normalized = true;
          }
          rawComponents;
      notNormalized = throw "escapeSystemdPath: ${s} is not a normalized path";
      simplifiedPath =
        if !simplified.normalized then
          notNormalized
        else if simplified.components != [ ] then
          concatStringsSep "/" simplified.components
        # The root directory, and - matching systemd-escape - the empty string.
        else if isAbsolute s || s == "" then
          "/"
        # A relative path that reduces to nothing (e.g. "."), which has no
        # valid escaping.
        else
          notNormalized;
    in
    slashesToDashes (replacePrefix "." escapeLeadingDot (escapeChar simplifiedPath));
}
