# The archive a release offers for download. Its program loads nothing from the
# Nix store, so it runs on a machine without Nix.
{
  cctools,
  darwin,
  package,
  pkgsStatic,
  runCommand,
  stdenv,
}:

let
  program =
    if stdenv.hostPlatform.isDarwin then
      runCommand "${package.name}-program"
        {
          nativeBuildInputs = [
            cctools
            darwin.sigtool
          ];
        }
        ''
          cp -r ${package} $out
          chmod -R u+w $out
          program=$out/bin/${package.meta.mainProgram}
          # macOS has its own copy of the one library that comes from the store.
          for library in $(otool -L $program | grep -o '/nix/store/.*/libiconv[^ ]*'); do
            install_name_tool -change "$library" /usr/lib/libiconv.2.dylib $program
          done
          codesign --force --sign - $program

          libraries=$(otool -L $program | tail -n +2)
          if grep -vE '^\s*(/usr/lib|/System/Library)/' <<< "$libraries"; then
            echo "The program loads this, which is not part of macOS"
            exit 1
          fi
          $program --version
        ''
    else
      (pkgsStatic.callPackage ./package.nix { }).overrideAttrs {
        doInstallCheck = true;
        installCheckPhase = ''
          program=$out/bin/${package.meta.mainProgram}
          headers=$($READELF --program-headers --dynamic --wide $program)
          if grep -E 'INTERP|NEEDED' <<< "$headers"; then
            echo "The program is not static"
            exit 1
          fi
          $program --version
        '';
      };
in
runCommand "${package.name}-release" { passthru = { inherit program; }; } ''
  mkdir $out
  cd ${program}
  # No directories: unpacking one into ~/.local would give the user's own bin
  # the mode it has in the store, which is read-only.
  find bin share -type f | sort | tar --create --gzip --files-from=- \
    --owner=0 --group=0 --numeric-owner --mode=u+w \
    --file=$out/${package.pname}-v${package.version}-${stdenv.hostPlatform.system}.tar.gz
''
