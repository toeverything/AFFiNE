#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$ROOT/../.." && pwd)"
cd "$ROOT"

fail() {
  echo "ERROR: $*" >&2
  exit 1
}

echo "==> Enumerating client Cargo workspace members via cargo metadata"
# Files, not environment variables: Linux limits one variable to 128 KiB, and the metadata
# grows with the member count and the checkout path.
TMP_DIR=$(mktemp -d)
PENDING_PIDS=()
reap_bg() {
  local pid=$1
  local rc=0
  wait "$pid" || rc=$?
  local next=()
  local p
  for p in "${PENDING_PIDS[@]+"${PENDING_PIDS[@]}"}"; do
    [ "$p" = "$pid" ] || next+=("$p")
  done
  PENDING_PIDS=("${next[@]+"${next[@]}"}")
  return "$rc"
}
cleanup() {
  trap - EXIT INT TERM
  local pid
  for pid in "${PENDING_PIDS[@]+"${PENDING_PIDS[@]}"}"; do
    kill "$pid" 2>/dev/null || true
  done
  for pid in "${PENDING_PIDS[@]+"${PENDING_PIDS[@]}"}"; do
    wait "$pid" 2>/dev/null || true
  done
  rm -rf "$TMP_DIR"
}
trap 'exit 130' INT
trap 'exit 143' TERM
trap cleanup EXIT
WORKSPACE_JSON_FILE="$TMP_DIR/workspace-all-features.json"
NATIVE_GRAPH_FILE="$TMP_DIR/native-graph.json"
WASM_GRAPH_FILE="$TMP_DIR/wasm-graph.json"
LEGACY_WORKSPACE_JSON_FILE="$TMP_DIR/legacy-workspace.json"
NATIVE_TARGET=$(rustc -vV | sed -n 's/^host: //p')
ROOT_CHANNEL=$(awk -F'"' '/^channel[[:space:]]*=/{print $2; exit}' "$REPO_ROOT/rust-toolchain.toml")
CLIENT_CHANNEL=$(awk -F'"' '/^channel[[:space:]]*=/{print $2; exit}' "$ROOT/rust-toolchain.toml")

# Launch independent read-only metadata, toolchain, link-args, and Node checks in parallel;
# outputs are replayed in deterministic section order below.
CARGO_ENCODED_RUSTFLAGS="" cargo metadata --manifest-path "$ROOT/Cargo.toml" --locked --all-features --format-version 1 >"$WORKSPACE_JSON_FILE" 2>"$TMP_DIR/meta-full.err" &
PID_FULL=$!; PENDING_PIDS+=("$PID_FULL")
CARGO_ENCODED_RUSTFLAGS="" cargo metadata --manifest-path "$ROOT/Cargo.toml" --locked --format-version 1 --filter-platform "$NATIVE_TARGET" >"$NATIVE_GRAPH_FILE" 2>"$TMP_DIR/meta-native.err" &
PID_NATIVE=$!; PENDING_PIDS+=("$PID_NATIVE")
CARGO_ENCODED_RUSTFLAGS="" cargo metadata --manifest-path "$ROOT/Cargo.toml" --locked --format-version 1 --filter-platform wasm32-unknown-unknown >"$WASM_GRAPH_FILE" 2>"$TMP_DIR/meta-wasm.err" &
PID_WASM=$!; PENDING_PIDS+=("$PID_WASM")
CARGO_ENCODED_RUSTFLAGS="" cargo metadata --manifest-path "$REPO_ROOT/Cargo.toml" --locked --no-deps --format-version 1 >"$LEGACY_WORKSPACE_JSON_FILE" 2>"$TMP_DIR/meta-legacy.err" &
PID_LEGACY=$!; PENDING_PIDS+=("$PID_LEGACY")
node --test "$REPO_ROOT/scripts/ci/client-compat.test.mjs" >"$TMP_DIR/client-compat-test.log" 2>&1 &
PID_COMPAT_TEST=$!; PENDING_PIDS+=("$PID_COMPAT_TEST")
node "$REPO_ROOT/scripts/ci/client-compat.mjs" --zero-ai >"$TMP_DIR/zero-ai.log" 2>&1 &
PID_ZERO_AI=$!; PENDING_PIDS+=("$PID_ZERO_AI")
node "$REPO_ROOT/scripts/ci/check-l0-tier-a.mjs" >"$TMP_DIR/l0-tier-a.log" 2>&1 &
PID_L0=$!; PENDING_PIDS+=("$PID_L0")
node "$SCRIPT_DIR/check-snapshot-prefixes.mjs" --source-only >"$TMP_DIR/snapshots.log" 2>&1 &
PID_SNAP=$!; PENDING_PIDS+=("$PID_SNAP")
(
  set -e
  node --test "$REPO_ROOT/packages/ui/i18n/scripts/generate-i18n.test.mjs"
  node "$REPO_ROOT/packages/ui/i18n/scripts/generate-i18n.mjs" --check \
    --dir "$REPO_ROOT/packages/common/i18n/locales" \
    --out "$REPO_ROOT/packages/common/i18n/catalog.rs" \
    --namespace common,shell,doc,settings,cloud,collab,desktop,mobile
  node "$REPO_ROOT/packages/ui/i18n/scripts/generate-i18n.mjs" --check --source-only \
    --dir "$REPO_ROOT/blocksuite/crates/editor/locales" \
    --out "$REPO_ROOT/blocksuite/crates/editor/catalog.rs" \
    --namespace editor
) >"$TMP_DIR/i18n.log" 2>&1 &
PID_I18N=$!; PENDING_PIDS+=("$PID_I18N")
(
  set -e
  node --test "$SCRIPT_DIR/check-i18n-literals.test.mjs"
  node "$SCRIPT_DIR/check-i18n-literals.mjs"
) >"$TMP_DIR/i18n-literals.log" 2>&1 &
PID_I18N_LIT=$!; PENDING_PIDS+=("$PID_I18N_LIT")
node --test "$REPO_ROOT/scripts/riir/"*.test.mjs >"$TMP_DIR/riir.log" 2>&1 &
PID_RIIR=$!; PENDING_PIDS+=("$PID_RIIR")
CARGO_ENCODED_RUSTFLAGS="" cargo rustc -p ui-tokens --lib --profile test -- -C metadata="linkcheck-$$" --print link-args >"$TMP_DIR/link-args.log" 2>&1 &
PID_LINK=$!; PENDING_PIDS+=("$PID_LINK")
(
  set -e
  python3 -B "$SCRIPT_DIR/rust_sloc_test.py"
  python3 -B "$SCRIPT_DIR/rust_sloc.py" "$REPO_ROOT/packages/ui/ui/src" >"$TMP_DIR/ui-sloc.txt"
) >"$TMP_DIR/ui-sloc.log" 2>&1 &
PID_UI_SLOC=$!; PENDING_PIDS+=("$PID_UI_SLOC")
(
  set -e
  command -v rustup >/dev/null 2>&1 || { echo "ERROR: rustup is required to verify active toolchains" >&2; exit 1; }
  python3 -B "$SCRIPT_DIR/check_cargo_graph.py" toolchains \
    "$ROOT_CHANNEL" \
    "$CLIENT_CHANNEL" \
    "$REPO_ROOT/packages/frontend/native" \
    "$REPO_ROOT/packages/frontend/mobile-native" \
    "$REPO_ROOT/packages/frontend/apps/ios/App" \
    "$REPO_ROOT/packages/frontend/apps/android/App" \
    -- \
    "$REPO_ROOT/packages/frontend" \
    "$REPO_ROOT/packages/ui" \
    "$REPO_ROOT/blocksuite/crates" \
    "$REPO_ROOT/packages/common/store" \
    "$REPO_ROOT/packages/common/i18n" \
    "$REPO_ROOT/packages/common/telemetry"
) >"$TMP_DIR/toolchains.log" 2>&1 &
PID_TC=$!; PENDING_PIDS+=("$PID_TC")

reap_bg "$PID_FULL" || { cat "$TMP_DIR/meta-full.err" >&2; fail "cargo metadata (full client workspace) failed"; }
python3 -B "$SCRIPT_DIR/check_cargo_graph.py" tree-invariants "$WORKSPACE_JSON_FILE" "$NATIVE_TARGET" >"$TMP_DIR/tree-invariants.log" 2>&1 &
PID_TREE=$!; PENDING_PIDS+=("$PID_TREE")
reap_bg "$PID_NATIVE" || { cat "$TMP_DIR/meta-native.err" >&2; fail "cargo metadata (native platform) failed"; }
reap_bg "$PID_WASM" || { cat "$TMP_DIR/meta-wasm.err" >&2; fail "cargo metadata (wasm32 platform) failed"; }
reap_bg "$PID_LEGACY" || { cat "$TMP_DIR/meta-legacy.err" >&2; fail "cargo metadata (legacy root workspace) failed"; }

MEMBER_LINES=$(
  WORKSPACE_JSON_FILE="$WORKSPACE_JSON_FILE" REPO_ROOT="$REPO_ROOT" python3 - <<'PY'
import json
import os
from pathlib import Path

meta = json.loads(Path(os.environ["WORKSPACE_JSON_FILE"]).read_text())
repo_root = Path(os.environ["REPO_ROOT"]).resolve()
ws_ids = set(meta["workspace_members"])
members = {}
for pkg in meta["packages"]:
    if pkg["id"] in ws_ids:
        manifest = Path(pkg["manifest_path"]).resolve()
        members[pkg["name"]] = manifest.parent

if len(members) < 3:
    raise SystemExit(f"Expected at least 3 client workspace members, found {len(members)}: {members}")

expected_core = {
    "ui": (repo_root / "packages/ui/ui").resolve(),
    "blocksuite-playground-doc": (repo_root / "blocksuite/crates/doc").resolve(),
    "playground": (repo_root / "blocksuite/crates/playground").resolve(),
}
for name, expected_dir in expected_core.items():
    actual_dir = members.get(name)
    if actual_dir != expected_dir:
        raise SystemExit(
            f"Expected core client member {name} at {expected_dir}, found {actual_dir}"
        )

for name in sorted(members):
    print(f"{name}\t{members[name]}")
PY
)

echo "Client workspace members:"
echo "$MEMBER_LINES"

# Launch Rust module structure & LOC check in the background now that MEMBER_LINES is ready.
WORKSPACE_JSON_FILE="$WORKSPACE_JSON_FILE" SCRIPT_DIR="$SCRIPT_DIR" MEMBER_LINES="$MEMBER_LINES" REPO_ROOT="$REPO_ROOT" python3 -B - <<'PY' >"$TMP_DIR/mod-loc.log" 2>&1 &
import json
import os
import re
import sys
from pathlib import Path

sys.path.insert(0, os.environ["SCRIPT_DIR"])
from rust_sloc import find_impl_self_types, find_test_only_module_files, strip_cfg_test_mods

# M04: production single-file non-test LOC policy:
# - <= 800: clean
# - 801..=1200 (or <= 1500 when listed in HIGH_COHESION_LOC_ALLOWLIST): soft warning only
# - > hard ceiling: error
SOFT_LOC_TARGET = 800
HARD_LOC_CEILING = 1200
HIGH_COHESION_LOC_ALLOWLIST: dict[str, int] = {}

# Dual guardrail: monotonic non-increasing cross-file `impl` fan-out ratchet for god-structs.
IMPL_FANOUT_CEILINGS = {
    "PlaygroundView": 207,
    "DesktopShellView": 105,
    "Overlays": 54,
    "MobileShellView": 52,
}

repo_root = Path(os.environ["REPO_ROOT"]).resolve()
meta = json.loads(Path(os.environ["WORKSPACE_JSON_FILE"]).read_text(encoding="utf-8"))
ws_ids = set(meta["workspace_members"])
non_shipping_target_kinds = {"test", "bench", "example"}
shipping_target_roots: set[Path] = set()
for pkg in meta["packages"]:
    if pkg["id"] not in ws_ids:
        continue
    for target in pkg.get("targets", ()):
        kinds = set(target.get("kind", ()))
        if kinds and kinds.isdisjoint(non_shipping_target_kinds):
            src_path = target.get("src_path")
            if src_path:
                shipping_target_roots.add(Path(src_path).resolve())

errors = []
warnings = []
impl_fanout_files: dict[str, set[str]] = {name: set() for name in IMPL_FANOUT_CEILINGS}
roots = []
for line in os.environ["MEMBER_LINES"].splitlines():
    if not line.strip():
        continue
    name, dir_path = line.split("\t", 1)
    if name == "ui":
        continue
    src_dir = Path(dir_path) / "src"
    if src_dir.is_dir():
        roots.append(src_dir)

if len(roots) < 2:
    print(f"ERROR: Expected at least 2 non-vendored client crate src roots, found {roots}", file=sys.stderr)
    sys.exit(1)

for src_root in roots:
    rs_files = sorted(src_root.rglob("*.rs"))
    contents = {p.resolve(): p.read_text(encoding="utf-8") for p in rs_files}
    declared_modules = set()
    for entry in ("lib.rs", "main.rs"):
        if (src_root / entry).exists():
            declared_modules.add((src_root / entry).resolve())
    for bin_file in (src_root / "bin").glob("*.rs") if (src_root / "bin").exists() else []:
        declared_modules.add(bin_file.resolve())
    for bin_main in (src_root / "bin").glob("*/main.rs") if (src_root / "bin").exists() else []:
        declared_modules.add(bin_main.resolve())
    test_only_files = find_test_only_module_files(
        rs_files,
        read_fn=lambda path: contents[path],
        shipping_roots=declared_modules | shipping_target_roots,
    )

    mod_decl_re = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;")
    for p in rs_files:
        resolved = p.resolve()
        text = contents[resolved]
        parent = p.parent
        for line in text.splitlines():
            m = mod_decl_re.match(line)
            if m:
                mod_name = m.group(1)
                base_dir = parent if p.name in ("lib.rs", "main.rs", "mod.rs") else parent / p.stem
                cand_file = base_dir / f"{mod_name}.rs"
                cand_mod = base_dir / mod_name / "mod.rs"
                if cand_file.exists():
                    declared_modules.add(cand_file.resolve())
                if cand_mod.exists():
                    declared_modules.add(cand_mod.resolve())

        if p.name not in ("lib.rs", "main.rs", "mod.rs") and (parent / p.stem).is_dir():
            errors.append(f"{p}: coexists beside directory {parent / p.stem}/; move into {parent / p.stem}/mod.rs")

        if resolved not in test_only_files:
            non_test = strip_cfg_test_mods(text)
            non_test_lines = non_test.splitlines()
            for lineno, line in enumerate(non_test_lines, 1):
                if "super::super::" in line:
                    errors.append(f"{p}:{lineno}: forbidden `super::super::` outside `mod tests`")

            rel_repo = resolved.relative_to(repo_root).as_posix()
            for self_type in find_impl_self_types(non_test):
                if self_type in impl_fanout_files:
                    impl_fanout_files[self_type].add(rel_repo)

            actual_non_test = sum(1 for line in non_test_lines if line != "<TEST>")
            hard_ceiling = HIGH_COHESION_LOC_ALLOWLIST.get(rel_repo, HARD_LOC_CEILING)
            if actual_non_test > hard_ceiling:
                errors.append(
                    f"{p}: {actual_non_test} non-test lines exceeds hard ceiling of {hard_ceiling}"
                )
            elif actual_non_test > SOFT_LOC_TARGET:
                warnings.append(
                    f"{p}: {actual_non_test} non-test lines exceeds soft target of {SOFT_LOC_TARGET} "
                    f"(hard ceiling {hard_ceiling})"
                )

    for p in rs_files:
        if p.resolve() not in declared_modules:
            errors.append(f"{p}: orphaned .rs file not declared by any `mod <name>;`")

for name, ceiling in IMPL_FANOUT_CEILINGS.items():
    actual = len(impl_fanout_files[name])
    if actual > ceiling:
        errors.append(
            f"impl fan-out ratchet violated for {name}: {actual} non-test files exceeds ceiling of {ceiling}"
        )

for w in warnings:
    print(f"WARN: {w}")
if errors:
    for e in errors:
        print(f"ERROR: {e}", file=sys.stderr)
    sys.exit(1)
fanout_summary = ", ".join(
    f"{name}={len(impl_fanout_files[name])}/{ceiling}"
    for name, ceiling in IMPL_FANOUT_CEILINGS.items()
)
print(f"Rust module structure & LOC checks passed (impl fan-out: {fanout_summary}).")
PY
PID_MOD_LOC=$!; PENDING_PIDS+=("$PID_MOD_LOC")

echo "==> Checking normal dependency graphs, client wire isolation, and zero assistant terms"
(
  node "$REPO_ROOT/scripts/ci/client-compat.mjs" "$NATIVE_GRAPH_FILE" "$NATIVE_TARGET"
  node "$REPO_ROOT/scripts/ci/client-compat.mjs" "$WASM_GRAPH_FILE" wasm32-unknown-unknown
)
reap_bg "$PID_COMPAT_TEST" || { cat "$TMP_DIR/client-compat-test.log" >&2; fail "client-compat.test.mjs failed"; }
cat "$TMP_DIR/client-compat-test.log"
reap_bg "$PID_ZERO_AI" || { cat "$TMP_DIR/zero-ai.log" >&2; fail "client-compat.mjs --zero-ai failed"; }
cat "$TMP_DIR/zero-ai.log"
reap_bg "$PID_L0" || { cat "$TMP_DIR/l0-tier-a.log" >&2; fail "check-l0-tier-a.mjs failed"; }
cat "$TMP_DIR/l0-tier-a.log"

echo "==> Checking test targets that require the harness feature"
WORKSPACE_JSON_FILE="$WORKSPACE_JSON_FILE" REPO_ROOT="$REPO_ROOT" python3 - <<'PY'
import json
import os
import re
from pathlib import Path

meta = json.loads(Path(os.environ["WORKSPACE_JSON_FILE"]).read_text())
repo_root = Path(os.environ["REPO_ROOT"]).resolve()
members = set(meta["workspace_members"])
target_kinds = {"bin", "test", "example", "bench"}
cfg_attribute = re.compile(r"#\s*!?\s*\[\s*cfg\s*\((.*?)\)\s*\]", re.DOTALL)
harness_feature = re.compile(r'\bfeature\s*=\s*"harness"')
test_alternative = re.compile(r"\bany\s*\(\s*test\s*,")

targets = set()
integration_tests = set()
for pkg in meta["packages"]:
    if pkg["id"] not in members:
        continue
    for target in pkg["targets"]:
        if "harness" in target.get("required-features", []):
            for kind in target_kinds.intersection(target["kind"]):
                targets.add((pkg["name"], kind, target["name"]))
    test_dir = Path(pkg["manifest_path"]).parent / "tests"
    for path in test_dir.rglob("*.rs"):
        if any(
            harness_feature.search(cfg) and not test_alternative.search(cfg)
            for cfg in cfg_attribute.findall(path.read_text(encoding="utf-8"))
        ):
            integration_tests.add(path.relative_to(repo_root).as_posix())

expected_targets = {
    ("playground", "bin", "bs-harness"),
    ("affine-desktop", "bin", "desktop-harness"),
    ("affine-mobile", "bin", "mobile-harness"),
}
expected_integration_tests = {
    "packages/ui/ui/tests/metal_atlas_fence.rs",
    "packages/ui/ui/tests/ui_harness_integration/main.rs",
}
if targets != expected_targets or integration_tests != expected_integration_tests:
    for label, actual, expected in (
        ("Cargo targets", targets, expected_targets),
        ("integration test files", integration_tests, expected_integration_tests),
    ):
        for entry in sorted(actual - expected):
            print(f"ERROR: Added harness {label}: {entry}")
        for entry in sorted(expected - actual):
            print(f"ERROR: Removed harness {label}: {entry}")
    raise SystemExit("Update the harness test commands in .github/workflows/native-playground.yml and these lists.")
PY

echo "==> Checking four-domain toolchain, rustfmt, and AGENTS.md alignment and legacy guards"
CLIENT_TREES=(
  "$REPO_ROOT/packages/frontend"
  "$REPO_ROOT/packages/ui"
  "$REPO_ROOT/blocksuite/crates"
  "$REPO_ROOT/packages/common/store"
  "$REPO_ROOT/packages/common/i18n"
  "$REPO_ROOT/packages/common/telemetry"
)

for tree in "${CLIENT_TREES[@]}"; do
  [ -d "$tree" ] || fail "Missing client domain directory $tree"
  [ -f "$tree/rust-toolchain.toml" ] || fail "Missing $tree/rust-toolchain.toml"
  [ -f "$tree/rustfmt.toml" ] || fail "Missing $tree/rustfmt.toml"
  [ -f "$tree/AGENTS.md" ] || fail "Missing $tree/AGENTS.md"
  [ -f "$tree/CLAUDE.md" ] || fail "Missing $tree/CLAUDE.md"
  cmp -s "$ROOT/rust-toolchain.toml" "$tree/rust-toolchain.toml" \
    || fail "$tree/rust-toolchain.toml differs from packages/frontend/rust-toolchain.toml"
  cmp -s "$ROOT/rustfmt.toml" "$tree/rustfmt.toml" \
    || fail "$tree/rustfmt.toml differs from packages/frontend/rustfmt.toml"
done

for legacy_dir in \
  "$REPO_ROOT/packages/frontend/native" \
  "$REPO_ROOT/packages/frontend/mobile-native" \
  "$REPO_ROOT/packages/frontend/apps"; do
  [ -f "$legacy_dir/rust-toolchain.toml" ] || fail "Missing legacy guard $legacy_dir/rust-toolchain.toml"
  cmp -s "$REPO_ROOT/rust-toolchain.toml" "$legacy_dir/rust-toolchain.toml" \
    || fail "$legacy_dir/rust-toolchain.toml must match root rust-toolchain.toml"
done

for legacy_fmt_dir in \
  "$REPO_ROOT/packages/frontend/native" \
  "$REPO_ROOT/packages/frontend/mobile-native"; do
  [ -f "$legacy_fmt_dir/rustfmt.toml" ] || fail "Missing legacy guard $legacy_fmt_dir/rustfmt.toml"
  cmp -s "$REPO_ROOT/rustfmt.toml" "$legacy_fmt_dir/rustfmt.toml" \
    || fail "$legacy_fmt_dir/rustfmt.toml must match root rustfmt.toml"
done

echo "==> Checking Cargo workspace_root resolution for client and legacy crates"
EXPECTED_CLIENT_ROOT="$(cd "$ROOT" && pwd -P)"
EXPECTED_REPO_ROOT="$(cd "$REPO_ROOT" && pwd -P)"
python3 -B "$SCRIPT_DIR/check_cargo_graph_test.py"
python3 -B "$SCRIPT_DIR/check_cargo_graph.py" workspace-roots \
  "$WORKSPACE_JSON_FILE" \
  "$LEGACY_WORKSPACE_JSON_FILE" \
  "$EXPECTED_CLIENT_ROOT" \
  "$EXPECTED_REPO_ROOT" \
  "$REPO_ROOT" \
  "$REPO_ROOT/packages/frontend/native" \
  "$REPO_ROOT/packages/frontend/mobile-native" \
  "$REPO_ROOT/packages/frontend/native/nbstore" \
  "$REPO_ROOT/packages/frontend/native/schema" \
  "$REPO_ROOT/packages/frontend/native/sqlite_v1"

echo "==> Checking four-domain acyclic dependency rules (default-deny DAG)"
WORKSPACE_JSON_FILE="$WORKSPACE_JSON_FILE" REPO_ROOT="$REPO_ROOT" python3 - <<'PY'
import json
import os
from pathlib import Path

UI_ALL = {"packages/ui/tokens", "packages/ui/ui", "packages/ui/kit"}
# Locale data, plural rules, and the text pools of generated catalogs: a sink with no edges.
UI_I18N = "packages/ui/i18n"
# The texts of the AFFiNE shells. BlockSuite crates must not read them.
PRODUCT_I18N = "packages/common/i18n"
BS_LOWER = {"blocksuite/crates/doc", "blocksuite/crates/preview", "blocksuite/crates/editor"}
# The headless screenshot runner: only harness builds of the app shells use it.
UI_HARNESS = "packages/ui/harness"
# Domain-neutral fact and frame collection: a leaf with no edges.
TELEMETRY = "packages/common/telemetry"

ALLOWED_DEPS = {
    "packages/ui/tokens": set(),
    UI_I18N: set(),
    "packages/ui/ui": {"packages/ui/tokens", TELEMETRY},
    "packages/ui/kit": {"packages/ui/tokens", "packages/ui/ui"},
    UI_HARNESS: {"packages/ui/tokens", "packages/ui/ui", TELEMETRY},
    TELEMETRY: set(),
    "blocksuite/crates/doc": set(),
    "blocksuite/crates/preview": {"packages/ui/tokens", "packages/ui/ui", "blocksuite/crates/doc"},
    "blocksuite/crates/editor": UI_ALL | {UI_I18N, "blocksuite/crates/doc", "blocksuite/crates/preview"},
    "blocksuite/crates/playground": UI_ALL | BS_LOWER | {UI_HARNESS, UI_I18N, TELEMETRY},
    "blocksuite/crates/oracle": UI_ALL | BS_LOWER | {UI_I18N},
    "packages/common/store": {"blocksuite/crates/doc"},
    PRODUCT_I18N: {UI_I18N},
    "packages/frontend/legacy-import": {"blocksuite/crates/doc", "packages/common/store"},
    "packages/frontend/block-search": {"blocksuite/crates/doc"},
    "packages/frontend/client": UI_ALL | BS_LOWER | {
        UI_I18N,
        "packages/common/store",
        "packages/frontend/block-search",
        "packages/frontend/legacy-import",
    },
    "packages/frontend/compat-v027": {
        "packages/common/store",
        "packages/frontend/client",
    },
    "packages/frontend/mobile": UI_ALL | BS_LOWER | {
        UI_HARNESS,
        UI_I18N,
        PRODUCT_I18N,
        TELEMETRY,
        "blocksuite/crates/playground",
        "packages/common/store",
        "packages/frontend/legacy-import",
        "packages/frontend/client",
    },
    "packages/frontend/desktop": UI_ALL | BS_LOWER | {
        UI_HARNESS,
        UI_I18N,
        PRODUCT_I18N,
        TELEMETRY,
        "blocksuite/crates/playground",
        "packages/common/store",
        "packages/frontend/legacy-import",
        "packages/frontend/client",
    },
    "packages/frontend/native-audio": {"blocksuite/crates/editor"},
}

MOBILE_CLOUD = "packages/frontend/hosts/mobile-cloud"
WEB_DESKTOP = "packages/frontend/hosts/web-desktop"
NATIVE_DESKTOP = "packages/frontend/hosts/desktop"
NATIVE_AUDIO = "packages/frontend/native-audio"
COMPAT = "packages/frontend/compat-v027"
SEARCH_WORKER = "packages/frontend/hosts/web-search-worker"
ALLOWED_DEPS[MOBILE_CLOUD] = {"packages/common/store"}
# The Web Desktop search worker has no UI: it holds only the block index and the document reader.
ALLOWED_DEPS[SEARCH_WORKER] = {"packages/frontend/block-search", "blocksuite/crates/doc"}

HOST_ALLOWED = UI_ALL | BS_LOWER | {
    UI_I18N,
    PRODUCT_I18N,
    "blocksuite/crates/playground",
    "packages/common/store",
    "packages/frontend/legacy-import",
    "packages/frontend/client",
    "packages/frontend/mobile",
    "packages/frontend/desktop",
}


def is_allowed_edge(src_rel: str, dep_rel: str) -> bool:
    if src_rel == dep_rel:
        return True
    if src_rel in (MOBILE_CLOUD, SEARCH_WORKER):
        return dep_rel in ALLOWED_DEPS[src_rel]
    if src_rel == WEB_DESKTOP:
        return dep_rel in HOST_ALLOWED - {"packages/frontend/mobile"} or dep_rel == COMPAT
    if src_rel == NATIVE_DESKTOP:
        return dep_rel in HOST_ALLOWED - {"packages/frontend/mobile", MOBILE_CLOUD} or dep_rel in {COMPAT, NATIVE_AUDIO}
    if src_rel.startswith("packages/frontend/hosts/"):
        parts = src_rel.split("/")
        if len(parts) == 4 and parts[3]:
            return (
                dep_rel in HOST_ALLOWED
                or (
                    parts[3] in {"ios", "android"}
                    and dep_rel in {MOBILE_CLOUD, "packages/frontend/compat-v027"}
                )
                or (parts[3] == "ios" and dep_rel == NATIVE_AUDIO)
            )
        return False
    allowed = ALLOWED_DEPS.get(src_rel)
    if allowed is None:
        return False
    return dep_rel in allowed


POSITIVE_FIXTURES = [
    (WEB_DESKTOP, COMPAT),
    (WEB_DESKTOP, "packages/frontend/desktop"),
    (NATIVE_DESKTOP, COMPAT),
    (NATIVE_DESKTOP, "packages/frontend/desktop"),
    (NATIVE_DESKTOP, "packages/common/store"),
    (NATIVE_DESKTOP, "packages/ui/ui"),
    (NATIVE_DESKTOP, NATIVE_AUDIO),
    (NATIVE_AUDIO, "blocksuite/crates/editor"),
    ("packages/frontend/hosts/android", MOBILE_CLOUD),
    ("packages/frontend/hosts/ios", MOBILE_CLOUD),
    (MOBILE_CLOUD, "packages/common/store"),
    (SEARCH_WORKER, "packages/frontend/block-search"),
    (SEARCH_WORKER, "blocksuite/crates/doc"),
    ("packages/ui/kit", "packages/ui/ui"),
    (UI_HARNESS, "packages/ui/ui"),
    ("packages/frontend/desktop", UI_HARNESS),
    ("blocksuite/crates/editor", "blocksuite/crates/preview"),
    ("blocksuite/crates/playground", "blocksuite/crates/doc"),
    ("packages/common/store", "blocksuite/crates/doc"),
    ("packages/frontend/mobile", "packages/frontend/client"),
    ("packages/frontend/hosts/ios", "packages/frontend/mobile"),
    ("packages/frontend/hosts/android", "packages/frontend/compat-v027"),
    ("packages/frontend/compat-v027", "packages/frontend/client"),
    ("blocksuite/crates/editor", UI_I18N),
    ("blocksuite/crates/playground", UI_I18N),
    (PRODUCT_I18N, UI_I18N),
    ("packages/frontend/desktop", PRODUCT_I18N),
    ("packages/frontend/mobile", PRODUCT_I18N),
    ("packages/frontend/hosts/ios", PRODUCT_I18N),
    (WEB_DESKTOP, UI_I18N),
    ("packages/ui/ui", TELEMETRY),
    (UI_HARNESS, TELEMETRY),
    ("blocksuite/crates/playground", TELEMETRY),
    ("packages/frontend/desktop", TELEMETRY),
    ("packages/frontend/mobile", TELEMETRY),
]
NEGATIVE_FIXTURES = [
    (SEARCH_WORKER, "packages/ui/ui"),
    (SEARCH_WORKER, "blocksuite/crates/playground"),
    (SEARCH_WORKER, "packages/frontend/desktop"),
    (SEARCH_WORKER, "packages/frontend/client"),
    (SEARCH_WORKER, "packages/common/store"),
    ("packages/frontend/desktop", SEARCH_WORKER),
    (WEB_DESKTOP, SEARCH_WORKER),
    (WEB_DESKTOP, "packages/frontend/mobile"),
    (WEB_DESKTOP, MOBILE_CLOUD),
    (WEB_DESKTOP, "packages/frontend/hosts/ios"),
    (WEB_DESKTOP, "packages/frontend/hosts/android"),
    (WEB_DESKTOP, NATIVE_AUDIO),
    ("packages/frontend/hosts/android", NATIVE_AUDIO),
    ("packages/frontend/desktop", NATIVE_AUDIO),
    ("blocksuite/crates/playground", NATIVE_AUDIO),
    (NATIVE_AUDIO, "packages/frontend/desktop"),
    (NATIVE_DESKTOP, "packages/frontend/mobile"),
    (NATIVE_DESKTOP, MOBILE_CLOUD),
    (NATIVE_DESKTOP, WEB_DESKTOP),
    (NATIVE_DESKTOP, "packages/frontend/hosts/ios"),
    ("packages/frontend/desktop", NATIVE_DESKTOP),
    ("packages/frontend/client", MOBILE_CLOUD),
    ("packages/frontend/mobile", MOBILE_CLOUD),
    ("packages/frontend/desktop", MOBILE_CLOUD),
    ("packages/frontend/hosts/web", MOBILE_CLOUD),
    (MOBILE_CLOUD, "packages/frontend/hosts/ios"),
    (MOBILE_CLOUD, "packages/frontend/hosts/android"),
    (MOBILE_CLOUD, "packages/frontend/hosts/web"),
    (MOBILE_CLOUD, "packages/frontend/compat-v027"),
    (MOBILE_CLOUD, "packages/frontend/client"),
    ("packages/ui/ui", "packages/ui/kit"),
    ("packages/ui/ui", UI_HARNESS),
    ("packages/ui/kit", UI_HARNESS),
    (UI_HARNESS, "packages/ui/kit"),
    (UI_HARNESS, "blocksuite/crates/playground"),
    ("packages/ui/kit", "blocksuite/crates/doc"),
    ("blocksuite/crates/doc", "blocksuite/crates/preview"),
    ("blocksuite/crates/preview", "blocksuite/crates/editor"),
    ("packages/common/store", "blocksuite/crates/editor"),
    ("packages/common/store", "packages/ui/ui"),
    ("packages/frontend/client", "packages/frontend/mobile"),
    ("packages/frontend/mobile", "packages/frontend/hosts/ios"),
    ("packages/frontend/mobile", "packages/frontend/desktop"),
    ("packages/frontend/hosts/ios", "packages/frontend/hosts/android"),
    ("packages/frontend/unregistered", "packages/ui/ui"),
    ("packages/frontend/client", "packages/frontend/compat-v027"),
    ("packages/frontend/desktop", "packages/frontend/compat-v027"),
    ("packages/frontend/hosts/web", "packages/frontend/compat-v027"),
    ("blocksuite/crates/editor", PRODUCT_I18N),
    ("blocksuite/crates/playground", PRODUCT_I18N),
    (UI_I18N, "packages/ui/tokens"),
    (UI_I18N, PRODUCT_I18N),
    (PRODUCT_I18N, "blocksuite/crates/doc"),
    (PRODUCT_I18N, "packages/frontend/client"),
    (PRODUCT_I18N, "packages/ui/ui"),
    ("packages/ui/kit", UI_I18N),
    ("packages/ui/ui", UI_I18N),
    ("packages/frontend/client", PRODUCT_I18N),
    (SEARCH_WORKER, UI_I18N),
    (MOBILE_CLOUD, PRODUCT_I18N),
    (SEARCH_WORKER, TELEMETRY),
    ("blocksuite/crates/doc", TELEMETRY),
    ("packages/frontend/block-search", TELEMETRY),
    (TELEMETRY, "packages/ui/tokens"),
    (TELEMETRY, "packages/ui/ui"),
]

for s_rel, d_rel in POSITIVE_FIXTURES:
    if not is_allowed_edge(s_rel, d_rel):
        raise SystemExit(f"DAG self-test failed: expected {s_rel} -> {d_rel} to be allowed")
for s_rel, d_rel in NEGATIVE_FIXTURES:
    if is_allowed_edge(s_rel, d_rel):
        raise SystemExit(f"DAG self-test failed: expected {s_rel} -> {d_rel} to be rejected")

meta = json.loads(Path(os.environ["WORKSPACE_JSON_FILE"]).read_text())
repo_root = Path(os.environ["REPO_ROOT"]).resolve()
ws_ids = set(meta["workspace_members"])

pkg_rel = {}
for pkg in meta["packages"]:
    if pkg["id"] in ws_ids:
        rel_dir = Path(pkg["manifest_path"]).resolve().parent.relative_to(repo_root).as_posix()
        pkg_rel[pkg["name"]] = rel_dir

errors = []
for pkg in meta["packages"]:
    if pkg["id"] not in ws_ids:
        continue
    src_name = pkg["name"]
    src_rel = pkg_rel[src_name]
    if src_rel not in ALLOWED_DEPS and not (
        src_rel.startswith("packages/frontend/hosts/") and len(src_rel.split("/")) == 4
    ):
        errors.append(
            f"{src_name} ({src_rel}) is not registered in check-invariants.sh ALLOWED_DEPS"
        )
        continue
    for dep in pkg.get("dependencies", []):
        dep_name = dep["name"]
        if dep_name not in pkg_rel:
            continue
        dep_rel = pkg_rel[dep_name]
        if (src_rel == "packages/frontend/compat-v027"
            and dep_rel == "blocksuite/crates/doc"
            and dep.get("kind") == "dev"):
            continue
        if not is_allowed_edge(src_rel, dep_rel):
            errors.append(f"{src_name} ({src_rel}) must not depend on {dep_name} ({dep_rel})")

if errors:
    for e in errors:
        print(f"ERROR: {e}")
    raise SystemExit(1)
print("Four-domain default-deny dependency DAG check (with self-tests) passed.")
PY

echo "==> Checking active rustup toolchain for legacy (1.97.1) and client (1.98.1) directories"
reap_bg "$PID_TC" || { cat "$TMP_DIR/toolchains.log" >&2; fail "active rustup toolchain check failed"; }
cat "$TMP_DIR/toolchains.log"

echo "==> Checking zero internal proc-macro crates"
if grep -rn 'proc-macro\s*=\s*true' "$ROOT/Cargo.toml" 2>/dev/null; then
  fail "Internal proc-macro crates are forbidden in the client workspace"
fi
while IFS=$'\t' read -r pkg_name member_dir; do
  if grep -rn 'proc-macro\s*=\s*true' "$member_dir/Cargo.toml" 2>/dev/null; then
    fail "Internal proc-macro crates are forbidden ($pkg_name)"
  fi
done <<< "$MEMBER_LINES"

UI_DIR="$REPO_ROOT/packages/ui/ui"
UI_KIT_DIR="$REPO_ROOT/packages/ui/kit"
UI_TOKENS_DIR="$REPO_ROOT/packages/ui/tokens"
UI_I18N_DIR="$REPO_ROOT/packages/ui/i18n"
DOC_DIR="$REPO_ROOT/blocksuite/crates/doc"
EDITOR_DIR="$REPO_ROOT/blocksuite/crates/editor"
PLAYGROUND_DIR="$REPO_ROOT/blocksuite/crates/playground"

echo "==> Checking packages/ui/tokens self-contained isolation (no frontend/ or blocksuite)"
if grep -rniE 'frontend/|blocksuite' "$UI_TOKENS_DIR/src" 2>/dev/null; then
  fail "packages/ui/tokens/src must stay self-contained without frontend/ or blocksuite references"
fi
LEGACY_FONTS_DIR="$REPO_ROOT/packages/frontend/component/src/fonts"
if [ -d "$LEGACY_FONTS_DIR" ]; then
  for rel in \
    "inter/Inter-VariableFont_slnt,wght.ttf" \
    "ibm-plex-mono/IBMPlexMono-Regular.ttf" \
    "ibm-plex-mono/IBMPlexMono-Bold.ttf" \
    "ibm-plex-mono/IBMPlexMono-Italic.ttf" \
    "ibm-plex-mono/IBMPlexMono-BoldItalic.ttf"; do
    if [ -f "$LEGACY_FONTS_DIR/$rel" ]; then
      cmp -s "$UI_TOKENS_DIR/fonts/$rel" "$LEGACY_FONTS_DIR/$rel" \
        || fail "packages/ui/tokens/fonts/$rel drifted from $LEGACY_FONTS_DIR/$rel"
    fi
  done
fi

echo "==> Checking packages/ui/ui domain isolation (no blocksuite/affine words)"
if grep -rniE '\b(blocksuite|affine)\b' "$UI_DIR/src" "$UI_DIR/Cargo.toml" 2>/dev/null; then
  fail "packages/ui/ui must not reference BlockSuite or AFFiNE domain terms"
fi

echo "==> Checking packages/ui/i18n domain isolation (no blocksuite/affine words)"
if grep -rniE '\b(blocksuite|affine)\b' "$UI_I18N_DIR/src" "$UI_I18N_DIR/scripts" "$UI_I18N_DIR/Cargo.toml" 2>/dev/null; then
  fail "packages/ui/i18n must not reference BlockSuite or AFFiNE domain terms"
fi

echo "==> Checking packages/ui/kit domain isolation and logical-geometry guard"
if grep -rniE '\b(blocksuite|affine)\b' "$UI_KIT_DIR/src" "$UI_KIT_DIR/Cargo.toml" 2>/dev/null; then
  fail "packages/ui/kit must not reference BlockSuite or AFFiNE domain terms"
fi
if grep -rnE '\.(left|right|pl|pr|ml|mr|border_l|border_r)(_[0-9a-z_]+)?\s*\(' "$UI_KIT_DIR/src" --include='*.rs' 2>/dev/null; then
  fail "packages/ui/kit/src must use logical inline geometry instead of physical left/right layout helpers"
fi

echo "==> Checking blocksuite/crates/doc GUI isolation and forbid(unsafe_code)"
if grep -rnE '^\s*(ui|wgpu|objc2|web-sys)\b' "$DOC_DIR/Cargo.toml" 2>/dev/null; then
  fail "blocksuite/crates/doc must not depend on GUI/platform crates (ui, wgpu, objc2, web-sys)"
fi
if ! grep -q '#!\[forbid(unsafe_code)\]' "$DOC_DIR/src/lib.rs"; then
  fail "blocksuite/crates/doc/src/lib.rs must declare #![forbid(unsafe_code)]"
fi

echo "==> Checking blocksuite/crates/preview zero host-font scanning"
if grep -rn 'load_system_fonts' "$REPO_ROOT/blocksuite/crates/preview/src" 2>/dev/null; then
  fail "load_system_fonts is forbidden in blocksuite/crates/preview/src"
fi

echo "==> Checking no wall-clock calls outside packages/ui/ui/src/platform"
WALL_CLOCK_HITS=""
while IFS=$'\t' read -r _pkg_name member_dir; do
  if [ -d "$member_dir/src" ]; then
    hits=$(
      grep -rnE '(Instant::now|SystemTime::now|Zoned::now|Timestamp::now)\s*\(' "$member_dir/src" \
        --include='*.rs' \
        | grep -v "^$UI_DIR/src/platform/" \
        || true
    )
    if [ -n "$hits" ]; then
      WALL_CLOCK_HITS="${WALL_CLOCK_HITS}${hits}"$'\n'
    fi
  fi
done <<< "$MEMBER_LINES"
if [ -n "$WALL_CLOCK_HITS" ]; then
  echo "$WALL_CLOCK_HITS" >&2
  fail "Instant::now() / SystemTime::now() / Zoned::now() / Timestamp::now() is forbidden outside packages/ui/ui/src/platform/"
fi

echo "==> Checking zero tester branches inside shipping editor, playground, desktop, and mobile view modules"
DESKTOP_DIR="$REPO_ROOT/packages/frontend/desktop"
MOBILE_DIR="$REPO_ROOT/packages/frontend/mobile"
for view_dir in "$EDITOR_DIR" "$PLAYGROUND_DIR" "$DESKTOP_DIR" "$MOBILE_DIR"; do
  if [ ! -d "$view_dir/src" ]; then
    continue
  fi
  if grep -rn 'is_headless' "$view_dir/src" 2>/dev/null; then
    fail "is_headless branches are forbidden in $view_dir/src"
  fi
done
python3 - "$EDITOR_DIR" "$PLAYGROUND_DIR" "$DESKTOP_DIR" "$MOBILE_DIR" <<'PY'
from __future__ import annotations
import re
import sys
from pathlib import Path

CFG_START = re.compile(r"#\s*(?P<inner>!\s*)?\[\s*cfg\s*\(|\bcfg\s*!\s*\(")
HARNESS = re.compile(r'\bfeature\s*=\s*"harness"')
TEST = re.compile(r"\btest\b")
MOD_ITEM = re.compile(r"\s*(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(?:r#)?\w+\s*([{;])")
ATTR_START = re.compile(r"\s*#\s*\[")
ATTR_END = re.compile(r"\s*\]")
LEXEME = re.compile(
    r'//[^\n]*|/\*|(?<!\w)(?:br|cr|r)(?P<hashes>\#*)"'
    r'|"(?:\\[\s\S]|[^"\\])*"'
    r"|'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|[^\n])|[^'\\\n])'"
)
BLOCK_COMMENT = re.compile(r"/\*|\*/")
MASK = re.compile(r"[^\n]")

def rust_code(src: str) -> str:
    """Mask comments and literals without changing source offsets."""
    parts = []
    pos = 0
    while token := LEXEME.search(src, pos):
        start, end = token.span()
        parts.append(src[pos:start])
        text = token.group()
        replacement = ""
        if text == "/*":
            depth = 1
            for delimiter in BLOCK_COMMENT.finditer(src, end):
                depth += 1 if delimiter.group() == "/*" else -1
                if depth == 0:
                    end = delimiter.end()
                    break
            else:
                end = len(src)
        elif not text.startswith("//"):
            # Keep the feature name so cfg checks can still see it.
            hashes = token.group("hashes")
            if hashes is not None:
                close = '"' + hashes
                close_at = src.find(close, end)
                if close_at != -1 and src[end:close_at] == "harness" and text.startswith("r"):
                    replacement = '"harness"'
                end = len(src) if close_at == -1 else close_at + len(close)
            elif text == '"harness"':
                replacement = text
            if not replacement:
                replacement = "_"
        parts.append(replacement + MASK.sub(" ", src[start + len(replacement):end]))
        pos = end
    parts.append(src[pos:])
    return "".join(parts)

def matching_delimiter(code: str, start: int, opening: str, closing: str) -> int:
    depth = 0
    for i in range(start, len(code)):
        if code[i] == opening:
            depth += 1
        elif code[i] == closing:
            depth -= 1
            if depth == 0:
                return i
    return len(code)

def module_item(code: str, after_attr: int) -> re.Match | None:
    while attr := ATTR_START.match(code, after_attr):
        after_attr = matching_delimiter(code, attr.end() - 1, "[", "]") + 1
    return MOD_ITEM.match(code, after_attr)

def tester_branches(src: str, *, playground_lib: bool):
    code = rust_code(src)
    pos = 0
    while match := CFG_START.search(code, pos):
        pos = match.end()
        end = matching_delimiter(code, pos - 1, "(", ")")
        pred = " ".join(code[pos:end].split())
        is_macro = match.group().startswith("cfg")
        if HARNESS.search(pred):
            yield match.start(), end + 1
            continue
        if not TEST.search(pred):
            continue
        attr_end = None if is_macro or match.group("inner") else ATTR_END.match(code, end + 1)
        mod = module_item(code, attr_end.end()) if attr_end else None
        if not is_macro and pred.removesuffix(",").rstrip() == "test":
            if mod and mod.group(1) == "{":
                pos = matching_delimiter(code, mod.end() - 1, "{", "}") + 1
            continue
        # The same bridge state modules serve Wasm and native unit tests. Scan their sources
        # as usual.
        if (playground_lib and mod and attr_end and mod.start() == attr_end.end()
                and src[pos:end] == 'any(target_family = "wasm", test)'
                and code[mod.start():mod.end()].strip() == "mod wasm_state;"):
            continue
        if is_macro or re.match(r"any\s*\(", pred) or (mod and mod.group(1) == ";"):
            yield match.start(), end + 1

src_dirs = [Path(view_dir) / "src" for view_dir in sys.argv[1:]]
for src_dir in src_dirs:
    if not src_dir.is_dir():
        sys.exit(f"ERROR: Missing required view source directory: {src_dir}")

hits = []
for src_dir in src_dirs:
    for path in sorted(src_dir.rglob("*.rs")):
        rel = path.relative_to(src_dir).as_posix()
        if rel.startswith("bin/"):
            continue
        src = path.read_text(encoding="utf-8")
        if "cfg" not in src:
            continue
        playground_lib = src_dir == src_dirs[1] and rel == "lib.rs"
        for start, end in tester_branches(src, playground_lib=playground_lib):
            # The harness imports this fixture from the editor.
            if (src_dir == src_dirs[0] and rel == "rich_text/mod.rs"
                    and src.startswith('#[cfg(feature = "harness")]\npub fn sample_paragraph(', start)):
                continue
            line = src.count("\n", 0, start) + 1
            hits.append(f"{path}:{line}: {' '.join(src[start:end].split())}")

if hits:
    print("\n".join(hits), file=sys.stderr)
    print("ERROR: Inline harness/test cfg branches are forbidden in shipping view modules", file=sys.stderr)
    sys.exit(1)
PY

echo "==> Checking TOPBAR_HEIGHT single-source check in blocksuite/crates/playground/src"
PLAYGROUND_DIR="$PLAYGROUND_DIR" python3 - <<'PY'
import os
import re
import sys
from pathlib import Path

root = Path(os.environ["PLAYGROUND_DIR"]) / "src"

def strip_cfg_test(text: str) -> list[str]:
    lines = text.splitlines()
    out = []
    i = 0
    n = len(lines)
    while i < n:
        s = lines[i].strip()
        if s == "#[cfg(test)]" and i + 1 < n and re.match(r"^(pub(\([^)]*\))?\s+)?mod\s+\w+\s*\{", lines[i + 1].strip()):
            depth = 0
            started = False
            out.append("")
            i += 1
            while i < n:
                line = lines[i]
                if "{" in line:
                    started = True
                depth += line.count("{") - line.count("}")
                out.append("")
                i += 1
                if started and depth <= 0:
                    break
            continue
        out.append(lines[i])
        i += 1
    return out

errors = []
for p in sorted(root.rglob("*.rs")):
    rel = p.relative_to(root).as_posix()
    if rel.startswith("bin/") or "test" in p.name:
        continue
    for lineno, line in enumerate(strip_cfg_test(p.read_text(encoding="utf-8")), 1):
        code = line.split("//", 1)[0]
        if "TOPBAR_HEIGHT" not in code:
            continue
        if rel == "lib.rs" and "pub use blocksuite_editor::" in code or (rel == "lib.rs" and lineno <= 12):
            continue
        if rel == "embedded.rs":
            continue
        errors.append(f"{rel}:{lineno}: direct TOPBAR_HEIGHT reference outside embedded.rs::topbar_height(): {line.strip()}")

if errors:
    for e in errors:
        print(f"ERROR: {e}", file=sys.stderr)
    sys.exit(1)
print("Playground TOPBAR_HEIGHT single-source check passed.")
PY

echo "==> Checking Rust module structure, visibility, orphaned files, and per-file LOC"
reap_bg "$PID_MOD_LOC" || { cat "$TMP_DIR/mod-loc.log" >&2; fail "Rust module structure & LOC checks failed"; }
cat "$TMP_DIR/mod-loc.log"

echo "==> Checking packages/ui/ui SLOC ceiling"
reap_bg "$PID_UI_SLOC" || { cat "$TMP_DIR/ui-sloc.log" >&2; fail "packages/ui/ui SLOC check failed"; }
cat "$TMP_DIR/ui-sloc.log"
# M05: raised from 71400 to 75000 while keeping the gate and zero-business-term checks intact.
# Further ceiling raises are permitted only when sinking shared UI primitives into packages/ui/ui
# yields >= 2x net SLOC reduction across the workspace.
UI_SLOC_CEILING=75000
read -r UI_RAW_LOC UI_EXCLUDED_SLOC UI_SLOC < "$TMP_DIR/ui-sloc.txt"
echo "packages/ui/ui/src raw lines: $UI_RAW_LOC, excluded test/harness-module SLOC: $UI_EXCLUDED_SLOC, shipping UI_SLOC: $UI_SLOC (ceiling: $UI_SLOC_CEILING)"
if [ "$UI_SLOC" -gt "$UI_SLOC_CEILING" ]; then
  fail "packages/ui/ui/src shipping UI_SLOC ($UI_SLOC) exceeds ceiling ($UI_SLOC_CEILING)"
fi

echo "==> Checking the playground Wasm font dependencies"
echo "==> Checking block search dependency isolation"
echo "==> Checking native-audio dependency isolation"
echo "==> Checking that telemetry has no dependencies"
reap_bg "$PID_TREE" || { cat "$TMP_DIR/tree-invariants.log" >&2; fail "Cargo tree dependency isolation check failed"; }
cat "$TMP_DIR/tree-invariants.log"

echo "==> Checking workflow YAML validity"
if [ -f "$REPO_ROOT/.github/workflows/native-playground.yml" ] && [ -f "$REPO_ROOT/.github/workflows/build-test.yml" ]; then
  if python3 -c "import yaml" 2>/dev/null; then
    python3 -c "
import yaml, sys
for p in sys.argv[1:]:
    with open(p) as f:
        yaml.safe_load(f)
    print('YAML OK:', p)
" "$REPO_ROOT/.github/workflows/build-test.yml" "$REPO_ROOT/.github/workflows/native-playground.yml"
  elif command -v ruby >/dev/null 2>&1; then
    ruby -ryaml -e 'ARGV.each { |p| YAML.load_file(p); puts "YAML OK: #{p}" }' \
      "$REPO_ROOT/.github/workflows/build-test.yml" "$REPO_ROOT/.github/workflows/native-playground.yml"
  else
    fail "Neither python3-yaml nor ruby is available to validate workflow YAML files"
  fi
fi

echo "==> Checking CARGO_ENCODED_RUSTFLAGS isolation (no leaked root NAPI linker flags)"
# The dependency-free `ui-tokens` test executable links quickly from a cold cache.
if ! reap_bg "$PID_LINK"; then
  cat "$TMP_DIR/link-args.log" >&2
  fail "cargo rustc link-args check failed"
fi
LINK_LOG=$(cat "$TMP_DIR/link-args.log")
if ! grep -qE '(cc|clang|gcc|ld|lld|"[^"]*ui_tokens|ui_tokens)' <<<"$LINK_LOG"; then
  echo "$LINK_LOG" >&2
  fail "cargo rustc did not emit a linker invocation (cache bypass failed)"
fi
if grep -qE '(-all_load|-undefined[ ,]+dynamic_lookup|-z[ ,]+nodelete)' <<<"$LINK_LOG"; then
  echo "$LINK_LOG" >&2
  fail "Detected leaked root NAPI linker flags in rustc invocation"
fi

echo "==> Checking snapshot prefix liveness and runtime .id() usage"
reap_bg "$PID_SNAP" || { cat "$TMP_DIR/snapshots.log" >&2; fail "check-snapshot-prefixes.mjs failed"; }
cat "$TMP_DIR/snapshots.log"

echo "==> Checking text catalogs against their locale files"
reap_bg "$PID_I18N" || { cat "$TMP_DIR/i18n.log" >&2; fail "generate-i18n check failed"; }
cat "$TMP_DIR/i18n.log"

echo "==> Checking hardcoded English UI literals ratchet"
reap_bg "$PID_I18N_LIT" || { cat "$TMP_DIR/i18n-literals.log" >&2; fail "check-i18n-literals check failed"; }
cat "$TMP_DIR/i18n-literals.log"

echo "==> Checking onboarding.zip include_bytes! single non-wasm invariant (Q-INV-1)"
REPO_ROOT="$REPO_ROOT" python3 - <<'PY'
import os
import re
from pathlib import Path

repo_root = Path(os.environ["REPO_ROOT"]).resolve()
matches = []
pattern = re.compile(r"include_bytes!\s*\([^)]*onboarding\.zip[^)]*\)")
cfg_re = re.compile(r'#\s*\[\s*cfg\s*\(\s*not\s*\(\s*target_family\s*=\s*"wasm"\s*\)\s*\)\s*\]')

for path in (repo_root / "packages").rglob("*.rs"):
    text = path.read_text(encoding="utf-8")
    for m in pattern.finditer(text):
        rel = path.relative_to(repo_root).as_posix()
        line_no = text.count("\n", 0, m.start()) + 1
        prefix = text[max(0, m.start() - 240):m.start()]
        guarded = bool(cfg_re.search(prefix))
        matches.append((rel, line_no, guarded))

if len(matches) != 1:
    raise SystemExit(
        f"Expected exactly 1 include_bytes! for onboarding.zip, found {len(matches)}: {matches}"
    )
rel, line_no, guarded = matches[0]
if not rel.startswith("packages/frontend/client/src/onboarding/"):
    raise SystemExit(
        f"onboarding.zip include_bytes! must live in packages/frontend/client/src/onboarding/, found {rel}:{line_no}"
    )
if not guarded:
    raise SystemExit(
        f"onboarding.zip include_bytes! at {rel}:{line_no} must be guarded by #[cfg(not(target_family = \"wasm\"))]"
    )
print(f"Verified single non-wasm onboarding.zip include_bytes! at {rel}:{line_no}")
PY

echo "==> Checking RIIR parity harness tests"
reap_bg "$PID_RIIR" || { cat "$TMP_DIR/riir.log" >&2; fail "RIIR parity harness tests failed"; }
cat "$TMP_DIR/riir.log"

echo "All invariants passed."
