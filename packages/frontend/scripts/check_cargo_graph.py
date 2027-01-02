#!/usr/bin/env python3
"""In-memory Cargo metadata graph verifier for `check-invariants.sh`.

Replaces ~28 sequential `cargo metadata --no-deps` workspace-root probes, ~32
sequential `cargo tree` dependency-isolation probes, and ~10 sequential
`rustup show active-toolchain` probes with a single metadata graph + parallel
toolchain check while keeping every invariant 100% rule-equivalent.
"""

from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib
from typing import Iterable

CFG_TOKEN = re.compile(r'"[^"]*"|[A-Za-z_][A-Za-z0-9_]*|[()=,]')

STATIC_TARGET_CFGS: dict[str, dict[str, set[str]]] = {
    "wasm32-unknown-unknown": {
        "target_arch": {"wasm32"},
        "target_os": {"unknown"},
        "target_family": {"wasm"},
        "target_vendor": {"unknown"},
        "target_env": {""},
        "target_endian": {"little"},
        "target_pointer_width": {"32"},
    },
    "aarch64-linux-android": {
        "target_arch": {"aarch64"},
        "target_os": {"android"},
        "target_family": {"unix"},
        "target_vendor": {"unknown"},
        "target_env": {""},
        "target_endian": {"little"},
        "target_pointer_width": {"64"},
        "unix": {""},
    },
    "x86_64-unknown-linux-gnu": {
        "target_arch": {"x86_64"},
        "target_os": {"linux"},
        "target_family": {"unix"},
        "target_vendor": {"unknown"},
        "target_env": {"gnu"},
        "target_endian": {"little"},
        "target_pointer_width": {"64"},
        "unix": {""},
    },
}


def parse_rustc_cfg(output: str) -> dict[str, set[str]]:
    """Parse `rustc --print cfg` lines into a `{key: {values}}` map."""
    cfg: dict[str, set[str]] = {}
    for raw in output.splitlines():
        line = raw.strip()
        if not line:
            continue
        if "=" in line:
            key, val = line.split("=", 1)
            key = key.strip()
            val = val.strip()
            if val.startswith('"') and val.endswith('"'):
                val = val[1:-1]
            cfg.setdefault(key, set()).add(val)
        else:
            cfg.setdefault(line, set()).add("")
    return cfg


def eval_target_cfg(
    target_expr: str | None,
    target_triple: str,
    cfg_map: dict[str, set[str]],
) -> bool:
    """Evaluate a Cargo dependency `target` string (`None`, triple, or `cfg(...)`)."""
    if not target_expr:
        return True
    expr = target_expr.strip()
    if not expr.startswith("cfg("):
        return expr == target_triple
    inner = expr[4:-1] if expr.endswith(")") else expr[4:]
    tokens = CFG_TOKEN.findall(inner)
    idx = 0

    def parse_expr() -> bool:
        nonlocal idx
        if idx >= len(tokens):
            return False
        tok = tokens[idx]
        if tok in ("all", "any", "not") and idx + 1 < len(tokens) and tokens[idx + 1] == "(":
            idx += 2
            args: list[bool] = []
            while idx < len(tokens) and tokens[idx] != ")":
                args.append(parse_expr())
                if idx < len(tokens) and tokens[idx] == ",":
                    idx += 1
            if idx < len(tokens) and tokens[idx] == ")":
                idx += 1
            if tok == "not":
                return not args[0] if args else False
            if tok == "all":
                return all(args)
            return any(args)
        idx += 1
        if idx + 1 < len(tokens) and tokens[idx] == "=":
            val_tok = tokens[idx + 1]
            idx += 2
            val = val_tok[1:-1] if val_tok.startswith('"') and val_tok.endswith('"') else val_tok
            return val in cfg_map.get(tok, set())
        return "" in cfg_map.get(tok, set())

    return parse_expr()


def _is_excluded(workspace_dir: Path, crate_dir: Path, excludes: Iterable[str]) -> bool:
    try:
        rel = crate_dir.relative_to(workspace_dir).as_posix()
    except ValueError:
        return False
    for pat in excludes:
        norm = pat.strip().rstrip("/")
        if not norm:
            continue
        if rel == norm or rel.startswith(norm + "/"):
            return True
    return False


def discover_workspace_root(crate_dir: Path) -> Path:
    """Replicate Cargo's workspace_root discovery for a crate directory."""
    cur = crate_dir.resolve()
    manifest_path = cur / "Cargo.toml"
    if manifest_path.is_file():
        data = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
        pkg_ws = data.get("package", {}).get("workspace")
        if isinstance(pkg_ws, str):
            return (cur / pkg_ws).resolve()
        if "workspace" in data:
            return cur
    for parent in cur.parents:
        parent_manifest = parent / "Cargo.toml"
        if not parent_manifest.is_file():
            continue
        data = tomllib.loads(parent_manifest.read_text(encoding="utf-8"))
        ws = data.get("workspace")
        if isinstance(ws, dict):
            excludes = ws.get("exclude", [])
            if isinstance(excludes, list) and _is_excluded(parent, cur, excludes):
                continue
            return parent.resolve()
    return cur


def verify_workspace_roots(
    client_meta: dict,
    legacy_meta: dict,
    expected_client_root: Path,
    expected_repo_root: Path,
    legacy_crates: list[Path],
) -> list[str]:
    """Verify Cargo workspace_root resolution for all client members and legacy crates."""
    errors: list[str] = []
    client_root_actual = Path(client_meta["workspace_root"]).resolve()
    if client_root_actual != expected_client_root:
        errors.append(
            f"Client workspace_root={client_root_actual}, expected {expected_client_root}"
        )
    legacy_root_actual = Path(legacy_meta["workspace_root"]).resolve()
    if legacy_root_actual != expected_repo_root:
        errors.append(
            f"Legacy workspace_root={legacy_root_actual}, expected {expected_repo_root}"
        )

    ws_ids = set(client_meta["workspace_members"])
    for pkg in client_meta["packages"]:
        if pkg["id"] not in ws_ids:
            continue
        member_dir = Path(pkg["manifest_path"]).resolve().parent
        resolved = discover_workspace_root(member_dir)
        if resolved != expected_client_root:
            errors.append(
                f"Client crate {pkg['name']} ({member_dir}) resolved workspace_root={resolved}, "
                f"expected {expected_client_root}"
            )

    legacy_ws_ids = set(legacy_meta["workspace_members"])
    legacy_member_dirs = {
        Path(pkg["manifest_path"]).resolve().parent
        for pkg in legacy_meta["packages"]
        if pkg["id"] in legacy_ws_ids
    }
    for legacy_dir in legacy_crates:
        resolved_dir = legacy_dir.resolve()
        resolved = discover_workspace_root(resolved_dir)
        if resolved != expected_repo_root:
            errors.append(
                f"Legacy crate ({legacy_dir}) resolved workspace_root={resolved}, "
                f"expected {expected_repo_root}"
            )
        elif resolved_dir != expected_repo_root and resolved_dir not in legacy_member_dirs:
            errors.append(
                f"Legacy crate ({legacy_dir}) is not a workspace member of {expected_repo_root}"
            )
    return errors


def check_active_toolchains(
    legacy_dirs: list[Path],
    legacy_channel: str,
    client_dirs: list[Path],
    client_channel: str,
) -> list[str]:
    """Verify `rustup show active-toolchain` in parallel across all legacy and client dirs."""
    tasks = [(d, legacy_channel) for d in legacy_dirs] + [(d, client_channel) for d in client_dirs]
    env = {k: v for k, v in os.environ.items() if k != "RUSTUP_TOOLCHAIN"}

    def probe(item: tuple[Path, str]) -> str | None:
        directory, expected = item
        proc = subprocess.run(
            ["rustup", "show", "active-toolchain"],
            cwd=directory,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            return f"rustup show active-toolchain failed in {directory}: {proc.stderr.strip()}"
        active = proc.stdout.strip()
        if expected not in active:
            return (
                f"Expected active rustup toolchain in {directory} to match {expected}, "
                f"got: {active}"
            )
        return None

    with ThreadPoolExecutor(max_workers=min(10, len(tasks))) as pool:
        results = list(pool.map(probe, tasks))
    return [err for err in results if err is not None]


def load_target_cfgs(
    host_triple: str, extra_targets: Iterable[str] = ()
) -> dict[str, dict[str, set[str]]]:
    """Query `rustc --print cfg` in parallel for host and extra targets."""
    targets = list(dict.fromkeys([host_triple, *extra_targets]))

    def probe(triple: str) -> tuple[str, dict[str, set[str]]]:
        cmd = ["rustc", "--print", "cfg"]
        if triple != host_triple:
            cmd += ["--target", triple]
        proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
        if proc.returncode == 0 and proc.stdout.strip():
            return triple, parse_rustc_cfg(proc.stdout)
        raise RuntimeError(f"rustc --print cfg failed for {triple}: {proc.stderr.strip()}")

    with ThreadPoolExecutor(max_workers=len(targets)) as pool:
        return dict(pool.map(probe, targets))


class CargoGraph:
    """Feature- and target-scoped normal/build dependency resolver over `cargo metadata`."""

    def __init__(
        self,
        metadata: dict,
        host_triple: str,
        host_cfg: dict[str, set[str]],
        extra_target_cfgs: dict[str, dict[str, set[str]]] | None = None,
    ) -> None:
        self.host_triple = host_triple
        self.target_cfgs: dict[str, dict[str, set[str]]] = dict(STATIC_TARGET_CFGS)
        if extra_target_cfgs:
            self.target_cfgs.update(extra_target_cfgs)
        self.target_cfgs[host_triple] = host_cfg

        self.packages: dict[str, dict] = {pkg["id"]: pkg for pkg in metadata["packages"]}
        self.proc_macro_ids: set[str] = {
            pkg["id"]
            for pkg in metadata["packages"]
            if any("proc-macro" in t.get("kind", ()) for t in pkg.get("targets", ()))
        }
        ws_ids = set(metadata["workspace_members"])
        self.workspace_by_name: dict[str, str] = {
            pkg["name"]: pkg["id"]
            for pkg in metadata["packages"]
            if pkg["id"] in ws_ids
        }
        self.resolve_deps: dict[str, list[dict]] = {}
        for node in metadata["resolve"]["nodes"]:
            self.resolve_deps[node["id"]] = node.get("deps", [])

    def _resolve_child_ids(
        self,
        parent_id: str,
        dep: dict,
        target_triple: str,
        cfg_map: dict[str, set[str]],
    ) -> list[str]:
        dep_name = dep["name"]
        dep_kind = dep.get("kind")
        want_extern = (dep.get("rename") or dep_name).replace("-", "_")
        exact: list[str] = []
        by_name: list[str] = []
        for rdep in self.resolve_deps.get(parent_id, []):
            cid = rdep["pkg"]
            cpkg = self.packages.get(cid)
            if cpkg is None or cpkg["name"] != dep_name:
                continue
            dep_kinds = rdep.get("dep_kinds", [])
            if dep_kinds:
                matched_kind = any(
                    dk.get("kind") == dep_kind
                    and eval_target_cfg(dk.get("target"), target_triple, cfg_map)
                    for dk in dep_kinds
                )
                if not matched_kind:
                    continue
            if rdep.get("name") == want_extern:
                exact.append(cid)
            else:
                by_name.append(cid)
        return exact or by_name

    def reachable_packages(
        self,
        root_name: str,
        *,
        target: str | None = None,
        features: Iterable[str] = (),
        all_features: bool = False,
        include_build: bool = False,
    ) -> set[tuple[str, str]]:
        """Return `(pkg_name, version)` pairs reachable from `root_name`."""
        root_id = self.workspace_by_name.get(root_name)
        if root_id is None:
            raise KeyError(f"Workspace package not found in metadata: {root_name}")
        target_triple = target or self.host_triple
        target_cfg_map = self.target_cfgs[target_triple]
        host_cfg_map = self.target_cfgs[self.host_triple]

        # Track `(pkg_id, on_host)`: proc-macro and build-dep subgraphs execute on the host target.
        root_on_host = root_id in self.proc_macro_ids or target_triple == self.host_triple
        active_nodes: set[tuple[str, bool]] = {(root_id, root_on_host)}
        active_feats: dict[tuple[str, bool], set[str]] = {(root_id, root_on_host): set()}
        enabled_opt_deps: dict[tuple[str, bool], set[str]] = {(root_id, root_on_host): set()}
        dep_extra_feats: dict[tuple[str, bool], dict[str, set[str]]] = {(root_id, root_on_host): {}}

        root_pkg = self.packages[root_id]
        if all_features:
            active_feats[(root_id, root_on_host)].update(root_pkg.get("features", {}).keys())
            for dep in root_pkg.get("dependencies", []):
                if dep.get("optional"):
                    enabled_opt_deps[(root_id, root_on_host)].add(dep.get("rename") or dep["name"])
        else:
            root_features = root_pkg.get("features", {})
            if "default" in root_features:
                active_feats[(root_id, root_on_host)].add("default")
            for feat in features:
                if not feat:
                    continue
                if feat not in root_features:
                    raise ValueError(f"Package `{root_name}` does not have feature `{feat}`")
                active_feats[(root_id, root_on_host)].add(feat)

        changed = True
        while changed:
            changed = False
            for node_key in list(active_nodes):
                pkg_id, on_host = node_key
                eff_triple = self.host_triple if on_host else target_triple
                eff_cfg = host_cfg_map if on_host else target_cfg_map
                pkg = self.packages[pkg_id]
                feat_map: dict[str, list[str]] = pkg.get("features", {})
                opt_dep_keys = {
                    d.get("rename") or d["name"]
                    for d in pkg.get("dependencies", [])
                    if d.get("optional")
                }
                feats = active_feats.setdefault(node_key, set())
                opt_deps = enabled_opt_deps.setdefault(node_key, set())
                passed_feats = dep_extra_feats.setdefault(node_key, {})

                # Expand feature definitions on this package.
                queue = list(feats)
                seen_in_pass: set[str] = set()
                while queue:
                    f = queue.pop()
                    if f in seen_in_pass:
                        continue
                    seen_in_pass.add(f)
                    for item in feat_map.get(f, ()):
                        if item.startswith("dep:"):
                            dep_key = item[4:]
                            if dep_key not in opt_deps:
                                opt_deps.add(dep_key)
                                changed = True
                        elif "?/" in item:
                            dep_key, sub_feat = item.split("?/", 1)
                            bucket = passed_feats.setdefault(dep_key, set())
                            if sub_feat not in bucket:
                                bucket.add(sub_feat)
                                changed = True
                        elif "/" in item:
                            dep_key, sub_feat = item.split("/", 1)
                            if dep_key in opt_dep_keys:
                                if dep_key not in opt_deps:
                                    opt_deps.add(dep_key)
                                    changed = True
                                if dep_key in feat_map and dep_key not in feats:
                                    feats.add(dep_key)
                                    queue.append(dep_key)
                                    changed = True
                            bucket = passed_feats.setdefault(dep_key, set())
                            if sub_feat not in bucket:
                                bucket.add(sub_feat)
                                changed = True
                        else:
                            if item not in feats:
                                feats.add(item)
                                queue.append(item)
                                changed = True

                # Traverse active normal (and optionally build) dependencies.
                for dep in pkg.get("dependencies", []):
                    kind = dep.get("kind")
                    if kind == "dev":
                        continue
                    if kind == "build" and not include_build:
                        continue
                    dep_triple = self.host_triple if kind == "build" else eff_triple
                    dep_cfg = host_cfg_map if kind == "build" else eff_cfg
                    if not eval_target_cfg(dep.get("target"), dep_triple, dep_cfg):
                        continue
                    dep_key = dep.get("rename") or dep["name"]
                    if dep.get("optional") and dep_key not in opt_deps:
                        continue
                    for cid in self._resolve_child_ids(pkg_id, dep, dep_triple, dep_cfg):
                        child_on_host = on_host or kind == "build" or cid in self.proc_macro_ids
                        child_key = (cid, child_on_host)
                        if child_key not in active_nodes:
                            active_nodes.add(child_key)
                            changed = True
                        cfeats = active_feats.setdefault(child_key, set())
                        cpkg_feats = self.packages[cid].get("features", {})
                        if dep.get("uses_default_features", True) and "default" in cpkg_feats:
                            if "default" not in cfeats:
                                cfeats.add("default")
                                changed = True
                        for df in dep.get("features", ()):
                            if df not in cfeats:
                                cfeats.add(df)
                                changed = True
                        for pf in passed_feats.get(dep_key, ()):
                            if pf not in cfeats:
                                cfeats.add(pf)
                                changed = True

        return {(self.packages[pid]["name"], self.packages[pid]["version"]) for pid, _ in active_nodes}


def verify_tree_invariants(graph: CargoGraph) -> list[str]:
    """Run all playground font, block-search, native-audio, and telemetry tree invariants."""
    errors: list[str] = []
    wasm = "wasm32-unknown-unknown"

    def names(
        pkg: str,
        *,
        target: str | None = None,
        features: tuple[str, ...] = (),
        all_features: bool = False,
        include_build: bool = False,
    ) -> set[str]:
        return {
            name
            for name, _ in graph.reachable_packages(
                pkg,
                target=target,
                features=features,
                all_features=all_features,
                include_build=include_build,
            )
        }

    def reject(
        forbidden: set[str],
        pkg: str,
        *,
        target: str | None = None,
        features: tuple[str, ...] = (),
        all_features: bool = False,
    ) -> None:
        found = sorted(forbidden & names(pkg, target=target, features=features, all_features=all_features))
        if found:
            t_desc = f"--target {target} " if target else ""
            f_desc = " --all-features" if all_features else (f" --features {','.join(features)}" if features else "")
            errors.append(f"cargo tree {t_desc}-p {pkg}{f_desc} must not have: {' '.join(found)}")

    def require(
        needed: str,
        pkg: str,
        msg: str,
        *,
        target: str | None = None,
    ) -> None:
        if needed not in names(pkg, target=target):
            errors.append(msg)

    # 1. Playground Wasm skrifa single-version invariant.
    skrifa_versions = sorted(
        {ver for name, ver in graph.reachable_packages("playground", target=wasm) if name == "skrifa"}
    )
    if len(skrifa_versions) != 1:
        errors.append(
            f"Expected one skrifa version in the playground Wasm dependencies, found: {' '.join(skrifa_versions)}"
        )

    # 2. Block search dependency isolation.
    index_pkgs = {"memory-indexer", "pinyin", "zstd-rs", "jieba-rs"}
    c_toolchain_pkgs = {"jieba-rs", "zstd-sys", "include-flate"}
    reject(index_pkgs, "blocksuite-preview", target=wasm, all_features=True)
    reject(index_pkgs, "playground", target=wasm)
    reject({"memory-indexer"}, "affine-desktop", target=wasm)
    reject({"memory-indexer"}, "affine-web-desktop-host", target=wasm)
    reject({"memory-indexer"}, "affine-client")
    reject({"memory-indexer"}, "affine-mobile")
    reject({"memory-indexer"}, "affine-mobile", target=wasm)
    reject(c_toolchain_pkgs, "affine-block-search", features=("index",))
    reject(c_toolchain_pkgs, "affine-block-search", features=("index", "pinyin"))
    reject({"pinyin"}, "affine-block-search", features=("index",))
    reject({"pinyin"}, "affine-client", features=("block-search",))
    reject({"pinyin"}, "affine-mobile", features=("block-search",))
    for host in ("affine-desktop-host", "affine-ios-host", "affine-android-host"):
        reject(c_toolchain_pkgs, host)
        require("memory-indexer", host, f"{host} must have memory-indexer for block search")
    for mobile_host in ("affine-ios-host", "affine-android-host"):
        reject({"pinyin"}, mobile_host)
    require("pinyin", "affine-desktop-host", "affine-desktop-host must have pinyin for block search")
    worker_forbidden = {
        "ui",
        "ui-kit",
        "ui-i18n",
        "affine-i18n",
        "playground",
        "affine-desktop",
        "affine-client",
        "affine-store",
        "wgpu",
        "telemetry",
    } | c_toolchain_pkgs
    reject(worker_forbidden, "affine-web-search-worker", target=wasm)
    require(
        "memory-indexer",
        "affine-web-search-worker",
        "affine-web-search-worker must have memory-indexer for block search",
        target=wasm,
    )
    require(
        "pinyin",
        "affine-web-search-worker",
        "affine-web-search-worker must have pinyin for block search",
        target=wasm,
    )

    # 3. Native-audio dependency isolation.
    audio_pkgs = {"affine-native-audio", "symphonia", "symphonia-core", "opus-pure"}
    reject(audio_pkgs, "affine-web-desktop-host", target=wasm)
    reject(audio_pkgs, "playground", target=wasm)
    reject(audio_pkgs, "playground")
    reject(audio_pkgs, "affine-desktop", target=wasm)
    reject(audio_pkgs, "affine-desktop")
    reject(audio_pkgs, "affine-mobile")
    reject(audio_pkgs, "affine-mobile", target=wasm)
    reject(audio_pkgs, "affine-android-host")
    reject(audio_pkgs, "affine-android-host", target="aarch64-linux-android")
    reject(audio_pkgs, "affine-desktop-host", target="x86_64-unknown-linux-gnu")
    reject(audio_pkgs, "affine-web-search-worker", target=wasm)

    # 4. Telemetry zero-dependency invariant (normal + build).
    telemetry_pkgs = sorted(names("telemetry", include_build=True))
    if telemetry_pkgs != ["telemetry"]:
        errors.append(f"telemetry must have no dependencies, found: {' '.join(telemetry_pkgs)}")

    return errors


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print("usage: check_cargo_graph.py <workspace-roots|toolchains|tree-invariants> ...", file=sys.stderr)
        return 2
    cmd = argv[1]
    if cmd == "workspace-roots":
        client_meta = json.loads(Path(argv[2]).read_text(encoding="utf-8"))
        legacy_meta = json.loads(Path(argv[3]).read_text(encoding="utf-8"))
        expected_client_root = Path(argv[4]).resolve()
        expected_repo_root = Path(argv[5]).resolve()
        legacy_crates = [Path(p) for p in argv[6:]]
        errors = verify_workspace_roots(
            client_meta, legacy_meta, expected_client_root, expected_repo_root, legacy_crates
        )
    elif cmd == "toolchains":
        legacy_channel = argv[2]
        client_channel = argv[3]
        sep = argv.index("--")
        legacy_dirs = [Path(p) for p in argv[4:sep]]
        client_dirs = [Path(p) for p in argv[sep + 1 :]]
        errors = check_active_toolchains(legacy_dirs, legacy_channel, client_dirs, client_channel)
    elif cmd == "tree-invariants":
        full_meta = json.loads(Path(argv[2]).read_text(encoding="utf-8"))
        host_triple = argv[3]
        cfgs = load_target_cfgs(
            host_triple,
            ("wasm32-unknown-unknown", "aarch64-linux-android", "x86_64-unknown-linux-gnu"),
        )
        graph = CargoGraph(full_meta, host_triple, cfgs[host_triple], extra_target_cfgs=cfgs)
        errors = verify_tree_invariants(graph)
    else:
        print(f"ERROR: Unknown subcommand: {cmd}", file=sys.stderr)
        return 2

    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
