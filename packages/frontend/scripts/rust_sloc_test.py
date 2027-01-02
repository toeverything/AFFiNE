#!/usr/bin/env python3
"""Unit tests for `rust_sloc.py`."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from rust_sloc import (
    analyze_ui_sloc,
    count_non_test_lines,
    count_sloc,
    find_impl_self_types,
    find_test_only_module_files,
    mask_inline_test_items,
    strip_cfg_test_mods,
)


class RustSlocTests(unittest.TestCase):
    def test_inline_cfg_test_stripped_and_line_numbers_preserved(self) -> None:
        src = "\n".join(
            [
                "pub fn prod_one() -> i32 {",
                '    let s = "}[cfg(test)] {";',
                "    // } comment",
                "    1",
                "}",
                "",
                "#[cfg(test)]",
                "mod tests {",
                "    use super::*;",
                "    #[test]",
                "    fn works() {",
                '        let braces = "{{{";',
                "        assert_eq!(prod_one(), 1);",
                "    }",
                "}",
                "",
                "#[cfg(all(target_os = \"macos\", test))]",
                "impl Foo {",
                "    fn test_only(&self) -> i32 { 2 }",
                "}",
                "",
                "#[cfg(all(test, feature = \"harness\"))]",
                "mod harness_tests {",
                "    fn helper() {}",
                "}",
                "",
                "#[cfg(all(target_family = \"wasm\", not(test)))]",
                "pub fn wasm_shipping() -> i32 { 3 }",
                "",
                "#[cfg(not(test))]",
                "pub fn non_test_shipping() -> i32 { 4 }",
                "",
                "pub fn prod_two() -> i32 { 5 }",
            ]
        )
        stripped = mask_inline_test_items(src)
        self.assertIn("pub fn prod_one()", stripped)
        self.assertIn("pub fn wasm_shipping()", stripped)
        self.assertIn("pub fn non_test_shipping()", stripped)
        self.assertIn("pub fn prod_two()", stripped)
        self.assertNotIn("mod tests", stripped)
        self.assertNotIn("test_only", stripped)
        self.assertNotIn("harness_tests", stripped)
        self.assertEqual(count_sloc(stripped), 9)

        # Line numbers stay preserved in strip_cfg_test_mods.
        line_stripped = strip_cfg_test_mods(src).splitlines()
        orig_lines = src.splitlines()
        self.assertEqual(len(line_stripped), len(orig_lines))
        self.assertEqual(line_stripped[-1], "pub fn prod_two() -> i32 { 5 }")
        self.assertEqual(line_stripped[7], "<TEST>")
        # Blank lines inside a #[cfg(test)] block are also marked <TEST>.
        src_with_blank = "fn a() {}\n#[cfg(test)]\nmod t {\n\n    fn b() {}\n}\nfn c() {}\n"
        blank_stripped = strip_cfg_test_mods(src_with_blank).splitlines()
        self.assertEqual(blank_stripped[3], "<TEST>")
        self.assertEqual(
            sum(1 for o, s in zip(src_with_blank.splitlines(), blank_stripped) if o == s),
            2,
        )

    def test_use_let_field_and_where_eq_in_cfg_test(self) -> None:
        src = "\n".join(
            [
                "#[cfg(test)]",
                "use crate::foo::{Bar, Baz};",
                "#[cfg(test)]",
                "fn with_where<A, B>() where A: Iterator<Item = u8>, B: Default {",
                "    let _ = 1;",
                "}",
                "#[cfg(test)]",
                "struct GenericPair<A, B> where A: Copy, B: Copy {",
                "    a: A,",
                "    b: B,",
                "}",
                "#[cfg(test)]",
                "const TEST_CFG: PairCfg = PairCfg { flag: true };",
                "struct State {",
                "    keep: usize,",
                "    #[cfg(test)]",
                "    only_tests: Vec<u8>,",
                "}",
                "fn run() {",
                "    #[cfg(test)]",
                "    let x = Foo { a: 1 };",
                "    let y = 2;",
                "}",
            ]
        )
        stripped = mask_inline_test_items(src)
        self.assertNotIn("Bar", stripped)
        self.assertNotIn("with_where", stripped)
        self.assertNotIn("GenericPair", stripped)
        self.assertNotIn("TEST_CFG", stripped)
        self.assertNotIn("only_tests", stripped)
        self.assertNotIn("Foo { a: 1 }", stripped)
        self.assertIn("keep: usize,", stripped)
        self.assertIn("let y = 2;", stripped)
        self.assertEqual(count_sloc(stripped), 6)

    def test_inline_harness_hooks_counted_while_whole_file_modules_excluded(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "platform" / "headless").mkdir(parents=True)
            (root / "platform" / "web").mkdir(parents=True)
            (root / "snap_only").mkdir(parents=True)

            (root / "lib.rs").write_text(
                "\n".join(
                    [
                        "pub mod platform;",
                        "#[cfg(feature = \"harness\")]",
                        "mod snap_only;",
                        "#[cfg(any(test, feature = \"harness\"))]",
                        "mod dual_only;",
                        "#[cfg(any(test, feature = \"harness\"))]",
                        "pub fn inline_harness_hook() -> usize { 1 }",
                        "#[cfg(feature = \"harness\")]",
                        "pub const HARNESS_FLAG: bool = true;",
                    ]
                ),
                encoding="utf-8",
            )
            (root / "platform.rs").write_text(
                "\n".join(
                    [
                        "#[cfg(all(test, any(target_os = \"macos\", target_os = \"linux\")))]",
                        "mod path_tests;",
                        "#[cfg(all(not(target_family = \"wasm\"), any(test, feature = \"harness\")))]",
                        "pub mod headless;",
                        "#[cfg(target_family = \"wasm\")]",
                        "pub mod web;",
                        "#[cfg(all(test, not(target_family = \"wasm\")))]",
                        "#[path = \"platform/web/viewport.rs\"]",
                        "mod web_viewport_unit_tests;",
                    ]
                ),
                encoding="utf-8",
            )
            (root / "platform" / "path_tests.rs").write_text(
                "pub fn path_test_case() {}\nfn helper() {}\n",
                encoding="utf-8",
            )
            (root / "platform" / "headless" / "mod.rs").write_text(
                "mod sub;\npub struct HeadlessPlatform;\n",
                encoding="utf-8",
            )
            (root / "platform" / "headless" / "sub.rs").write_text(
                "pub fn headless_sub() {}\n",
                encoding="utf-8",
            )
            (root / "platform" / "web" / "mod.rs").write_text(
                "mod viewport;\n",
                encoding="utf-8",
            )
            (root / "platform" / "web" / "viewport.rs").write_text(
                "pub fn web_viewport() {}\n#[cfg(test)]\nmod tests { fn t() {} }\n",
                encoding="utf-8",
            )
            (root / "snap_only" / "mod.rs").write_text(
                "mod nested;\npub fn snap_mod() {}\n",
                encoding="utf-8",
            )
            (root / "snap_only" / "nested.rs").write_text(
                "pub fn snap_nested() {}\n",
                encoding="utf-8",
            )
            (root / "dual_only.rs").write_text(
                "pub fn dual_only_mod() {}\n",
                encoding="utf-8",
            )

            res = analyze_ui_sloc(root)
            excluded_rels = {p.relative_to(root.resolve()).as_posix() for p, _ in res["excluded_files"]}
            self.assertEqual(
                excluded_rels,
                {
                    "dual_only.rs",
                    "platform/headless/mod.rs",
                    "platform/headless/sub.rs",
                    "platform/path_tests.rs",
                    "snap_only/mod.rs",
                    "snap_only/nested.rs",
                },
            )
            # lib.rs: 9 SLOC (includes inline harness hooks and mod declarations)
            # platform.rs: 9 SLOC - 2 (mod path_tests; + cfg) - 3 (#[cfg]#[path] mod web_viewport_unit_tests;) = 4 SLOC
            # platform/web/mod.rs: 1 SLOC
            # platform/web/viewport.rs: 1 SLOC (2 lines of #[cfg(test)] mod tests stripped)
            self.assertEqual(res["shipping_sloc"], 9 + 4 + 1 + 1)

    def test_find_test_only_module_files_and_non_test_line_count(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "nested_tests").mkdir()
            (root / "lib.rs").write_text(
                "\n".join(
                    [
                        "mod prod;",
                        "#[cfg(test)]",
                        "mod unit_tests;",
                        '#[cfg(all(test, not(target_family = "wasm")))]',
                        "mod nested_tests;",
                        '#[cfg(feature = "harness")]',
                        "mod harness_mod;",
                        '#[cfg(any(test, feature = "harness"))]',
                        "mod dual_mod;",
                    ]
                ),
                encoding="utf-8",
            )
            (root / "prod.rs").write_text(
                "fn p() {}\n" * 801,
                encoding="utf-8",
            )
            (root / "unit_tests.rs").write_text(
                "fn t() {}\n" * 900,
                encoding="utf-8",
            )
            (root / "nested_tests" / "mod.rs").write_text(
                "mod helpers;\n",
                encoding="utf-8",
            )
            (root / "nested_tests" / "helpers.rs").write_text(
                "fn h() {}\n" * 900,
                encoding="utf-8",
            )
            (root / "harness_mod.rs").write_text("fn hm() {}\n", encoding="utf-8")
            (root / "dual_mod.rs").write_text("fn dm() {}\n", encoding="utf-8")

            files = sorted(root.rglob("*.rs"))
            test_only = find_test_only_module_files(
                files, read_fn=lambda p: p.read_text(encoding="utf-8")
            )
            rels = {p.relative_to(root.resolve()).as_posix() for p in test_only}
            self.assertEqual(
                rels,
                {"unit_tests.rs", "nested_tests/mod.rs", "nested_tests/helpers.rs"},
            )
            self.assertNotIn("prod.rs", rels)
            self.assertNotIn("harness_mod.rs", rels)
            self.assertNotIn("dual_mod.rs", rels)
            self.assertEqual(count_non_test_lines((root / "prod.rs").read_text(encoding="utf-8")), 801)

        src_inline_blanks = (
            "fn a() {}\n"
            "fn b() {}\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "\n"
            "\n"
            "    #[test]\n"
            "    fn works() {}\n"
            "}\n"
        )
        self.assertEqual(count_non_test_lines(src_inline_blanks), 2)

    def test_shipping_roots_protected_from_cfg_test_path_alias(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "lib.rs").write_text(
                '#[cfg(test)]\n#[path = "runner.rs"]\nmod runner_tests;\n'
                '#[cfg(test)]\n#[path = "helper.rs"]\nmod helper_tests;\n',
                encoding="utf-8",
            )
            # Non-standard crate root `src/runner.rs` resolves `mod helper;` in `src/helper.rs`.
            (root / "runner.rs").write_text("mod helper;\nfn main() {}\n", encoding="utf-8")
            (root / "helper.rs").write_text("pub fn h() {}\n", encoding="utf-8")
            files = sorted(root.rglob("*.rs"))
            test_only = find_test_only_module_files(
                files,
                read_fn=lambda p: p.read_text(encoding="utf-8"),
                shipping_roots=[root / "lib.rs", root / "runner.rs"],
            )
            self.assertEqual(test_only, set())

    def test_find_impl_self_types_multiline_and_trait_for(self) -> None:
        src = "\n".join(
            [
                "// impl PlaygroundView {}",
                'const S: &str = "impl Overlays {}";',
                "impl From<MobileShellView> for Wrapper {",
                "    fn from(_: MobileShellView) -> Self { Self }",
                "}",
                "impl<T>",
                "    crate::workbench::DesktopShellView<T>",
                "where",
                "    T: Clone,",
                "{}",
                "impl ui::Render for MobileShellView {",
                "}",
                "fn takes(x: impl Into<PlaygroundView>) {}",
            ]
        )
        self.assertEqual(
            find_impl_self_types(src),
            {"Wrapper", "DesktopShellView", "MobileShellView"},
        )

    def test_repo_ui_src_smoke(self) -> None:
        ui_src = Path(__file__).resolve().parents[2] / "ui" / "ui" / "src"
        if not ui_src.is_dir():
            self.skipTest("packages/ui/ui/src not present")
        res = analyze_ui_sloc(ui_src)
        excluded_rels = {p.relative_to(ui_src.resolve()).as_posix() for p, _ in res["excluded_files"]}
        self.assertIn("platform/path_tests.rs", excluded_rels)
        self.assertIn("platform/headless/mod.rs", excluded_rels)
        self.assertNotIn("platform/web/viewport.rs", excluded_rels)
        self.assertNotIn("platform/web/fast/ime_edit.rs", excluded_rels)
        self.assertNotIn("scheduler/test_scheduler.rs", excluded_rels)
        self.assertNotIn("platform/apple/fast/rounded_clip_shader.rs", excluded_rels)
        self.assertGreater(res["shipping_sloc"], 0)


if __name__ == "__main__":
    unittest.main()
