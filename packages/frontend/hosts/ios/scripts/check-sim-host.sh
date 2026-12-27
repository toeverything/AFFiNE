#!/usr/bin/env bash
set -euo pipefail

enumerate_simulator() {
  local timeout_s="$1"
  python3 - "$timeout_s" <<'PYTHON'
import json
import subprocess
import sys
import uuid

timeout_s = int(sys.argv[1])
try:
    result = subprocess.run(
        ["xcrun", "simctl", "list", "devices", "available", "-j"],
        stdout=subprocess.PIPE, check=True, text=True, timeout=timeout_s,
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
}

started=$SECONDS
sim_info=""
if ! sim_info=$(enumerate_simulator 30); then
  echo "Simulator enumeration failed or timed out (30s); restarting CoreSimulatorService once" >&2
  xcrun simctl shutdown all 2>/dev/null || true
  killall -9 com.apple.CoreSimulator.CoreSimulatorService Simulator 2>/dev/null || true
  sleep 2
  if ! sim_info=$(enumerate_simulator 45); then
    echo "Simulator enumeration failed after restart (45s); available runtimes:" >&2
    xcrun simctl list runtimes >&2 || true
    exit 1
  fi
fi
echo "sim_enum_s=$(( SECONDS - started ))"

read -r sim_udid sim_state <<< "$sim_info"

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

if [[ -n "${GITHUB_ENV:-}" ]]; then
  printf 'SIM_UDID=%s\nSIM_STATE=%s\n' "$sim_udid" "$sim_state" >> "$GITHUB_ENV"
fi
