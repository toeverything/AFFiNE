#!/usr/bin/env bash
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
output=${1:?Pass an output directory}
mkdir -p "$output"
output=$(cd "$output" && pwd)
staging=$(mktemp -d)
trap 'rm -rf "$staging"' EXIT

name="affine-selfhost-$(node -p 'process.platform + "-" + process.arch')"
root="$staging/$name"
server="$root/packages/backend/server"
native="$root/packages/backend/native"
mkdir -p "$root/bin" "$server/dist" "$server/static/admin" \
  "$server/static/mobile" "$native" "$root/packages/common"

cp LICENSE LICENSE-MIT extensions/selfhost-deploy/{DEPLOYMENT.md,launch.mjs} "$root/"
cp extensions/selfhost-deploy/affine "$root/bin/"
cp "$(node -p 'process.execPath')" "$root/bin/node"
cp extensions/opencode-worker/dist/affine-opencode-worker "$root/bin/"
chmod +x "$root/bin/affine"

cp -R node_modules "$root/"
cp -R packages/common/s3-compat "$root/packages/common/"
cp packages/backend/native/{LICENSE,index.js,package.json,server-native.node} "$native/"
cp packages/backend/server/{LICENSE,package.json,schema.prisma} "$server/"
cp -R packages/backend/server/{scripts,migrations} "$server/"
cp packages/backend/server/dist/{main.js,main.js.map} "$server/dist/"
if [[ -d packages/backend/server/node_modules ]]; then
  cp -R packages/backend/server/node_modules "$server/"
fi

rsync -a --exclude=/admin --exclude=/mobile packages/frontend/apps/web/dist/ "$server/static/"
rsync -a packages/frontend/admin/dist/ "$server/static/admin/"
rsync -a packages/frontend/apps/mobile/dist/ "$server/static/mobile/"

"$root/bin/node" -e 'require(process.argv[1])' "$native/server-native.node"
test -f "$server/static/selfhost.html"
test -f "$server/static/admin/selfhost.html"
test -f "$server/static/mobile/selfhost.html"
test -x "$root/bin/affine-opencode-worker"

tar -C "$staging" -czf "$output/$name.tar.gz" "$name"
(
  cd "$output"
  shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256"
)
