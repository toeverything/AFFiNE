#!/usr/bin/env python3
"""Shared Rust source lexer, #[cfg] predicate evaluator, and UI SLOC counter.

Single source of truth used by `packages/frontend/scripts/check-invariants.sh`
for both per-file non-test LOC checks (`strip_cfg_test_mods`) and the
`packages/ui/ui/src` shipping `UI_SLOC` gate.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path
from typing import Callable, Iterable

LEXEME = re.compile(
    r'//[^\n]*|/\*|(?<!\w)(?:br|cr|r)(?P<hashes>\#*)"'
    r'|"(?:\\[\s\S]|[^"\\])*"'
    r"|'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|[^\n])|[^'\\\n])'"
)
BLOCK_COMMENT = re.compile(r"/\*|\*/")
MASK = re.compile(r"[^\n]")

CFG_ATTR_START = re.compile(r"#\s*\[\s*cfg\s*\(")
CFG_TOKEN = re.compile(r'"[^"]*"|[A-Za-z_][A-Za-z0-9_]*|[()=,]')
BLOCK_KEYWORDS = re.compile(
    r"\b(?:mod|fn|impl|struct|enum|trait|union|extern|macro_rules|if|while|for|loop|match|unsafe|async)\b"
)
SEMI_DECL = re.compile(
    r"\s*(?:pub(?:\s*\([^)]*\))?\s+)?(?:use|let|type|static|const(?!\s+(?:unsafe\s+|extern\b[^;{]*\s+)?fn\b|\s*\{))\b"
)
GENERIC_HEAD = re.compile(
    r"\s*(?:pub(?:\s*\([^)]*\))?\s+)?(?:(?:default|unsafe|async|const)\s+)*(?:fn|impl|struct|enum|trait)\b"
)
MOD_DECL_HEAD = re.compile(r"(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\b")
PATH_ATTR_RE = re.compile(r'^#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]$', re.S)


def rust_code(src: str, preserve_strings: tuple[str, ...] = ('"harness"',)) -> str:
    """Mask comments and literals with spaces while preserving source offsets."""
    parts: list[str] = []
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
            hashes = token.group("hashes")
            if hashes is not None:
                close = '"' + hashes
                close_at = src.find(close, end)
                raw_inner = "" if close_at == -1 else src[end:close_at]
                if f'"{raw_inner}"' in preserve_strings:
                    replacement = f'"{raw_inner}"'
                end = len(src) if close_at == -1 else close_at + len(close)
            elif text in preserve_strings:
                replacement = text
            if not replacement:
                replacement = "_"
        parts.append(replacement + MASK.sub(" ", src[start + len(replacement) : end]))
        pos = end
    parts.append(src[pos:])
    return "".join(parts)


def strip_comments_keep_strings(src: str) -> str:
    """Mask `//` and `/* ... */` comments with spaces while preserving strings and line offsets."""
    parts: list[str] = []
    pos = 0
    while token := LEXEME.search(src, pos):
        start, end = token.span()
        parts.append(src[pos:start])
        text = token.group()
        if text == "/*":
            depth = 1
            for delimiter in BLOCK_COMMENT.finditer(src, end):
                depth += 1 if delimiter.group() == "/*" else -1
                if depth == 0:
                    end = delimiter.end()
                    break
            else:
                end = len(src)
            parts.append(MASK.sub(" ", src[start:end]))
        elif text.startswith("//"):
            parts.append(MASK.sub(" ", src[start:end]))
        else:
            hashes = token.group("hashes")
            if hashes is not None:
                close = '"' + hashes
                close_at = src.find(close, end)
                end = len(src) if close_at == -1 else close_at + len(close)
            parts.append(src[start:end])
        pos = end
    parts.append(src[pos:])
    return "".join(parts)


def matching_delimiter(code: str, start: int, opening: str, closing: str) -> int:
    """Return the index of the matching closing delimiter, or len(code) if unmatched."""
    depth = 0
    for i in range(start, len(code)):
        if code[i] == opening:
            depth += 1
        elif code[i] == closing:
            depth -= 1
            if depth == 0:
                return i
    return len(code)


def eval_cfg_pred(
    pred: str,
    *,
    false_idents: set[str],
    false_features: set[str],
) -> bool | None:
    """Evaluate a Rust `cfg(...)` predicate in 3-valued logic (True, False, or None=unknown)."""
    tokens = CFG_TOKEN.findall(pred)
    idx = 0

    def parse_expr() -> bool | None:
        nonlocal idx
        if idx >= len(tokens):
            return None
        tok = tokens[idx]
        if tok in ("all", "any", "not") and idx + 1 < len(tokens) and tokens[idx + 1] == "(":
            idx += 2
            args: list[bool | None] = []
            while idx < len(tokens) and tokens[idx] != ")":
                args.append(parse_expr())
                if idx < len(tokens) and tokens[idx] == ",":
                    idx += 1
            if idx < len(tokens) and tokens[idx] == ")":
                idx += 1
            if tok == "not":
                val = args[0] if args else None
                return (not val) if val is not None else None
            if tok == "all":
                if False in args:
                    return False
                if all(v is True for v in args):
                    return True
                return None
            if tok == "any":
                if True in args:
                    return True
                if all(v is False for v in args):
                    return False
                return None
        idx += 1
        if idx + 1 < len(tokens) and tokens[idx] == "=":
            val_tok = tokens[idx + 1]
            idx += 2
            val = val_tok[1:-1] if val_tok.startswith('"') and val_tok.endswith('"') else val_tok
            if tok == "feature" and val in false_features:
                return False
            return None
        if tok in false_idents:
            return False
        return None

    return parse_expr()


def is_inline_test_cfg(pred: str) -> bool:
    """True for `test` and `all(..., test, ...)` predicates, False for `any(test, feature = "harness")`."""
    return eval_cfg_pred(pred, false_idents={"test"}, false_features=set()) is False


def is_non_shipping_mod_cfg(pred: str) -> bool:
    """True when a module `#[cfg(...)]` never compiles without `test` or `feature = "harness"`."""
    return eval_cfg_pred(pred, false_idents={"test"}, false_features={"harness"}) is False


def _skip_outer_attrs(code: str, pos: int) -> int:
    n = len(code)
    while True:
        while pos < n and code[pos].isspace():
            pos += 1
        if pos < n and code[pos] == "#":
            j = pos + 1
            while j < n and code[j].isspace():
                j += 1
            if j < n and code[j] == "[":
                pos = matching_delimiter(code, j, "[", "]") + 1
                continue
        break
    return pos


def find_item_end(code: str, pos: int) -> int:
    """Find the end offset of the Rust item, statement, or field starting after a `#[cfg(...)]`."""
    n = len(code)
    item_start = _skip_outer_attrs(code, pos)
    semi_only = bool(SEMI_DECL.match(code, item_start))
    ignore_header_commas = bool(GENERIC_HEAD.match(code, item_start))
    depth_paren = depth_brack = depth_brace = 0
    saw_eq = False
    i = item_start
    while i < n:
        ch = code[i]
        if ch == "(":
            depth_paren += 1
        elif ch == ")":
            if depth_paren == 0 and depth_brack == 0 and depth_brace == 0:
                return i
            depth_paren -= 1
        elif ch == "[":
            depth_brack += 1
        elif ch == "]":
            if depth_paren == 0 and depth_brack == 0 and depth_brace == 0:
                return i
            depth_brack -= 1
        elif ch == "{":
            if depth_paren == 0 and depth_brack == 0 and depth_brace == 0:
                header = code[item_start:i]
                close_brace = matching_delimiter(code, i, "{", "}")
                end_pos = min(n, close_brace + 1)
                has_block_kw = bool(BLOCK_KEYWORDS.search(header))
                if semi_only or (not has_block_kw and saw_eq):
                    i = end_pos
                    continue
                rest_pos = end_pos
                while rest_pos < n and code[rest_pos].isspace():
                    rest_pos += 1
                if re.match(r"else\b", code[rest_pos:]):
                    i = rest_pos + 4
                    continue
                if header.strip() and not has_block_kw and not header.rstrip().endswith("!"):
                    if rest_pos < n and code[rest_pos] in (",", ";"):
                        return rest_pos + 1
                    if rest_pos < n and code[rest_pos] == "}":
                        return end_pos
                return end_pos
            depth_brace += 1
        elif ch == "}":
            if depth_paren == 0 and depth_brack == 0 and depth_brace == 0:
                return i
            depth_brace -= 1
        elif depth_paren == 0 and depth_brack == 0 and depth_brace == 0:
            if ch == "=":
                nxt = code[i + 1] if i + 1 < n else ""
                prev = code[i - 1] if i > 0 else ""
                if nxt not in (">", "=") and prev not in ("=", "!", "<", ">"):
                    saw_eq = True
            elif ch == ";" or (ch == "," and not ignore_header_commas):
                return i + 1
        i += 1
    return n


def find_inline_test_spans(src: str) -> list[tuple[int, int]]:
    """Return character spans `(start, end)` of inline `#[cfg(test)]` and `#[cfg(all(..., test, ...))]` items."""
    if "test" not in src or not CFG_ATTR_START.search(src):
        return []
    code = rust_code(src)
    spans: list[tuple[int, int]] = []
    pos = 0
    while m := CFG_ATTR_START.search(code, pos):
        attr_start = m.start()
        open_paren = m.end() - 1
        close_paren = matching_delimiter(code, open_paren, "(", ")")
        pred = code[open_paren + 1 : close_paren]
        close_brack = code.find("]", close_paren)
        if close_brack == -1:
            pos = close_paren + 1
            continue
        if is_inline_test_cfg(pred):
            end = find_item_end(code, close_brack + 1)
            spans.append((attr_start, end))
            pos = end
        else:
            pos = close_paren + 1
    return spans


def _mask_spans(src: str, spans: list[tuple[int, int]]) -> str:
    if not spans:
        return src
    parts: list[str] = []
    last = 0
    for s, e in spans:
        parts.append(src[last:s])
        parts.append(MASK.sub(" ", src[s:e]))
        last = e
    parts.append(src[last:])
    return "".join(parts)


def mask_inline_test_items(src: str) -> str:
    """Replace inline `#[cfg(test)]` and `#[cfg(all(..., test, ...))]` items with spaces keeping newlines."""
    return _mask_spans(src, find_inline_test_spans(src))


def strip_cfg_test_mods(src: str) -> str:
    """Remove inline `#[cfg(test)]` and `#[cfg(all(..., test, ...))]` items while preserving line numbers."""
    spans = find_inline_test_spans(src)
    if not spans:
        return src
    masked_lines = _mask_spans(src, spans).splitlines()
    covered_lines: set[int] = set()
    for s, e in spans:
        start_line = src.count("\n", 0, s)
        end_line = src.count("\n", 0, max(s, e - 1))
        for ln in range(start_line, end_line + 1):
            if not masked_lines[ln].strip():
                covered_lines.add(ln)
    return "\n".join(
        "<TEST>" if i in covered_lines else mline
        for i, mline in enumerate(masked_lines)
    )


def count_non_test_lines(src: str) -> int:
    """Count non-test lines (excluding lines completely covered by inline `#[cfg(test)]` items)."""
    return sum(1 for line in strip_cfg_test_mods(src).splitlines() if line != "<TEST>")


def count_sloc(src: str) -> int:
    """Count non-blank, non-comment Rust lines."""
    clean = strip_comments_keep_strings(src)
    return sum(1 for line in clean.splitlines() if line.strip())


def parse_mod_edges(
    src_path: Path,
    src: str,
    exists_fn: Callable[[Path], bool] | None = None,
    *,
    cfg_predicate: Callable[[str], bool] = is_non_shipping_mod_cfg,
    is_crate_root: bool = False,
) -> list[tuple[Path, bool]]:
    """Return `(target_path, is_shipping)` edges for `mod foo;` declarations in `src`."""
    if not MOD_DECL_HEAD.search(src):
        return []
    if exists_fn is None:
        exists_fn = Path.exists
    code = rust_code(src, preserve_strings=('"harness"',))
    n = len(code)
    edges: list[tuple[Path, bool]] = []
    brace_stack: list[bool] = []
    pending_attrs: list[tuple[int, int]] = []
    at_item_start = True
    i = 0

    def attrs_non_shipping(attrs: list[tuple[int, int]]) -> bool:
        for a_start, a_end in attrs:
            sub = code[a_start:a_end]
            for cm in CFG_ATTR_START.finditer(sub):
                op = cm.end() - 1
                cp = matching_delimiter(sub, op, "(", ")")
                if cfg_predicate(sub[op + 1 : cp]):
                    return True
        return False

    def attrs_path_override(attrs: list[tuple[int, int]]) -> str | None:
        for a_start, a_end in attrs:
            raw_attr = src[a_start:a_end].strip()
            pm = PATH_ATTR_RE.match(raw_attr)
            if pm:
                return pm.group(1)
        return None

    while i < n:
        ch = code[i]
        if ch.isspace():
            i += 1
            continue
        if at_item_start and ch == "#":
            j = i + 1
            while j < n and code[j].isspace():
                j += 1
            if j < n and code[j] == "!":
                j += 1
                while j < n and code[j].isspace():
                    j += 1
                if j < n and code[j] == "[":
                    i = matching_delimiter(code, j, "[", "]") + 1
                    continue
            if j < n and code[j] == "[":
                attr_end = matching_delimiter(code, j, "[", "]") + 1
                pending_attrs.append((i, attr_end))
                i = attr_end
                continue
        if at_item_start and (m := MOD_DECL_HEAD.match(code, i)):
            mod_name = m.group(1)
            j = m.end()
            while j < n and code[j].isspace():
                j += 1
            non_ship = attrs_non_shipping(pending_attrs) or (bool(brace_stack) and brace_stack[-1])
            if j < n and code[j] == ";":
                path_override = attrs_path_override(pending_attrs)
                if path_override is not None:
                    targets = [(src_path.parent / path_override).resolve()]
                else:
                    base_dirs = (
                        [src_path.parent]
                        if src_path.name in ("lib.rs", "main.rs", "mod.rs")
                        else (
                            [src_path.parent, src_path.parent / src_path.stem]
                            if is_crate_root
                            else [src_path.parent / src_path.stem]
                        )
                    )
                    targets = []
                    for base_dir in base_dirs:
                        targets.append((base_dir / f"{mod_name}.rs").resolve())
                        targets.append((base_dir / mod_name / "mod.rs").resolve())
                for target in targets:
                    if exists_fn(target):
                        edges.append((target, not non_ship))
                pending_attrs.clear()
                at_item_start = True
                i = j + 1
                continue
            if j < n and code[j] == "{":
                brace_stack.append(non_ship)
                pending_attrs.clear()
                at_item_start = True
                i = j + 1
                continue
        if ch == "{":
            brace_stack.append(bool(brace_stack) and brace_stack[-1])
            pending_attrs.clear()
            at_item_start = True
            i += 1
            continue
        if ch == "}":
            if brace_stack:
                brace_stack.pop()
            pending_attrs.clear()
            at_item_start = True
            i += 1
            continue
        if ch == ";":
            pending_attrs.clear()
            at_item_start = True
            i += 1
            continue
        pending_attrs.clear()
        at_item_start = False
        i += 1

    return edges


def find_excluded_module_files(
    files: list[Path],
    read_fn: Callable[[Path], str],
    exists_fn: Callable[[Path], bool] | None = None,
    *,
    cfg_predicate: Callable[[str], bool] = is_non_shipping_mod_cfg,
    shipping_roots: Iterable[Path] | None = None,
) -> set[Path]:
    """Return files only declared via excluded `mod` edges (default: `test`/`harness`), recursively."""
    resolved_files = [p.resolve() for p in files]
    file_set = set(resolved_files)
    protected_roots = {Path(p).resolve() for p in shipping_roots} if shipping_roots else set()
    if exists_fn is None:
        exists_fn = lambda p: p in file_set
    incoming: dict[Path, list[tuple[Path, bool]]] = {p: [] for p in resolved_files}
    for p in resolved_files:
        for target, is_shipping in parse_mod_edges(
            p,
            read_fn(p),
            exists_fn=exists_fn,
            cfg_predicate=cfg_predicate,
            is_crate_root=(p in protected_roots),
        ):
            if target in incoming:
                incoming[target].append((p, is_shipping))

    excluded: set[Path] = set()
    changed = True
    while changed:
        changed = False
        for p in resolved_files:
            if p in excluded or p in protected_roots:
                continue
            edges = incoming[p]
            if not edges:
                continue
            has_active_shipping = any(
                is_shipping and (parent not in excluded) for parent, is_shipping in edges
            )
            if not has_active_shipping:
                excluded.add(p)
                changed = True
    return excluded


def find_test_only_module_files(
    files: list[Path],
    read_fn: Callable[[Path], str],
    exists_fn: Callable[[Path], bool] | None = None,
    *,
    shipping_roots: Iterable[Path] | None = None,
) -> set[Path]:
    """Return files only declared via `#[cfg(test)]` / `#[cfg(all(..., test, ...))]` `mod` edges."""
    return find_excluded_module_files(
        files,
        read_fn,
        exists_fn=exists_fn,
        cfg_predicate=is_inline_test_cfg,
        shipping_roots=shipping_roots,
    )


IMPL_KW_RE = re.compile(r"\bimpl\b")
TYPE_IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def _extract_outer_type_ident(type_expr: str) -> str | None:
    """Extract the outer concrete type identifier from a Rust `Self` type expression."""
    s = type_expr.strip()
    if not s:
        return None
    # Strip leading generic/lifetime/ref prefixes (`&`, `&'a`, `mut`, `dyn`, `const`).
    while True:
        prev = s
        s = re.sub(r"^(?:&\s*(?:'[A-Za-z_][A-Za-z0-9_]*\s+)?(?:mut\s+)?|\*(?:const|mut)\s+)", "", s).strip()
        if s == prev:
            break
    # Drop trailing generic arguments `<...>` at top level.
    head = s.split("<", 1)[0].strip()
    idents = TYPE_IDENT_RE.findall(head)
    return idents[-1] if idents else None


def find_impl_self_types(src: str) -> set[str]:
    """Return the set of `Self` type identifiers implemented by `impl` blocks in `src`.

    Comments and string literals are masked via `rust_code`, multi-line headers are supported,
    and `impl Trait for SelfType` attributes the block to `SelfType` (not `Trait`).
    """
    if "impl" not in src:
        return set()
    code = rust_code(src)
    n = len(code)
    result: set[str] = set()
    pos = 0
    while m := IMPL_KW_RE.search(code, pos):
        pos = m.end()
        # Reject `impl Trait` in fn signatures / return types (preceded by `:` or `->` or `(` or `,`).
        j = m.start() - 1
        while j >= 0 and code[j].isspace():
            j -= 1
        if j >= 0 and code[j] in (":", ">", "(", ",", "=", "<"):
            continue
        # Scan header up to opening `{` of the impl block (or `;` if malformed/not an impl block).
        i = m.end()
        depth_angle = depth_paren = depth_brack = 0
        brace_pos = -1
        while i < n:
            ch = code[i]
            if ch == "<":
                depth_angle += 1
            elif ch == ">":
                if depth_angle > 0:
                    depth_angle -= 1
            elif ch == "(":
                depth_paren += 1
            elif ch == ")":
                if depth_paren > 0:
                    depth_paren -= 1
            elif ch == "[":
                depth_brack += 1
            elif ch == "]":
                if depth_brack > 0:
                    depth_brack -= 1
            elif depth_angle == 0 and depth_paren == 0 and depth_brack == 0:
                if ch == "{":
                    brace_pos = i
                    break
                if ch == ";":
                    break
            i += 1
        if brace_pos == -1:
            continue
        header = code[m.end() : brace_pos].strip()
        # Skip optional leading `impl<...>` generic parameter list.
        if header.startswith("<"):
            close = matching_delimiter(header, 0, "<", ">")
            header = header[close + 1 :].strip()
        # Strip top-level `where ...` clause and split on top-level `for`.
        da = dp = db = 0
        where_idx = -1
        for_idx = -1
        k = 0
        hl = len(header)
        while k < hl:
            ch = header[k]
            if ch == "<":
                da += 1
            elif ch == ">":
                if da > 0:
                    da -= 1
            elif ch == "(":
                dp += 1
            elif ch == ")":
                if dp > 0:
                    dp -= 1
            elif ch == "[":
                db += 1
            elif ch == "]":
                if db > 0:
                    db -= 1
            elif da == 0 and dp == 0 and db == 0:
                if (
                    where_idx == -1
                    and header.startswith("where", k)
                    and (k == 0 or not (header[k - 1].isalnum() or header[k - 1] == "_"))
                    and (k + 5 == hl or not (header[k + 5].isalnum() or header[k + 5] == "_"))
                ):
                    where_idx = k
                    break
                if (
                    header.startswith("for", k)
                    and (k == 0 or not (header[k - 1].isalnum() or header[k - 1] == "_"))
                    and (k + 3 == hl or not (header[k + 3].isalnum() or header[k + 3] == "_"))
                ):
                    for_idx = k
            k += 1
        if where_idx != -1:
            header = header[:where_idx].strip()
        self_part = header[for_idx + 3 :].strip() if for_idx != -1 else header
        ident = _extract_outer_type_ident(self_part)
        if ident:
            result.add(ident)
        pos = brace_pos + 1
    return result


def analyze_ui_sloc(
    src_dir: Path,
    files: list[Path] | None = None,
    read_fn: Callable[[Path], str] | None = None,
) -> dict[str, object]:
    """Compute raw lines, excluded test/harness-module SLOC, shipping UI_SLOC, and per-file details."""
    if files is None:
        files = sorted(p.resolve() for p in src_dir.rglob("*.rs"))
    else:
        files = sorted(p.resolve() for p in files)
    if read_fn is None:
        read_fn = lambda p: p.read_text(encoding="utf-8", errors="replace")

    contents = {p: read_fn(p) for p in files}
    file_set = set(files)
    excluded_files = find_excluded_module_files(
        files,
        read_fn=lambda p: contents[p],
        exists_fn=lambda p: p in file_set,
    )

    raw_lines = 0
    excluded_sloc = 0
    shipping_sloc = 0
    excluded_file_details: list[tuple[Path, int]] = []
    stripped_inline_details: list[tuple[Path, int, int]] = []

    for p in files:
        text = contents[p]
        raw_lines += len(text.splitlines())
        file_sloc = count_sloc(text)
        if p in excluded_files:
            excluded_sloc += file_sloc
            excluded_file_details.append((p, file_sloc))
        else:
            ship = count_sloc(mask_inline_test_items(text))
            excl = file_sloc - ship
            excluded_sloc += excl
            shipping_sloc += ship
            if excl > 0:
                stripped_inline_details.append((p, excl, ship))

    return {
        "raw_lines": raw_lines,
        "excluded_sloc": excluded_sloc,
        "shipping_sloc": shipping_sloc,
        "excluded_files": excluded_file_details,
        "stripped_inline": stripped_inline_details,
    }


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print("usage: rust_sloc.py <ui-src-dir>", file=sys.stderr)
        return 2
    src_dir = Path(argv[1]).resolve()
    res = analyze_ui_sloc(src_dir)
    print(f"{res['raw_lines']} {res['excluded_sloc']} {res['shipping_sloc']}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
