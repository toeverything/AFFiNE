#!/usr/bin/env bash
set -euo pipefail

# Install Ubuntu packages in CI with fast mirror failover.
# Probe mirrors in parallel, bound update and download phases separately, and unpack offline.

if [ "$#" -eq 0 ]; then
  echo "Usage: $0 <pkg1> [pkg2 ...]" >&2
  exit 2
fi

SECONDS=0
missing=()
for pkg in "$@"; do
  if [[ "$pkg" != *=* ]] && [[ "$(dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null || true)" == "install ok installed" ]]; then
    continue
  fi
  missing+=("$pkg")
done
if [ "${#missing[@]}" -eq 0 ]; then
  echo "apt-install: all packages already installed ($*), skipped in ${SECONDS}s"
  exit 0
fi

echo "apt-install: missing packages (${#missing[@]}/$#): ${missing[*]}"
sudo rm -f /etc/apt/sources.list.d/microsoft-prod.list /etc/apt/sources.list.d/azure-cli.list

codename="noble"
if [ -r /etc/os-release ]; then
  parsed=$(awk -F= '/^VERSION_CODENAME=/{gsub(/["'\'']/, "", $2); print $2; exit}' /etc/os-release)
  if [ -n "$parsed" ]; then codename="$parsed"; fi
fi

mirrors=(
  "http://azure.archive.ubuntu.com/ubuntu"
  "https://mirrors.edge.kernel.org/ubuntu"
  "http://us.archive.ubuntu.com/ubuntu"
  "http://archive.ubuntu.com/ubuntu"
)
probe_dir=$(mktemp -d)
trap 'rm -rf "$probe_dir"' EXIT
probe_pids=()
for i in "${!mirrors[@]}"; do
  mirror="${mirrors[$i]}"
  (
    if curl -4 -fsSL --connect-timeout 2 --max-time 4 -o /dev/null "${mirror}/dists/${codename}/InRelease"; then
      : > "${probe_dir}/ok.${i}"
    fi
  ) &
  probe_pids+=("$!")
done
for pid in "${probe_pids[@]}"; do
  wait "$pid" || true
done

ready=()
fallback=()
for i in "${!mirrors[@]}"; do
  if [ -f "${probe_dir}/ok.${i}" ]; then
    ready+=("${mirrors[$i]}")
  else
    fallback+=("${mirrors[$i]}")
  fi
done
ordered=()
if [ "${#ready[@]}" -gt 0 ]; then ordered+=("${ready[@]}"); fi
if [ "${#fallback[@]}" -gt 0 ]; then ordered+=("${fallback[@]}"); fi

need_dpkg_recover=1
apt_net_opts=(
  -o Acquire::ForceIPv4=true
  -o Acquire::http::Timeout=15
  -o Acquire::https::Timeout=15
  -o Acquire::Retries=1
  -o Acquire::Languages=none
  -o DPkg::Lock::Timeout=30
)

for mirror in "${ordered[@]}"; do
  attempt_start=$SECONDS
  echo "apt-install: trying ${mirror} (codename=${codename})"

  if [ "$need_dpkg_recover" -eq 1 ]; then
    if ! sudo timeout --kill-after=10 60 env DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 bash -euo pipefail -c '
      deadline=$((SECONDS + 30))
      while ! dpkg --configure -a --force-unsafe-io; do
        if [ "$SECONDS" -ge "$deadline" ]; then
          exit 1
        fi
        sleep 1
      done
    '; then
      echo "apt-install: dpkg recovery failed after $((SECONDS - attempt_start))s, trying next mirror" >&2
      continue
    fi
    need_dpkg_recover=0
  fi

  sudo rm -f /etc/apt/sources.list
  sudo tee /etc/apt/sources.list.d/ubuntu.sources >/dev/null <<EOF
Types: deb
URIs: ${mirror}
Suites: ${codename} ${codename}-updates ${codename}-security
Components: main universe
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF

  if ! sudo timeout --kill-after=10 30 env DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 \
    apt-get "${apt_net_opts[@]}" update; then
    echo "apt-install: ${mirror} update failed after $((SECONDS - attempt_start))s, trying next mirror" >&2
    continue
  fi

  if sudo timeout --kill-after=10 90 env DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 \
    apt-get "${apt_net_opts[@]}" install -y --no-install-recommends --download-only "${missing[@]}"; then
    need_dpkg_recover=1
    if sudo timeout --kill-after=10 120 env DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 \
      apt-get -o DPkg::Lock::Timeout=60 -o Dpkg::Use-Pty=0 -o Dpkg::Options::=--force-unsafe-io \
        install -y --no-install-recommends --no-download "${missing[@]}"; then
      echo "apt-install: installed (${missing[*]}) from ${mirror} in ${SECONDS}s"
      exit 0
    fi
    sudo timeout --kill-after=10 30 env DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 \
      apt-get -o DPkg::Lock::Timeout=15 clean 2>/dev/null || true
    echo "apt-install: ${mirror} unpack failed after $((SECONDS - attempt_start))s, trying next mirror" >&2
    continue
  fi

  echo "apt-install: ${mirror} download failed after $((SECONDS - attempt_start))s, trying next mirror" >&2
done

echo "apt-install: all mirrors failed for (${missing[*]}) after ${SECONDS}s" >&2
exit 1
