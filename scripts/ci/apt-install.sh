#!/usr/bin/env bash
set -euo pipefail

# Install Ubuntu packages in CI with fast mirror failover.
# Avoid slow EC2 mirrors and bound each mirror attempt to 120 seconds.

if [ "$#" -eq 0 ]; then
  echo "Usage: $0 <pkg1> [pkg2 ...]" >&2
  exit 2
fi

SECONDS=0
missing=()
for pkg in "$@"; do
  if [[ "$pkg" != *=* ]] && dpkg-query -W -f='${Status}\n' "$pkg" 2>/dev/null | grep -q '^install ok installed$'; then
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
ready=()
fallback=()
for mirror in "${mirrors[@]}"; do
  if curl -4 -fsSL --connect-timeout 3 --max-time 5 -o /dev/null "${mirror}/dists/${codename}/InRelease"; then
    ready+=("$mirror")
  else
    fallback+=("$mirror")
  fi
done
ordered=()
if [ "${#ready[@]}" -gt 0 ]; then ordered+=("${ready[@]}"); fi
if [ "${#fallback[@]}" -gt 0 ]; then ordered+=("${fallback[@]}"); fi

for mirror in "${ordered[@]}"; do
  attempt_start=$SECONDS
  echo "apt-install: trying ${mirror} (codename=${codename})"
  sudo rm -f /etc/apt/sources.list
  sudo tee /etc/apt/sources.list.d/ubuntu.sources >/dev/null <<EOF
Types: deb
URIs: ${mirror}
Suites: ${codename} ${codename}-updates ${codename}-security
Components: main universe
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF

  if sudo timeout --kill-after=10 120 env DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 bash -euo pipefail -c '
    apt_opts=(
      -o Acquire::ForceIPv4=true -o Acquire::http::Timeout=15 -o Acquire::https::Timeout=15
      -o Acquire::Retries=1 -o Acquire::Languages=none
      -o Dpkg::Use-Pty=0 -o Dpkg::Options::=--force-unsafe-io
    )
    apt-get "${apt_opts[@]}" update
    apt-get "${apt_opts[@]}" install -y --no-install-recommends "$@"
  ' _ "${missing[@]}"; then
    echo "apt-install: installed (${missing[*]}) from ${mirror} in ${SECONDS}s"
    exit 0
  fi

  echo "apt-install: ${mirror} failed after $((SECONDS - attempt_start))s, trying next mirror" >&2
  sudo find /var/lib/apt/lists/partial -mindepth 1 -delete 2>/dev/null || true
done

echo "apt-install: all mirrors failed for (${missing[*]}) after ${SECONDS}s" >&2
exit 1
