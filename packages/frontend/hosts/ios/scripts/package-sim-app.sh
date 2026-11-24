#!/usr/bin/env bash
set -euo pipefail

# Build and assemble an installable iOS Simulator `.app` bundle (`AffineIosHost.app`)
# with zero CocoaPods and zero Xcode project files.
#
# Usage:
#   ./packages/frontend/hosts/ios/scripts/package-sim-app.sh [debug|release] [out_dir]
#
# Optional environment overrides. Without them the script builds `AffineIosHost.app` as before:
#   APP_NAME             Name of the bundle and its executable (default `AffineIosHost`).
#   BUNDLE_ID            `CFBundleIdentifier` of the bundle (default: the value in `INFO_PLIST`).
#   DISPLAY_NAME         `CFBundleDisplayName` and `CFBundleName` (default: the value in `INFO_PLIST`).
#   INFO_PLIST           Source `Info.plist` (default `hosts/ios/Info.plist`).
#   CARGO_PACKAGE        Cargo package of the static library (default `affine-ios-host`).
#   RUST_LIB             Path of a static library that is already built. When set, the script
#                        does not run Cargo and links this library.
#   EXTRA_SWIFT_SOURCES  Space-separated Swift files that compile with the host sources.
#   EXTRA_RESOURCES      Space-separated files or directories that the script copies into the
#                        bundle root (for example an asset catalog output or app icons).
#   OUT_APP              Full path of the `.app` bundle (default `<out_dir>/<APP_NAME>.app`). The
#                        path must end in `.app`. The script assembles the bundle beside it and
#                        replaces it only after every step succeeded, so a failed build keeps the
#                        bundle that was there.
#
# A `release` build also writes `<APP_NAME>.app.dSYM` beside the bundle and strips the local
# symbols of the executable. Keep the `.dSYM` with a copied bundle to symbolicate it.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IOS_HOST_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$IOS_HOST_DIR/../../../.." && pwd)"
MANIFEST="$REPO_ROOT/packages/frontend/Cargo.toml"

PROFILE="${1:-debug}"
OUT_DIR="${2:-$REPO_ROOT/packages/frontend/target/ios-sim-app}"
TARGET="aarch64-apple-ios-sim"

APP_NAME="${APP_NAME:-AffineIosHost}"
INFO_PLIST="${INFO_PLIST:-$IOS_HOST_DIR/Info.plist}"
CARGO_PACKAGE="${CARGO_PACKAGE:-affine-ios-host}"
APP_DIR="${OUT_APP:-$OUT_DIR/$APP_NAME.app}"
APP_BASENAME="$(basename "$APP_DIR")"
if [[ "$APP_BASENAME" != ?*.app ]]; then
  echo "ERROR: OUT_APP must name a \`.app\` bundle, got \`$APP_DIR\`" >&2
  exit 1
fi

PROFILE_ARGS=()
PROFILE_SUBDIR="debug"
if [ "$PROFILE" = "release" ]; then
  PROFILE_ARGS+=(--release)
  PROFILE_SUBDIR="release"
fi

if [ -z "${RUST_LIB:-}" ]; then
  RUST_LIB="$REPO_ROOT/packages/frontend/target/$TARGET/$PROFILE_SUBDIR/lib${CARGO_PACKAGE//-/_}.a"
  echo "==> Building $(basename "$RUST_LIB") ($TARGET, $PROFILE)"
  CARGO_ENCODED_RUSTFLAGS="" rustup run 1.98.1 cargo build \
    --locked \
    --manifest-path "$MANIFEST" \
    -p "$CARGO_PACKAGE" \
    --target "$TARGET" \
    "${PROFILE_ARGS[@]}"
fi
test -s "$RUST_LIB"

SWIFT_SOURCES=("$IOS_HOST_DIR"/Sources/*.swift)
if [ -n "${EXTRA_SWIFT_SOURCES:-}" ]; then
  read -r -a EXTRA_SWIFT <<< "$EXTRA_SWIFT_SOURCES"
  SWIFT_SOURCES+=("${EXTRA_SWIFT[@]}")
fi

# Assemble the bundle beside its destination and move it there at the end.
APP_PARENT="$(dirname "$APP_DIR")"
mkdir -p "$APP_PARENT"
STAGE_DIR="$(mktemp -d "$APP_PARENT/.$APP_BASENAME.XXXXXX")"
trap 'rm -rf "$STAGE_DIR"' EXIT
STAGED_APP="$STAGE_DIR/$APP_BASENAME"
mkdir "$STAGED_APP"

PLIST_BUDDY="${PLIST_BUDDY:-/usr/libexec/PlistBuddy}"
EFFECTIVE_BUNDLE_ID="${BUNDLE_ID:-}"
if [ -z "$EFFECTIVE_BUNDLE_ID" ]; then
  EFFECTIVE_BUNDLE_ID="$("$PLIST_BUDDY" -c "Print :CFBundleIdentifier" "$INFO_PLIST" 2>/dev/null || true)"
fi
if [ -z "$EFFECTIVE_BUNDLE_ID" ]; then
  echo "ERROR: CFBundleIdentifier is missing from $INFO_PLIST and BUNDLE_ID is unset" >&2
  exit 1
fi

# Embed Simulator Keychain entitlements in the Mach-O `__TEXT,__entitlements` section instead of
# passing `--entitlements` to ad-hoc `codesign`, which AMFI kills on launch in the Simulator.
ENT_PLIST="$STAGE_DIR/SimulatorEntitlements.plist"
cat > "$ENT_PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>application-identifier</key>
  <string>SIMULATOR.${EFFECTIVE_BUNDLE_ID}</string>
  <key>keychain-access-groups</key>
  <array>
    <string>SIMULATOR.${EFFECTIVE_BUNDLE_ID}</string>
  </array>
</dict>
</plist>
EOF

SDK="$(xcrun --sdk iphonesimulator --show-sdk-path)"
echo "==> Linking $APP_NAME against iOS Simulator SDK: $SDK"
swiftc -emit-executable \
  -sdk "$SDK" \
  -target arm64-apple-ios16.0-simulator \
  -import-objc-header "$IOS_HOST_DIR/include/affine_mobile_host.h" \
  "$RUST_LIB" \
  -Xlinker -sectcreate \
  -Xlinker __TEXT \
  -Xlinker __entitlements \
  -Xlinker "$ENT_PLIST" \
  -framework UIKit \
  -framework QuartzCore \
  -framework Metal \
  -framework WebKit \
  -framework PDFKit \
  -framework CoreText \
  -framework CoreGraphics \
  -framework CoreVideo \
  -framework CoreFoundation \
  -framework Foundation \
  -framework UniformTypeIdentifiers \
  -framework StoreKit \
  -framework AuthenticationServices \
  -o "$STAGED_APP/$APP_NAME" \
  "${SWIFT_SOURCES[@]}"

cp "$INFO_PLIST" "$STAGED_APP/Info.plist"
plist_set() {
  "$PLIST_BUDDY" -c "Set :$1 $2" "$STAGED_APP/Info.plist" 2>/dev/null ||
    "$PLIST_BUDDY" -c "Add :$1 string $2" "$STAGED_APP/Info.plist"
}
# PlistBuddy writes the file again, so the default bundle keeps the source bytes untouched.
if [ "$APP_NAME" != "AffineIosHost" ]; then
  plist_set CFBundleExecutable "$APP_NAME"
fi
if [ -n "${BUNDLE_ID:-}" ]; then
  plist_set CFBundleIdentifier "$BUNDLE_ID"
fi
if [ -n "${DISPLAY_NAME:-}" ]; then
  plist_set CFBundleDisplayName "$DISPLAY_NAME"
  plist_set CFBundleName "$DISPLAY_NAME"
fi
if [ -n "${EXTRA_RESOURCES:-}" ]; then
  read -r -a EXTRA_RES <<< "$EXTRA_RESOURCES"
  cp -R "${EXTRA_RES[@]}" "$STAGED_APP/"
fi
printf 'APPL????' > "$STAGED_APP/PkgInfo"
STAGED_DSYM="$STAGE_DIR/$APP_BASENAME.dSYM"
if [ "$PROFILE" = "release" ]; then
  dsymutil "$STAGED_APP/$APP_NAME" -o "$STAGED_DSYM"
  strip -x "$STAGED_APP/$APP_NAME"
fi
codesign --force --sign - "$STAGED_APP"

test -s "$STAGED_APP/$APP_NAME"
test -s "$STAGED_APP/Info.plist"
rm -rf "$APP_DIR" "$APP_DIR.dSYM"
mv "$STAGED_APP" "$APP_DIR"
if [ -d "$STAGED_DSYM" ]; then
  mv "$STAGED_DSYM" "$APP_DIR.dSYM"
fi
echo "==> Assembled iOS Simulator bundle: $APP_DIR"
