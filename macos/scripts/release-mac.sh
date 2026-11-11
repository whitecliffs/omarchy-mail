#!/usr/bin/env bash
# Omarchy Mail macOS release: universal Rust core + Swift build -> .app -> sign -> DMG -> notarize -> staple.
#
#   scripts/release-mac.sh [--unsigned] [--version X.Y.Z] [--build N]
#
# Signed mode must run in a GUI Terminal session on the Mac (keychain unlocked).
# --unsigned: build + assemble + ad-hoc sign + DMG only (testable over ssh).
# Env: OMARCHY_MAIL_SIGN_IDENTITY, NOTARY_PROFILE (default: novellaforge)
set -euo pipefail

APP_NAME="Omarchy Mail"
IDENTITY="${OMARCHY_MAIL_SIGN_IDENTITY:-Developer ID Application: James Clarke (LL7G5JVS3K)}"
NOTARY_PROFILE="${NOTARY_PROFILE:-novellaforge}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
SCRATCH=".build-release"
DIST="$ROOT/dist"
APP="$DIST/$APP_NAME.app"
ENTITLEMENTS="$ROOT/Resources/OmarchyMail.entitlements"
SRC_PLIST="$ROOT/Resources/Info.plist"
PB=/usr/libexec/PlistBuddy

UNSIGNED=0; VERSION=""; BUILD=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --unsigned) UNSIGNED=1 ;;
        --version) VERSION="$2"; shift ;;
        --build) BUILD="$2"; shift ;;
        -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
    shift
done
[[ -n "$VERSION" ]] || VERSION="$($PB -c 'Print :CFBundleShortVersionString' "$SRC_PLIST")"
[[ -n "$BUILD" ]] || BUILD="$($PB -c 'Print :CFBundleVersion' "$SRC_PLIST")"
DMG="$DIST/OmarchyMail-$VERSION.dmg"

log() { printf '\n==> %s\n' "$*"; }
die() { echo "error: $*" >&2; exit 1; }

# ---------------------------------------------------------------- 1. build
log "Building the Rust core (universal)"
scripts/build-core.sh release
log "Building the app ($VERSION build $BUILD)"
BUILD_ARGS=(-c release --arch arm64 --arch x86_64 --scratch-path "$SCRATCH")
swift build "${BUILD_ARGS[@]}"
BIN="$(swift build "${BUILD_ARGS[@]}" --show-bin-path)/OmarchyMail"
[[ -f "$BIN" ]] || die "missing binary $BIN"
ARCHS="$(lipo -archs "$BIN")"
[[ "$ARCHS" == *arm64* && "$ARCHS" == *x86_64* ]] || die "binary is not universal ($ARCHS)"

# ---------------------------------------------------------------- 2. assemble
log "Assembling $APP"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/$APP_NAME"
cp "$SRC_PLIST" "$APP/Contents/Info.plist"
$PB -c "Set :CFBundleShortVersionString $VERSION" -c "Set :CFBundleVersion $BUILD" "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist" >/dev/null
SET="$(mktemp -d)/AppIcon.iconset"; mkdir -p "$SET"
for s in 16 32 128 256 512; do
    sips -z $s $s Resources/AppIcon-1024.png --out "$SET/icon_${s}x${s}.png" >/dev/null
    sips -z $((s*2)) $((s*2)) Resources/AppIcon-1024.png --out "$SET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$SET" -o "$APP/Contents/Resources/AppIcon.icns"
log "Linked libraries (non-system):"
otool -L "$APP/Contents/MacOS/$APP_NAME" | grep -v -e '/System/' -e '/usr/lib/' -e ':$' || echo "  none"

make_dmg() {
    local stage; stage="$(mktemp -d)"
    ditto "$APP" "$stage/$APP_NAME.app"
    ln -s /Applications "$stage/Applications"
    rm -f "$DMG"
    hdiutil create -volname "$APP_NAME $VERSION" -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$DMG" >/dev/null
    rm -rf "$stage"
}

# ---------------------------------------------------------------- 3. sign + package
if [[ $UNSIGNED -eq 1 ]]; then
    log "Ad-hoc signing (unsigned mode)"
    codesign --force --sign - "$APP"
    codesign --verify --deep --strict "$APP"
    make_dmg
    log "Unsigned DMG: $DMG"
    exit 0
fi

security find-identity -v -p codesigning | grep -q "$IDENTITY" || die "identity not found: $IDENTITY"
log "Signing with $IDENTITY (hardened runtime)"
codesign --force --sign "$IDENTITY" --options runtime --timestamp --entitlements "$ENTITLEMENTS" "$APP"
codesign --verify --deep --strict --verbose=2 "$APP"

log "Notarizing the app"
NZIP="$(mktemp -d)/OmarchyMail.zip"
ditto -c -k --keepParent "$APP" "$NZIP"
xcrun notarytool submit "$NZIP" --keychain-profile "$NOTARY_PROFILE" --wait
xcrun stapler staple "$APP"

log "Building and notarizing the DMG"
make_dmg
codesign --force --sign "$IDENTITY" --timestamp "$DMG"
xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_PROFILE" --wait
xcrun stapler staple "$DMG"
spctl --assess --type open --context context:primary-signature --verbose "$DMG" || true
log "Done: $DMG"
