#!/usr/bin/env bash
set -euo pipefail

state_dir=$(mktemp -d "${RUNNER_TEMP:-/tmp}/ios-sim.XXXXXXXX")
enum_pid=
cleanup() {
  if [[ -n "$enum_pid" ]]; then
    kill -KILL -- "-$enum_pid" 2>/dev/null || true
    wait "$enum_pid" 2>/dev/null || true
  fi
  rm -rf "$state_dir"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Put device enumeration and its children in one process group.
set -m
(
  enum_rc=0
  python3 - > "$state_dir/device" <<'PYTHON' || enum_rc=$?
import json
import subprocess
import sys
import uuid

try:
    result = subprocess.run(
        ["xcrun", "simctl", "list", "devices", "available", "-j"],
        stdout=subprocess.PIPE, check=True, text=True, timeout=180,
    )
    devices = json.loads(result.stdout)["devices"]
    for runtime, entries in sorted(devices.items(), reverse=True):
        if not runtime.startswith("com.apple.CoreSimulator.SimRuntime.iOS-"):
            continue
        for device in entries:
            state = device["state"]
            if (device.get("isAvailable") and "iPhone" in device["name"]
                    and state in ("Shutdown", "Booted", "Booting")):
                print(str(uuid.UUID(device["udid"])).upper(), state)
                sys.exit(0)
    sys.exit("No available iPhone Simulator.")
except (OSError, ValueError, KeyError, subprocess.SubprocessError) as exc:
    sys.exit(f"Simulator enumeration failed: {exc}")
PYTHON
  printf '%s\n' "$enum_rc" > "$state_dir/status"
) &
enum_pid=$!
set +m

started=$SECONDS
build_rc=0
cargo build --locked -p affine-ios-host --target aarch64-apple-ios-sim || build_rc=$?
echo "cargo_build_s=$(( SECONDS - started ))"
if [[ "$build_rc" -ne 0 ]]; then
  exit "$build_rc"
fi

archive=target/aarch64-apple-ios-sim/debug/libaffine_ios_host.a
test -s "$archive"
bytes=$(stat -f '%z' "$archive")
max_bytes=650000000
headroom_bytes=$(( max_bytes - bytes ))
bytes_mib=$(awk "BEGIN { printf \"%.2f\", $bytes / 1048576 }")
headroom_mib=$(awk "BEGIN { printf \"%.2f\", $headroom_bytes / 1048576 }")
echo "iOS staticlib libaffine_ios_host.a bytes: $bytes (${bytes_mib} MiB, max ${max_bytes}, headroom ${headroom_bytes} B / ${headroom_mib} MiB)"
test "$bytes" -le "$max_bytes"
echo "$(date -u +%FT%TZ) Rust staticlib ready"

started=$SECONDS
wait "$enum_pid"
echo "sim_enum_wait_s=$(( SECONDS - started ))"
read -r enum_rc < "$state_dir/status"
if [[ "$enum_rc" -ne 0 ]]; then
  exit "$enum_rc"
fi
enum_pid=
read -r sim_udid sim_state < "$state_dir/device"
if [[ -n "${GITHUB_ENV:-}" ]]; then
  printf 'SIM_UDID=%s\nSIM_STATE=%s\n' "$sim_udid" "$sim_state" >> "$GITHUB_ENV"
fi
