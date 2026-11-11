#!/usr/bin/env bash
# Assembles "Omarchy Mail.app" from a swift build. Usage: scripts/make-app.sh [debug|release] [output dir]
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
config=${1:-debug}
out=${2:-$here/dist}
cd "$here"
swift build -c "$config" ${SWIFT_ARCHS:-}
bin=$(swift build -c "$config" ${SWIFT_ARCHS:-} --show-bin-path)
app="$out/Omarchy Mail.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin/OmarchyMail" "$app/Contents/MacOS/Omarchy Mail"
cp Resources/Info.plist "$app/Contents/Info.plist"
[[ -f Resources/AppIcon.icns ]] && cp Resources/AppIcon.icns "$app/Contents/Resources/"
plutil -lint "$app/Contents/Info.plist" >/dev/null
echo "$app"
