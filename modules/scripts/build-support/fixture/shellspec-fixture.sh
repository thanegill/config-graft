# Run under writeShellApplication, which supplies the shebang and errexit/nounset/
# pipefail -- do not repeat them here.
#
# usage: shellspec-fixture <name>
#
# The subject of the build-support checks, not a real script: it greets <name>
# through the command GREETER names, the way a real script reaches a macOS tool.

GREETER=${GREETER:-echo}

name=${1:?usage: shellspec-fixture <name>}
"$GREETER" "hello $name"
