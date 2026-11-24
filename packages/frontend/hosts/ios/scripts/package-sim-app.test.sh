#!/usr/bin/env bash
set -euo pipefail

# Stub test for `package-sim-app.sh`: verifies embedded `__TEXT,__entitlements` linker flags,
# Simulator Keychain entitlements plist content, and ad-hoc signing without `--entitlements`.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IOS_HOST_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
PACKAGE_SCRIPT="$SCRIPT_DIR/package-sim-app.sh"

TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "$TMP_ROOT"' EXIT

STUB_BIN="$TMP_ROOT/bin"
LOG_DIR="$TMP_ROOT/logs"
mkdir -p "$STUB_BIN" "$LOG_DIR"

FAKE_LIB="$TMP_ROOT/libaffine_ios_host.a"
printf 'stub-archive' > "$FAKE_LIB"

cat > "$STUB_BIN/xcrun" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
echo "/fake/iPhoneSimulator.sdk"
EOF

cat > "$STUB_BIN/swiftc" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$@" > "$STUB_LOG_DIR/swiftc.args"
out=""
ent=""
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do
  if [ "${args[$i]}" = "-o" ] && [ $((i + 1)) -lt ${#args[@]} ]; then
    out="${args[$((i + 1))]}"
  fi
  if [ "${args[$i]}" = "__entitlements" ] && [ $((i + 2)) -lt ${#args[@]} ] && [ "${args[$((i + 1))]}" = "-Xlinker" ]; then
    ent="${args[$((i + 2))]}"
  fi
done
if [ -n "$ent" ] && [ -f "$ent" ]; then
  cp "$ent" "$STUB_LOG_DIR/entitlements.plist"
fi
if [ -n "$out" ]; then
  printf 'stub-mach-o' > "$out"
fi
EOF

cat > "$STUB_BIN/codesign" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$@" > "$STUB_LOG_DIR/codesign.args"
EOF

chmod +x "$STUB_BIN/xcrun" "$STUB_BIN/swiftc" "$STUB_BIN/codesign"

PLIST_BUDDY_BIN="/usr/libexec/PlistBuddy"
if [ ! -x "$PLIST_BUDDY_BIN" ]; then
  PLIST_BUDDY_BIN="$STUB_BIN/PlistBuddy"
  cat > "$PLIST_BUDDY_BIN" <<'EOF'
#!/usr/bin/env python3
import plistlib
import sys

if len(sys.argv) != 4 or sys.argv[1] != "-c":
    sys.exit(2)
cmd, path = sys.argv[2], sys.argv[3]
with open(path, "rb") as f:
    data = plistlib.load(f)
parts = cmd.split(None, 2)
if parts[0] == "Print":
    key = parts[1].lstrip(":")
    if key not in data:
        sys.exit(1)
    print(data[key])
elif parts[0] == "Set":
    key = parts[1].lstrip(":")
    if key not in data:
        sys.exit(1)
    data[key] = parts[2]
    with open(path, "wb") as f:
        plistlib.dump(data, f)
elif parts[0] == "Add":
    sub = cmd.split(None, 3)
    key = sub[1].lstrip(":")
    data[key] = sub[3]
    with open(path, "wb") as f:
        plistlib.dump(data, f)
else:
    sys.exit(2)
EOF
  chmod +x "$PLIST_BUDDY_BIN"
fi

assert_case() {
  local case_name="$1"
  local expected_bundle_id="$2"
  local expected_app_name="$3"
  local app_dir="$4"
  local case_log="$LOG_DIR/$case_name"

  python3 - "$case_log" "$expected_bundle_id" "$expected_app_name" "$app_dir" <<'PY'
import pathlib
import plistlib
import sys

log_dir = pathlib.Path(sys.argv[1])
expected_bundle_id = sys.argv[2]
expected_app_name = sys.argv[3]
app_dir = pathlib.Path(sys.argv[4])

swiftc_args = (log_dir / "swiftc.args").read_text().splitlines()
expected_seq = ["-Xlinker", "-sectcreate", "-Xlinker", "__TEXT", "-Xlinker", "__entitlements", "-Xlinker"]
found = False
for i in range(len(swiftc_args) - len(expected_seq)):
    if swiftc_args[i : i + len(expected_seq)] == expected_seq:
        ent_arg = swiftc_args[i + len(expected_seq)]
        assert ent_arg.endswith("/SimulatorEntitlements.plist"), f"unexpected ent path: {ent_arg}"
        found = True
        break
assert found, f"missing __TEXT,__entitlements linker flags in swiftc args: {swiftc_args}"

ent_path = log_dir / "entitlements.plist"
assert ent_path.is_file(), "swiftc did not receive a readable SimulatorEntitlements.plist"
ent = plistlib.loads(ent_path.read_bytes())
expected_ident = f"SIMULATOR.{expected_bundle_id}"
assert ent.get("application-identifier") == expected_ident, ent
assert ent.get("keychain-access-groups") == [expected_ident], ent

codesign_args = (log_dir / "codesign.args").read_text().splitlines()
assert "--entitlements" not in codesign_args, f"codesign must stay ad-hoc without --entitlements: {codesign_args}"
assert codesign_args[:3] == ["--force", "--sign", "-"], codesign_args
assert len(codesign_args) == 4 and codesign_args[3].endswith(f"/{expected_app_name}.app"), codesign_args

assert (app_dir / expected_app_name).is_file()
assert (app_dir / "PkgInfo").read_bytes() == b"APPL????"
info = plistlib.loads((app_dir / "Info.plist").read_bytes())
assert info["CFBundleIdentifier"] == expected_bundle_id, info
assert info["CFBundleExecutable"] == expected_app_name, info
PY

  if command -v plutil >/dev/null 2>&1; then
    plutil -lint "$case_log/entitlements.plist" >/dev/null
  fi
}

# Case 1: default bundle uses CFBundleIdentifier from Info.plist and keeps source bytes intact.
mkdir -p "$LOG_DIR/default"
PATH="$STUB_BIN:$PATH" \
  STUB_LOG_DIR="$LOG_DIR/default" \
  PLIST_BUDDY="$PLIST_BUDDY_BIN" \
  RUST_LIB="$FAKE_LIB" \
  "$PACKAGE_SCRIPT" debug "$TMP_ROOT/out-default" >/dev/null
assert_case "default" "app.affine.pro" "AffineIosHost" "$TMP_ROOT/out-default/AffineIosHost.app"
cmp -s "$IOS_HOST_DIR/Info.plist" "$TMP_ROOT/out-default/AffineIosHost.app/Info.plist"

# Case 2: overridden BUNDLE_ID and APP_NAME propagate to embedded entitlements and Info.plist.
mkdir -p "$LOG_DIR/custom"
PATH="$STUB_BIN:$PATH" \
  STUB_LOG_DIR="$LOG_DIR/custom" \
  PLIST_BUDDY="$PLIST_BUDDY_BIN" \
  RUST_LIB="$FAKE_LIB" \
  APP_NAME="CustomHost" \
  BUNDLE_ID="com.example.simtest" \
  DISPLAY_NAME="Custom Host" \
  "$PACKAGE_SCRIPT" debug "$TMP_ROOT/out-custom" >/dev/null
assert_case "custom" "com.example.simtest" "CustomHost" "$TMP_ROOT/out-custom/CustomHost.app"

echo "PASS: package-sim-app.sh stub tests passed."
