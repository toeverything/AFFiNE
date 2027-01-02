#!/usr/bin/env python3
"""Unit tests for `check_cargo_graph.py`."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from check_cargo_graph import (
    CargoGraph,
    STATIC_TARGET_CFGS,
    discover_workspace_root,
    eval_target_cfg,
    parse_rustc_cfg,
    verify_tree_invariants,
    verify_workspace_roots,
)


class CargoGraphTests(unittest.TestCase):
    def test_eval_target_cfg_expressions(self) -> None:
        wasm_cfg = STATIC_TARGET_CFGS["wasm32-unknown-unknown"]
        linux_cfg = STATIC_TARGET_CFGS["x86_64-unknown-linux-gnu"]
        self.assertTrue(eval_target_cfg(None, "wasm32-unknown-unknown", wasm_cfg))
        self.assertTrue(eval_target_cfg("wasm32-unknown-unknown", "wasm32-unknown-unknown", wasm_cfg))
        self.assertFalse(eval_target_cfg("wasm32-unknown-unknown", "x86_64-unknown-linux-gnu", linux_cfg))
        self.assertTrue(eval_target_cfg('cfg(target_arch = "wasm32")', "wasm32-unknown-unknown", wasm_cfg))
        self.assertFalse(eval_target_cfg('cfg(not(target_family = "wasm"))', "wasm32-unknown-unknown", wasm_cfg))
        self.assertTrue(eval_target_cfg('cfg(all(unix, not(target_os = "macos")))', "x86_64-unknown-linux-gnu", linux_cfg))
        self.assertFalse(eval_target_cfg('cfg(any(target_os = "ios", target_os = "macos"))', "x86_64-unknown-linux-gnu", linux_cfg))
        # Bare flag check: `target_os` has key=value entries, NOT a bare `target_os` flag.
        self.assertFalse(eval_target_cfg("cfg(target_os)", "x86_64-unknown-linux-gnu", linux_cfg))
        self.assertTrue(eval_target_cfg("cfg(not(target_os))", "x86_64-unknown-linux-gnu", linux_cfg))
        self.assertTrue(eval_target_cfg("cfg(unix)", "x86_64-unknown-linux-gnu", linux_cfg))

    def test_parse_rustc_cfg(self) -> None:
        cfg = parse_rustc_cfg('target_arch="aarch64"\ntarget_os="macos"\nunix\n')
        self.assertEqual(cfg["target_arch"], {"aarch64"})
        self.assertEqual(cfg["target_os"], {"macos"})
        self.assertIn("unix", cfg)

    def test_discover_workspace_root_respects_exclude(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td).resolve()
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["sub/legacy"]\n', encoding="utf-8")
            (root / "sub").mkdir()
            (root / "sub" / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["client"]\nexclude = ["legacy"]\n',
                encoding="utf-8",
            )
            (root / "sub" / "client").mkdir()
            (root / "sub" / "client" / "Cargo.toml").write_text('[package]\nname = "c"\n', encoding="utf-8")
            (root / "sub" / "legacy" / "nested").mkdir(parents=True)
            (root / "sub" / "legacy" / "Cargo.toml").write_text('[package]\nname = "l"\n', encoding="utf-8")
            (root / "sub" / "legacy" / "nested" / "Cargo.toml").write_text('[package]\nname = "n"\n', encoding="utf-8")

            self.assertEqual(discover_workspace_root(root / "sub" / "client"), root / "sub")
            self.assertEqual(discover_workspace_root(root / "sub" / "legacy"), root)
            self.assertEqual(discover_workspace_root(root / "sub" / "legacy" / "nested"), root)
            # Cargo `workspace.exclude` does NOT expand globs (`legac*` must not exclude `legacy`).
            (root / "sub" / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["client"]\nexclude = ["legac*"]\n',
                encoding="utf-8",
            )
            self.assertEqual(discover_workspace_root(root / "sub" / "legacy"), root / "sub")

    def test_feature_and_target_scoped_reachability_and_violations(self) -> None:
        meta = {
            "workspace_members": ["app#0.1.0", "search#0.1.0", "telemetry#0.1.0"],
            "packages": [
                {
                    "id": "app#0.1.0",
                    "name": "app",
                    "version": "0.1.0",
                    "features": {"default": [], "with-pinyin": ["search/pinyin"]},
                    "dependencies": [
                        {"name": "search", "kind": None, "optional": False, "uses_default_features": True, "features": ["index"], "target": None},
                        {"name": "audio", "kind": None, "optional": False, "uses_default_features": True, "features": [], "target": 'cfg(target_os = "macos")'},
                        {"name": "dev-only", "kind": "dev", "optional": False, "uses_default_features": True, "features": [], "target": None},
                    ],
                },
                {
                    "id": "search#0.1.0",
                    "name": "search",
                    "version": "0.1.0",
                    "features": {"default": [], "index": ["dep:memory-indexer"], "pinyin": ["dep:pinyin"]},
                    "dependencies": [
                        {"name": "memory-indexer", "kind": None, "optional": True, "uses_default_features": True, "features": [], "target": None},
                        {"name": "pinyin", "kind": None, "optional": True, "uses_default_features": True, "features": [], "target": None},
                    ],
                },
                {"id": "memory-indexer#0.1.0", "name": "memory-indexer", "version": "0.1.0", "features": {}, "dependencies": []},
                {"id": "pinyin#0.1.0", "name": "pinyin", "version": "0.1.0", "features": {}, "dependencies": []},
                {"id": "audio#0.1.0", "name": "audio", "version": "0.1.0", "features": {}, "dependencies": []},
                {"id": "dev-only#0.1.0", "name": "dev-only", "version": "0.1.0", "features": {}, "dependencies": []},
                {
                    "id": "telemetry#0.1.0",
                    "name": "telemetry",
                    "version": "0.1.0",
                    "features": {},
                    "dependencies": [
                        {"name": "audio", "kind": "build", "optional": False, "uses_default_features": True, "features": [], "target": None},
                    ],
                },
            ],
            "resolve": {
                "nodes": [
                    {
                        "id": "app#0.1.0",
                        "deps": [
                            {"name": "search", "pkg": "search#0.1.0", "dep_kinds": [{"kind": None, "target": None}]},
                            {"name": "audio", "pkg": "audio#0.1.0", "dep_kinds": [{"kind": None, "target": 'cfg(target_os = "macos")'}]},
                            {"name": "dev_only", "pkg": "dev-only#0.1.0", "dep_kinds": [{"kind": "dev", "target": None}]},
                        ],
                    },
                    {
                        "id": "search#0.1.0",
                        "deps": [
                            {"name": "memory_indexer", "pkg": "memory-indexer#0.1.0", "dep_kinds": [{"kind": None, "target": None}]},
                            {"name": "pinyin", "pkg": "pinyin#0.1.0", "dep_kinds": [{"kind": None, "target": None}]},
                        ],
                    },
                    {"id": "memory-indexer#0.1.0", "deps": []},
                    {"id": "pinyin#0.1.0", "deps": []},
                    {"id": "audio#0.1.0", "deps": []},
                    {"id": "dev-only#0.1.0", "deps": []},
                    {
                        "id": "telemetry#0.1.0",
                        "deps": [
                            {"name": "audio", "pkg": "audio#0.1.0", "dep_kinds": [{"kind": "build", "target": None}]},
                        ],
                    },
                ]
            },
        }
        host_cfg = {"target_os": {"macos"}, "target_arch": {"aarch64"}, "target_family": {"unix"}, "unix": {""}}
        graph = CargoGraph(meta, "aarch64-apple-darwin", host_cfg)

        default_pkgs = {n for n, _ in graph.reachable_packages("app")}
        self.assertEqual(default_pkgs, {"app", "search", "memory-indexer", "audio"})
        self.assertNotIn("pinyin", default_pkgs)
        self.assertNotIn("dev-only", default_pkgs)

        with_pinyin = {n for n, _ in graph.reachable_packages("app", features=("with-pinyin",))}
        self.assertIn("pinyin", with_pinyin)

        linux_pkgs = {n for n, _ in graph.reachable_packages("app", target="x86_64-unknown-linux-gnu")}
        self.assertNotIn("audio", linux_pkgs)

        tel_normal = {n for n, _ in graph.reachable_packages("telemetry")}
        tel_with_build = {n for n, _ in graph.reachable_packages("telemetry", include_build=True)}
        self.assertEqual(tel_normal, {"telemetry"})
        self.assertEqual(tel_with_build, {"telemetry", "audio"})
        with self.assertRaises(ValueError):
            graph.reachable_packages("app", features=("nonexistent-feature",))

    def test_dep_slash_feature_and_empty_same_name_feature_semantics(self) -> None:
        meta = {
            "workspace_members": ["root#0.1.0"],
            "packages": [
                {
                    "id": "root#0.1.0",
                    "name": "root",
                    "version": "0.1.0",
                    "features": {
                        "default": [],
                        "search": ["dep:search", "dep:bonus"],
                        "enable-idx": ["search/idx"],
                        "empty-opt": [],
                    },
                    "dependencies": [
                        {"name": "search", "kind": None, "optional": True, "uses_default_features": True, "features": [], "target": None},
                        {"name": "bonus", "kind": None, "optional": True, "uses_default_features": True, "features": [], "target": None},
                        {"name": "empty-opt", "kind": None, "optional": True, "uses_default_features": True, "features": [], "target": None},
                    ],
                },
                {"id": "search#0.1.0", "name": "search", "version": "0.1.0", "features": {"idx": []}, "dependencies": []},
                {"id": "bonus#0.1.0", "name": "bonus", "version": "0.1.0", "features": {}, "dependencies": []},
                {"id": "empty-opt#0.1.0", "name": "empty-opt", "version": "0.1.0", "features": {}, "dependencies": []},
            ],
            "resolve": {
                "nodes": [
                    {
                        "id": "root#0.1.0",
                        "deps": [
                            {"name": "search", "pkg": "search#0.1.0", "dep_kinds": [{"kind": None, "target": None}]},
                            {"name": "bonus", "pkg": "bonus#0.1.0", "dep_kinds": [{"kind": None, "target": None}]},
                            {"name": "empty_opt", "pkg": "empty-opt#0.1.0", "dep_kinds": [{"kind": None, "target": None}]},
                        ],
                    },
                    {"id": "search#0.1.0", "deps": []},
                    {"id": "bonus#0.1.0", "deps": []},
                    {"id": "empty-opt#0.1.0", "deps": []},
                ]
            },
        }
        host_cfg = STATIC_TARGET_CFGS["x86_64-unknown-linux-gnu"]
        graph = CargoGraph(meta, "x86_64-unknown-linux-gnu", host_cfg)
        # `search/idx` must also expand the same-name `search` feature (pulling `bonus`).
        idx_pkgs = {n for n, _ in graph.reachable_packages("root", features=("enable-idx",))}
        self.assertEqual(idx_pkgs, {"root", "search", "bonus"})
        # Empty `empty-opt = []` must NOT pull optional dep `empty-opt`.
        empty_pkgs = {n for n, _ in graph.reachable_packages("root", features=("empty-opt",))}
        self.assertEqual(empty_pkgs, {"root"})

        # Mandatory dep `search` with same-name feature `search = ["dep:bonus"]`:
        # `enable-idx = ["search/idx"]` must NOT activate the same-name `search` feature (`bonus`).
        meta_mandatory = {
            "workspace_members": ["root#0.1.0"],
            "packages": [
                {
                    "id": "root#0.1.0",
                    "name": "root",
                    "version": "0.1.0",
                    "features": {
                        "default": [],
                        "search": ["dep:bonus"],
                        "enable-idx": ["search/idx"],
                    },
                    "dependencies": [
                        {"name": "search", "kind": None, "optional": False, "uses_default_features": True, "features": [], "target": None},
                        {"name": "bonus", "kind": None, "optional": True, "uses_default_features": True, "features": [], "target": None},
                    ],
                },
                {"id": "search#0.1.0", "name": "search", "version": "0.1.0", "features": {"idx": []}, "dependencies": []},
                {"id": "bonus#0.1.0", "name": "bonus", "version": "0.1.0", "features": {}, "dependencies": []},
            ],
            "resolve": {
                "nodes": [
                    {
                        "id": "root#0.1.0",
                        "deps": [
                            {"name": "search", "pkg": "search#0.1.0", "dep_kinds": [{"kind": None, "target": None}]},
                            {"name": "bonus", "pkg": "bonus#0.1.0", "dep_kinds": [{"kind": None, "target": None}]},
                        ],
                    },
                    {"id": "search#0.1.0", "deps": []},
                    {"id": "bonus#0.1.0", "deps": []},
                ]
            },
        }
        graph_mandatory = CargoGraph(meta_mandatory, "x86_64-unknown-linux-gnu", host_cfg)
        mandatory_pkgs = {n for n, _ in graph_mandatory.reachable_packages("root", features=("enable-idx",))}
        self.assertEqual(mandatory_pkgs, {"root", "search"})

    def test_verify_workspace_roots_rejects_non_member_legacy_crate(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td).resolve()
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["legacy"]\n', encoding="utf-8")
            (root / "client").mkdir()
            (root / "client" / "Cargo.toml").write_text('[workspace]\nmembers = ["app"]\n', encoding="utf-8")
            (root / "client" / "app").mkdir()
            (root / "client" / "app" / "Cargo.toml").write_text('[package]\nname = "app"\n', encoding="utf-8")
            (root / "legacy" / "unlisted").mkdir(parents=True)
            (root / "legacy" / "Cargo.toml").write_text('[package]\nname = "legacy"\n', encoding="utf-8")
            (root / "legacy" / "unlisted" / "Cargo.toml").write_text('[package]\nname = "unlisted"\n', encoding="utf-8")

            client_meta = {
                "workspace_root": str(root / "client"),
                "workspace_members": ["app#0.1.0"],
                "packages": [{"id": "app#0.1.0", "name": "app", "manifest_path": str(root / "client/app/Cargo.toml")}],
            }
            legacy_meta = {
                "workspace_root": str(root),
                "workspace_members": ["legacy#0.1.0"],
                "packages": [{"id": "legacy#0.1.0", "name": "legacy", "manifest_path": str(root / "legacy/Cargo.toml")}],
            }
            self.assertEqual(
                verify_workspace_roots(client_meta, legacy_meta, root / "client", root, [root, root / "legacy"]),
                [],
            )
            errs = verify_workspace_roots(
                client_meta, legacy_meta, root / "client", root, [root, root / "legacy", root / "legacy/unlisted"]
            )
            self.assertEqual(len(errs), 1)
            self.assertIn("not a workspace member", errs[0])


if __name__ == "__main__":
    unittest.main()
