#!/usr/bin/env bash
# Usage: smoke.sh <program>. Runs the commands with the real SteamCMD, up to the point where Steam wants a login.
# Only for throwaway machines: it replaces DepotPipe's settings.
set -euo pipefail
[ -n "${CI:-}" ] || { echo "This replaces your DepotPipe settings. Only run it in CI."; exit 1; }
app=$1
case "$RUNNER_OS" in
  Windows) settings="$APPDATA/depotpipe"; build=$(cygpath -m "$RUNNER_TEMP")/build ;;
  macOS) settings="$HOME/Library/Application Support/depotpipe"; build=$RUNNER_TEMP/build ;;
  *) settings="$HOME/.config/depotpipe"; build=$RUNNER_TEMP/build ;;
esac
mkdir -p "$settings" "$build"
echo x > "$build/game.bin"
cat > "$settings/config.json" <<JSON
{ "username": "depotpipe_ci_no_login", "games": [{ "name": "Şah Mat", "app_id": "480", "depots": [{ "id": "481", "path": "$build" }] }] }
JSON

expect() {
  local want=$1 got=0
  shift
  echo "\$ depotpipe $*"
  "$app" "$@" > out.txt || got=$?
  tail -n 25 out.txt
  [ "$got" = "$want" ] || { echo "::error::depotpipe $* ended with $got instead of $want"; exit 1; }
}
expect 0 --version
expect 0 list
grep -q "Şah Mat (480)" out.txt
expect 3 check 480
expect 0 install
expect 0 check "şah mat"
expect 2 upload 480
expect 4 test 480 --json
# The whole output must be one JSON object, with nothing before or after it.
jq -es 'length == 1 and .[0].result == "login_needed"' out.txt
