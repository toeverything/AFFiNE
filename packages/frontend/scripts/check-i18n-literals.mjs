#!/usr/bin/env node
// @ts-check

/**
 * Ratchet guard for hardcoded multi-word English prose in explicit UI text sinks
 * under the production sources of the desktop shell, the editor, and the
 * playground (`SCAN_ROOTS`).
 *
 * Modes:
 *   node packages/frontend/scripts/check-i18n-literals.mjs            check against ratchet
 *   node packages/frontend/scripts/check-i18n-literals.mjs --tighten  check, then lower improved ceilings
 *   node packages/frontend/scripts/check-i18n-literals.mjs --write    rewrite ratchet baseline
 */

import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = fileURLToPath(new URL('.', import.meta.url));
export const DEFAULT_REPO_ROOT = resolve(SCRIPT_DIR, '../../..');
export const DEFAULT_RATCHET_PATH = join(
  DEFAULT_REPO_ROOT,
  'scripts/ci/i18n-ratchet.json'
);

/** Source roots that the ratchet scans. A root that does not exist is skipped. */
export const SCAN_ROOTS = Object.freeze([
  'packages/frontend/desktop/src',
  'blocksuite/crates/editor/src',
  'blocksuite/crates/playground/src',
]);

const EXCLUDED_PATH_RE = /(?:^|\/)(?:tests|bin)\//;
const EXCLUDED_FILE_RE = /(?:_tests?|^tests)\.rs$/;
const ALLOW_COMMENT_RE = /\bi18n-allow:/;
const MOD_DECL_RE =
  /^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;/;
const ATTR_START_RE = /#\s*(!?)\s*\[/y;
const TEST_MACRO_PATH_RE =
  /^(?:[A-Za-z_][A-Za-z0-9_]*::)*test(?:\s*\([\s\S]*\))?$/;

const SQL_PREFIX_RE =
  /^(?:SELECT|INSERT|UPDATE|DELETE|CREATE|ALTER|DROP|PRAGMA|WITH|FROM|WHERE|BEGIN|COMMIT|ROLLBACK|EXPLAIN)\b/;
const LOG_PREFIX_RE = /^(?:TRACE|DEBUG|INFO|WARN|WARNING|ERROR|FATAL)\b[:\s]/;
const SHORTCUT_RE =
  /^(?:(?:Cmd|Ctrl|Control|Alt|Option|Shift|Meta|Super|Mod|Esc|Escape|Enter|Tab|Space|Backspace|Delete|Up|Down|Left|Right|Home|End|PageUp|PageDown|[A-Z0-9]|F\d{1,2})\s*[+\-/]\s*)+(?:[A-Za-z0-9]|F\d{1,2}|Arrow(?:Up|Down|Left|Right)|Enter|Esc|Escape|Tab|Space|Backspace|Delete)$/i;
const URL_OR_PATH_RE =
  /^(?:https?:\/\/|wss?:\/\/|file:\/\/|\/|\.\.?\/|[A-Za-z]:\\)/i;
const ARIA_OR_CSS_RE = /^(?:--[a-z0-9-]+|aria-[a-z-]+)\b/i;
const CSS_MEASURE_RE =
  /^(?:-?\d+(?:\.\d+)?(?:px|rem|em|vh|vw|%|s|ms)|#[0-9a-fA-F]{3,8}|solid|dashed|dotted)(?:\s+(?:-?\d+(?:\.\d+)?(?:px|rem|em|vh|vw|%|s|ms)|#[0-9a-fA-F]{3,8}|solid|dashed|dotted))+$/;
const ENGLISH_PROSE_RE =
  /^[A-Z][A-Za-z0-9,'’./():;?%+&\-–—]*(?:\s+[A-Za-z0-9,'’./():;?%+&\-–—]+)+[.!?…]?$/;
const BRAND_EXEMPT = new Set(['AFFiNE Cloud', 'AFFiNE Pro']);

/** @type {Record<string, number>} */
const SINK_ARG_INDEX = Object.freeze({
  child: 0,
  snapshot_text: 0,
  placeholder: 0,
  label: 0,
  title: 0,
  tooltip: 0,
  notify_success: 0,
  show_line_toast: 0,
  message: 0,
  show_error: 0,
  'Notification::info': 0,
  'Notification::success': 0,
  'Notification::warning': 0,
  'Notification::error': 0,
  'NotificationCheck::new': 0,
  'NotificationAction::new': 1,
  button: 1,
  action_button: 1,
  'TextField::new': 3,
  'Self::new': 3,
});

/**
 * Returns 1-based line number of character index `pos` in `text`.
 *
 * @param {string} text
 * @param {number} pos
 * @returns {number}
 */
function lineOf(text, pos) {
  let line = 1;
  for (let i = 0; i < pos; i += 1) {
    if (text.charCodeAt(i) === 10) line += 1;
  }
  return line;
}

/**
 * Replaces every non-newline character in `text.slice(from, to)` with a space
 * so line numbers remain invariant.
 *
 * @param {string} text
 * @param {number} from
 * @param {number} to
 * @returns {string}
 */
function blankPreservingNewlines(text, from, to) {
  return text.slice(from, to).replace(/[^\n]/g, ' ');
}

/**
 * Marks 1-based lines covered by `span` that contain `// i18n-allow:`.
 *
 * @param {string} span
 * @param {number} startLine
 * @param {Set<number>} allowLines
 */
function recordAllowCommentLines(span, startLine, allowLines) {
  if (!ALLOW_COMMENT_RE.test(span)) return;
  const parts = span.split('\n');
  for (let i = 0; i < parts.length; i += 1) {
    if (ALLOW_COMMENT_RE.test(parts[i])) {
      allowLines.add(startLine + i);
    }
  }
}

/**
 * Skips a Rust comment, raw string (`r#*"..."#*`), byte/C raw string
 * (`br#*"..."#*`/`cr#*"..."#*`), normal/byte/C string (`"..."`/`b"..."`/`c"..."`),
 * or char/byte-char literal (`'...'`/`b'...'`).
 *
 * @param {string} source
 * @param {number} i
 * @returns {{ next: number, kind: 'comment' | 'raw' | 'string' | 'char' | 'masked', singleLine?: boolean, contentStart?: number, contentEnd?: number } | null}
 */
function skipRustNonCodeOrLiteral(source, i) {
  const n = source.length;
  const ch = source[i];

  if (ch === '/' && source[i + 1] === '/') {
    const nl = source.indexOf('\n', i + 2);
    return { next: nl === -1 ? n : nl, kind: 'comment', singleLine: true };
  }

  if (ch === '/' && source[i + 1] === '*') {
    let j = i + 2;
    let depth = 1;
    while (j < n && depth > 0) {
      if (source[j] === '/' && source[j + 1] === '*') {
        depth += 1;
        j += 2;
      } else if (source[j] === '*' && source[j + 1] === '/') {
        depth -= 1;
        j += 2;
      } else {
        j += 1;
      }
    }
    return { next: j, kind: 'comment' };
  }

  const prev = i > 0 ? source[i - 1] : '';
  const identBoundary = !/[A-Za-z0-9_]/.test(prev);

  if (identBoundary) {
    const isPrefixedRaw = (ch === 'b' || ch === 'c') && source[i + 1] === 'r';
    if (ch === 'r' || isPrefixedRaw) {
      let j = isPrefixedRaw ? i + 2 : i + 1;
      let hashes = 0;
      while (j < n && source[j] === '#') {
        hashes += 1;
        j += 1;
      }
      if (source[j] === '"') {
        const contentStart = j + 1;
        j = contentStart;
        while (j < n) {
          if (source[j] === '"') {
            let ok = true;
            for (let h = 0; h < hashes; h += 1) {
              if (source[j + 1 + h] !== '#') {
                ok = false;
                break;
              }
            }
            if (ok) {
              return {
                next: j + 1 + hashes,
                kind: isPrefixedRaw ? 'masked' : 'raw',
                contentStart,
                contentEnd: j,
              };
            }
          }
          j += 1;
        }
        return {
          next: n,
          kind: isPrefixedRaw ? 'masked' : 'raw',
          contentStart,
          contentEnd: n,
        };
      }
    }

    if ((ch === 'b' || ch === 'c') && source[i + 1] === '"') {
      let j = i + 2;
      while (j < n) {
        if (source[j] === '\\') j += 2;
        else if (source[j] === '"') return { next: j + 1, kind: 'masked' };
        else j += 1;
      }
      return { next: n, kind: 'masked' };
    }
  }

  if (ch === '"') {
    const contentStart = i + 1;
    let j = contentStart;
    while (j < n) {
      if (source[j] === '\\') j += 2;
      else if (source[j] === '"') {
        return {
          next: j + 1,
          kind: 'string',
          contentStart,
          contentEnd: j,
        };
      } else {
        j += 1;
      }
    }
    return { next: n, kind: 'string', contentStart, contentEnd: n };
  }

  const quoteIdx =
    identBoundary && ch === 'b' && source[i + 1] === "'"
      ? i + 1
      : ch === "'"
        ? i
        : -1;
  if (quoteIdx >= 0) {
    const next = source[quoteIdx + 1];
    if (next === '\\') {
      let j = quoteIdx + 2;
      if (source[j] === 'x') j += 3;
      else if (source[j] === 'u' && source[j + 1] === '{') {
        j += 2;
        while (j < n && source[j] !== '}' && source[j] !== '\n') j += 1;
        if (source[j] === '}') j += 1;
      } else {
        j += 1;
      }
      if (source[j] === "'") return { next: j + 1, kind: 'char' };
    } else if (
      next &&
      next !== "'" &&
      next !== '\n' &&
      source[quoteIdx + 2] === "'"
    ) {
      return { next: quoteIdx + 3, kind: 'char' };
    }
  }

  return null;
}

/**
 * Splits a `cfg(all(...))` body on top-level commas, respecting parens and quotes.
 *
 * @param {string} text
 * @returns {string[]}
 */
function splitTopLevelArgs(text) {
  /** @type {string[]} */
  const parts = [];
  let depth = 0;
  let start = 0;
  let i = 0;

  while (i < text.length) {
    const skipped = skipRustNonCodeOrLiteral(text, i);
    if (skipped) {
      i = skipped.next;
      continue;
    }
    const c = text[i];
    if (c === '(' || c === '[' || c === '{') {
      depth += 1;
    } else if (c === ')' || c === ']' || c === '}') {
      if (depth > 0) depth -= 1;
    } else if (c === ',' && depth === 0) {
      parts.push(text.slice(start, i));
      start = i + 1;
    }
    i += 1;
  }
  parts.push(text.slice(start));
  return parts;
}

/**
 * Strips comments inside a `cfg(...)` expression before evaluation.
 *
 * @param {string} expr
 * @returns {string}
 */
function stripCfgComments(expr) {
  let out = '';
  let i = 0;
  while (i < expr.length) {
    const skipped = skipRustNonCodeOrLiteral(expr, i);
    if (skipped) {
      if (skipped.kind === 'comment') out += ' ';
      else out += expr.slice(i, skipped.next);
      i = skipped.next;
      continue;
    }
    out += expr[i];
    i += 1;
  }
  return out;
}

/**
 * Returns whether a `cfg(...)` inner expression holds only under `test`.
 * `any(...)` and `not(test)` always return `false`.
 *
 * @param {string} rawExpr
 * @returns {boolean}
 */
export function isPureTestCfg(rawExpr) {
  const expr = stripCfgComments(rawExpr).trim();
  if (!expr) return false;
  if (expr === 'test') return true;

  // Unwrap redundant outer parentheses: e.g. `(test)`.
  if (expr.startsWith('(') && expr.endsWith(')')) {
    let depth = 0;
    let wrapsWhole = true;
    for (let i = 0; i < expr.length; i += 1) {
      const skipped = skipRustNonCodeOrLiteral(expr, i);
      if (skipped) {
        i = skipped.next - 1;
        continue;
      }
      if (expr[i] === '(') depth += 1;
      else if (expr[i] === ')') {
        depth -= 1;
        if (depth === 0 && i < expr.length - 1) {
          wrapsWhole = false;
          break;
        }
      }
    }
    if (wrapsWhole) return isPureTestCfg(expr.slice(1, -1));
  }

  const allMatch = /^all\s*\(/.exec(expr);
  if (allMatch && expr.endsWith(')')) {
    const openIdx = allMatch[0].length - 1;
    let depth = 0;
    let balancedToEnd = false;
    for (let i = openIdx; i < expr.length; i += 1) {
      const skipped = skipRustNonCodeOrLiteral(expr, i);
      if (skipped) {
        i = skipped.next - 1;
        continue;
      }
      if (expr[i] === '(') depth += 1;
      else if (expr[i] === ')') {
        depth -= 1;
        if (depth === 0) {
          balancedToEnd = i === expr.length - 1;
          break;
        }
      }
    }
    if (balancedToEnd) {
      const inner = expr.slice(openIdx + 1, -1);
      return splitTopLevelArgs(inner).some(part => isPureTestCfg(part));
    }
  }

  return false;
}

/**
 * Parses a Rust `#![...]` or `#[...]` attribute starting at `#`.
 *
 * @param {string} source
 * @param {number} start
 * @returns {{ isInner: boolean, body: string, end: number } | null}
 */
function parseAttributeHeader(source, start) {
  ATTR_START_RE.lastIndex = start;
  const match = ATTR_START_RE.exec(source);
  if (!match) return null;

  const isInner = match[1] === '!';
  const bodyStart = start + match[0].length;
  let cursor = bodyStart;
  let bracketDepth = 1;

  while (cursor < source.length && bracketDepth > 0) {
    const skipped = skipRustNonCodeOrLiteral(source, cursor);
    if (skipped) {
      cursor = skipped.next;
      continue;
    }
    if (source[cursor] === '[') bracketDepth += 1;
    else if (source[cursor] === ']') bracketDepth -= 1;
    cursor += 1;
  }

  if (bracketDepth !== 0) return null;
  return {
    isInner,
    body: source.slice(bodyStart, cursor - 1).trim(),
    end: cursor,
  };
}

/**
 * Returns whether an attribute body marks a pure test item or test module.
 *
 * @param {string} rawBody
 * @returns {boolean}
 */
function isPureTestAttribute(rawBody) {
  const body = stripCfgComments(rawBody).trim();
  const cfgMatch = /^cfg\s*\(/.exec(body);
  if (cfgMatch && body.endsWith(')')) {
    const inner = body.slice(cfgMatch[0].length, -1);
    return isPureTestCfg(inner);
  }
  return TEST_MACRO_PATH_RE.test(body);
}

const RUST_LEX_JUMP_RE =
  /\/\/[^\n]*|\/\*|\b(?:[bc])?r#*"|\b[bc]"[^"\\]*(?:\\.[^"\\]*)*"|"[^"\\]*(?:\\.[^"\\]*)*"|(?:\bb'|')(?:\\(?:x[0-9a-fA-F]{2}|u\{[^}]*\}|.)|[^'\\])'|#\s*!?\s*\[/g;

/**
 * Strips comments, char/byte/C literals, byte/C raw strings, and `#[cfg(test)]`
 * / `#[test]` / `#![cfg(test)]` items while preserving ordinary raw strings
 * (`r#*"..."#*`), exact line numbers, and `// i18n-allow:` lines.
 *
 * @param {string} source
 * @returns {{ stripped: string, allowLines: Set<number> }}
 */
export function stripRustTestAndComments(source) {
  /** @type {Set<number>} */
  const allowLines = new Set();
  const hasAllow = source.includes('i18n-allow:');
  /** @type {string[]} */
  const chunks = [];
  const n = source.length;
  let keptFrom = 0;

  RUST_LEX_JUMP_RE.lastIndex = 0;
  let m;
  while ((m = RUST_LEX_JUMP_RE.exec(source)) !== null) {
    const i = m.index;
    const tok = m[0];
    const ch = tok[0];

    if (ch === '"') {
      continue;
    }

    if (
      ch === "'" ||
      (ch === 'b' && tok[1] === "'") ||
      ((ch === 'b' || ch === 'c') && tok[1] === '"')
    ) {
      if (keptFrom < i) chunks.push(source.slice(keptFrom, i));
      chunks.push(blankPreservingNewlines(source, i, i + tok.length));
      keptFrom = i + tok.length;
      continue;
    }

    if (ch === '/' && tok[1] === '/') {
      const end = i + tok.length;
      if (hasAllow && ALLOW_COMMENT_RE.test(tok)) {
        allowLines.add(lineOf(source, i));
      }
      if (keptFrom < i) chunks.push(source.slice(keptFrom, i));
      chunks.push(' '.repeat(tok.length));
      keptFrom = end;
      continue;
    }

    if (ch === '#') {
      const attr = parseAttributeHeader(source, i);
      if (attr && isPureTestAttribute(attr.body)) {
        if (attr.isInner) {
          return {
            stripped: blankPreservingNewlines(source, 0, n),
            allowLines,
          };
        }
        const start = i;
        let cursor = attr.end;
        let parenBracketDepth = 0;
        while (cursor < n) {
          const inner = skipRustNonCodeOrLiteral(source, cursor);
          if (inner) {
            cursor = inner.next;
            continue;
          }
          const c = source[cursor];
          if (c === '(' || c === '[') {
            parenBracketDepth += 1;
          } else if (c === ')' || c === ']') {
            if (parenBracketDepth > 0) parenBracketDepth -= 1;
          } else if (parenBracketDepth === 0 && (c === ';' || c === '{')) {
            break;
          }
          cursor += 1;
        }
        if (cursor < n && source[cursor] === ';') {
          cursor += 1;
        } else if (cursor < n && source[cursor] === '{') {
          let braceDepth = 0;
          while (cursor < n) {
            const inner = skipRustNonCodeOrLiteral(source, cursor);
            if (inner) {
              cursor = inner.next;
              continue;
            }
            if (source[cursor] === '{') {
              braceDepth += 1;
              cursor += 1;
            } else if (source[cursor] === '}') {
              braceDepth -= 1;
              cursor += 1;
              if (braceDepth === 0) break;
            } else {
              cursor += 1;
            }
          }
        }
        if (keptFrom < start) chunks.push(source.slice(keptFrom, start));
        chunks.push(blankPreservingNewlines(source, start, cursor));
        keptFrom = cursor;
        RUST_LEX_JUMP_RE.lastIndex = cursor;
      }
      continue;
    }

    const skipped = skipRustNonCodeOrLiteral(source, i);
    if (!skipped) continue;

    if (hasAllow && skipped.kind === 'comment') {
      recordAllowCommentLines(
        source.slice(i, skipped.next),
        lineOf(source, i),
        allowLines
      );
    }
    if (skipped.kind === 'comment' || skipped.kind === 'masked') {
      if (keptFrom < i) chunks.push(source.slice(keptFrom, i));
      chunks.push(
        skipped.singleLine
          ? ' '.repeat(skipped.next - i)
          : blankPreservingNewlines(source, i, skipped.next)
      );
      keptFrom = skipped.next;
    }
    RUST_LEX_JUMP_RE.lastIndex = skipped.next;
  }

  if (keptFrom === 0) {
    return { stripped: source, allowLines };
  }
  if (keptFrom < n) chunks.push(source.slice(keptFrom, n));
  return { stripped: chunks.join(''), allowLines };
}

/**
 * Unescapes common Rust string literal escapes for prose classification.
 *
 * @param {string} raw
 * @returns {string}
 */
function unescapeRustLiteral(raw) {
  return raw
    .replace(/\\\r?\n[ \t]*/g, '')
    .replace(/\\n/g, '\n')
    .replace(/\\r/g, '\r')
    .replace(/\\t/g, '\t')
    .replace(/\\(["'\\])/g, '$1');
}

/**
 * Returns whether `rawLiteral` is multi-word English UI prose (zero-FP filter).
 *
 * @param {string} rawLiteral
 * @param {boolean} [isRaw]
 * @returns {boolean}
 */
export function isEnglishProseLiteral(rawLiteral, isRaw = false) {
  const text = (isRaw ? rawLiteral : unescapeRustLiteral(rawLiteral)).trim();
  if (!text || !/\s/.test(text)) return false;
  if (!/[a-z]/.test(text)) return false;
  if (BRAND_EXEMPT.has(text)) return false;
  if (URL_OR_PATH_RE.test(text)) return false;
  if (ARIA_OR_CSS_RE.test(text)) return false;
  if (SHORTCUT_RE.test(text)) return false;
  if (SQL_PREFIX_RE.test(text)) return false;
  if (LOG_PREFIX_RE.test(text)) return false;
  if (CSS_MEASURE_RE.test(text)) return false;
  if (!ENGLISH_PROSE_RE.test(text)) return false;

  const words = text.split(/\s+/).filter(token => /[A-Za-z]/.test(token));
  return words.length >= 2;
}

/**
 * Extracts top-level string literals (both `"..."` and `r#*"..."#*`) inside
 * balanced parentheses starting at `(`, tracking `argIndex`.
 *
 * @param {string} source
 * @param {number} openParenIdx
 * @returns {Array<{ raw: string, index: number, argIndex: number, isRaw: boolean }>}
 */
function extractTopLevelStrings(source, openParenIdx) {
  /** @type {Array<{ raw: string, index: number, argIndex: number, isRaw: boolean }>} */
  const literals = [];
  const n = source.length;
  let depth = 0;
  let argIndex = 0;
  let i = openParenIdx;

  while (i < n) {
    const ch = source[i];
    const skipped = skipRustNonCodeOrLiteral(source, i);
    if (skipped) {
      if (
        depth === 1 &&
        (skipped.kind === 'string' || skipped.kind === 'raw') &&
        skipped.contentStart !== undefined &&
        skipped.contentEnd !== undefined
      ) {
        literals.push({
          raw: source.slice(skipped.contentStart, skipped.contentEnd),
          index: skipped.contentStart - 1,
          argIndex,
          isRaw: skipped.kind === 'raw',
        });
      }
      i = skipped.next;
      continue;
    }

    if (ch === '(' || ch === '[' || ch === '{') {
      depth += 1;
    } else if (ch === ')' || ch === ']' || ch === '}') {
      depth -= 1;
      if (depth === 0) break;
    } else if (ch === ',' && depth === 1) {
      argIndex += 1;
    }
    i += 1;
  }

  return literals;
}

/**
 * Collects `.rs` files under every root of `SCAN_ROOTS`, filtering out excluded
 * directories, test suffixes, a root-level `showcase.rs`, and `#[cfg(test)] mod`
 * child modules.
 *
 * @param {string} repoRoot
 * @returns {Array<{ absPath: string, relPath: string, content: string }>}
 */
function collectProductionFiles(repoRoot) {
  const roots = SCAN_ROOTS.filter(root => existsSync(join(repoRoot, root)));
  if (roots.length === 0) {
    throw new Error(
      `No source root found under ${repoRoot}: ${SCAN_ROOTS.join(', ')}`
    );
  }
  return roots.flatMap(root => collectRootProductionFiles(repoRoot, root));
}

/**
 * Collects the production `.rs` files of one source root.
 *
 * @param {string} repoRoot
 * @param {string} root
 * @returns {Array<{ absPath: string, relPath: string, content: string }>}
 */
function collectRootProductionFiles(repoRoot, root) {
  const rootDir = join(repoRoot, root);

  /** @type {string[]} */
  const allRs = [];
  /** @param {string} dir */
  function walk(dir) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile() && entry.name.endsWith('.rs')) allRs.push(full);
    }
  }
  walk(rootDir);
  allRs.sort();

  /** @type {Array<{ absPath: string, relPath: string }>} */
  const candidates = [];
  for (const absPath of allRs) {
    const relFromRoot = relative(rootDir, absPath).split(sep).join('/');
    if (
      EXCLUDED_PATH_RE.test(relFromRoot) ||
      EXCLUDED_FILE_RE.test(relFromRoot) ||
      relFromRoot === 'showcase.rs'
    ) {
      continue;
    }
    candidates.push({
      absPath,
      relPath: `${root}/${relFromRoot}`,
    });
  }

  /** @type {string[]} */
  const testRoots = [];
  const isTestModule = (/** @type {string} */ absPath) =>
    testRoots.some(
      root => absPath === `${root}.rs` || absPath.startsWith(`${root}${sep}`)
    );

  /** @type {Map<string, string>} */
  const rawContents = new Map();
  for (const item of candidates) {
    const content = readFileSync(item.absPath, 'utf8');
    rawContents.set(item.absPath, content);
    if (!content.includes('#[') || !content.includes('mod ')) {
      continue;
    }
    const lines = content.split('\n');
    const name = basename(item.absPath);
    const childDir = ['lib.rs', 'main.rs', 'mod.rs'].includes(name)
      ? dirname(item.absPath)
      : join(dirname(item.absPath), name.slice(0, -'.rs'.length));

    let lineOffset = 0;
    /** @type {number[]} */
    const lineStarts = new Array(lines.length);
    for (let i = 0; i < lines.length; i += 1) {
      lineStarts[i] = lineOffset;
      lineOffset += lines[i].length + 1;
    }

    for (let i = 0; i < lines.length; i += 1) {
      const modMatch = MOD_DECL_RE.exec(lines[i]);
      if (!modMatch) continue;
      let cursor = lineStarts[i];
      let isTest = false;
      // Walk backward across adjacent attribute blocks immediately above `mod`.
      let scan = cursor - 1;
      while (scan >= 0) {
        while (scan >= 0 && /\s/.test(content[scan])) scan -= 1;
        if (scan < 0 || content[scan] !== ']') break;
        const hashIdx = content.lastIndexOf('#', scan);
        if (hashIdx === -1) break;
        const attr = parseAttributeHeader(content, hashIdx);
        if (!attr || attr.end - 1 !== scan) break;
        if (isPureTestAttribute(attr.body)) {
          isTest = true;
          break;
        }
        scan = hashIdx - 1;
      }
      if (isTest) {
        testRoots.push(join(childDir, modMatch[1]));
      }
    }
  }

  return candidates
    .filter(item => !isTestModule(item.absPath))
    .map(item => ({
      absPath: item.absPath,
      relPath: item.relPath,
      content: /** @type {string} */ (rawContents.get(item.absPath)),
    }));
}

/**
 * Returns the trimmed line containing character `offset` in `source`.
 *
 * @param {string} source
 * @param {number} offset
 * @returns {string}
 */
function lineSnippetAt(source, offset) {
  const lineStart = source.lastIndexOf('\n', offset - 1) + 1;
  const lineEnd = source.indexOf('\n', offset);
  return (
    lineEnd === -1 ? source.slice(lineStart) : source.slice(lineStart, lineEnd)
  ).trim();
}

const SINK_PRECHECK_RE =
  /\.(?:child|snapshot_text|placeholder|label|title|tooltip|notify_success|show_line_toast|message)\s*\(|\b(?:TextField::new|Self::new|show_error|Notification::(?:info|success|warning|error)|NotificationCheck::new|NotificationAction::new|(?:action_)?button)\s*\(|\bconst\s+[A-Z0-9_]*PLACEHOLDER\s*:/;
const PROSE_START_PRECHECK_RE = /(?:r#*"\s*|"(?:\\[\s\S]|\s)*)[A-Z]/;

/**
 * Scans one Rust production source string for hardcoded English UI literals.
 *
 * @param {string} source
 * @param {string} relPath
 * @returns {Array<{ line: number, text: string, snippet: string }>}
 */
export function scanRustSourceForI18nLiterals(source, relPath) {
  if (!SINK_PRECHECK_RE.test(source) || !PROSE_START_PRECHECK_RE.test(source)) {
    return [];
  }
  const { stripped, allowLines } = stripRustTestAndComments(source);
  const isTextFieldImpl = relPath.endsWith('/text_field.rs');

  // Consume arbitrary string and raw string literals in alt 1 so sink starters
  // inside strings cannot match.
  const tokenRe =
    /(?:\br(#*)"[\s\S]*?"\1|"[^"\\]*(?:\\.[^"\\]*)*")|\.(child|snapshot_text|placeholder|label|title|tooltip|notify_success|show_line_toast|message)\s*\(|(?<!\.)\b(TextField::new|Self::new|show_error|Notification::(?:info|success|warning|error)|NotificationCheck::new|NotificationAction::new|(?:action_)?button)\s*\(|\bconst\s+[A-Z0-9_]*PLACEHOLDER\s*:\s*&str\s*=\s*/g;

  /** @type {Array<{ line: number, text: string, snippet: string }>} */
  const hits = [];
  /** @type {Set<number>} */
  const seenLiteralOffsets = new Set();

  let match;
  while ((match = tokenRe.exec(stripped)) !== null) {
    const dotMethod = match[2];
    const fnCall = match[3];
    const isConstPlaceholder =
      !dotMethod && !fnCall && match[0].startsWith('const');

    if (isConstPlaceholder) {
      const valIdx = match.index + match[0].length;
      const skipped = skipRustNonCodeOrLiteral(stripped, valIdx);
      if (
        skipped &&
        (skipped.kind === 'string' || skipped.kind === 'raw') &&
        skipped.contentStart !== undefined &&
        skipped.contentEnd !== undefined
      ) {
        const litIdx = skipped.contentStart - 1;
        const isRaw = skipped.kind === 'raw';
        const raw = stripped.slice(skipped.contentStart, skipped.contentEnd);
        const line = lineOf(stripped, litIdx);
        if (
          !seenLiteralOffsets.has(litIdx) &&
          !allowLines.has(line) &&
          !allowLines.has(line - 1) &&
          isEnglishProseLiteral(raw, isRaw)
        ) {
          seenLiteralOffsets.add(litIdx);
          hits.push({
            line,
            text: isRaw ? raw : unescapeRustLiteral(raw),
            snippet: lineSnippetAt(source, litIdx),
          });
        }
      }
      continue;
    }

    const sinkName = dotMethod ?? fnCall;
    if (!sinkName) continue;
    if (sinkName === 'Self::new' && !isTextFieldImpl) continue;

    const expectedArgIndex = SINK_ARG_INDEX[sinkName];
    if (expectedArgIndex === undefined) continue;

    const openParenIdx = match.index + match[0].length - 1;
    const callLine = lineOf(stripped, match.index);
    const args = extractTopLevelStrings(stripped, openParenIdx);

    for (const arg of args) {
      if (arg.argIndex !== expectedArgIndex) continue;
      if (seenLiteralOffsets.has(arg.index)) continue;
      const line = lineOf(stripped, arg.index);
      const allowed =
        allowLines.has(line) ||
        allowLines.has(line - 1) ||
        (line - callLine <= 4 &&
          (allowLines.has(callLine) || allowLines.has(callLine - 1)));
      if (allowed) continue;
      if (!isEnglishProseLiteral(arg.raw, arg.isRaw)) continue;
      seenLiteralOffsets.add(arg.index);
      hits.push({
        line,
        text: arg.isRaw ? arg.raw : unescapeRustLiteral(arg.raw),
        snippet: lineSnippetAt(source, arg.index),
      });
    }
  }

  return hits;
}

/**
 * Scans all production Rust files under `SCAN_ROOTS` and
 * returns per-file hit lists and counts.
 *
 * @param {string} [repoRoot]
 * @returns {{ scannedFiles: number, total: number, files: Record<string, number>, hitsByFile: Record<string, Array<{ line: number, text: string, snippet: string }>>, elapsedMs: number }}
 */
export function scanI18nLiterals(repoRoot = DEFAULT_REPO_ROOT) {
  const started = performance.now();
  const sources = collectProductionFiles(repoRoot);
  /** @type {Record<string, number>} */
  const files = {};
  /** @type {Record<string, Array<{ line: number, text: string, snippet: string }>>} */
  const hitsByFile = {};
  let total = 0;

  for (const item of sources) {
    const hits = scanRustSourceForI18nLiterals(item.content, item.relPath);
    if (hits.length > 0) {
      files[item.relPath] = hits.length;
      hitsByFile[item.relPath] = hits;
      total += hits.length;
    }
  }

  return {
    scannedFiles: sources.length,
    total,
    files,
    hitsByFile,
    elapsedMs: performance.now() - started,
  };
}

/**
 * Loads and validates the ratchet baseline JSON file.
 *
 * @param {string} ratchetPath
 * @returns {{ total: number, files: Record<string, number> }}
 */
function loadValidatedRatchet(ratchetPath) {
  if (!existsSync(ratchetPath)) {
    throw new Error(`Missing i18n ratchet baseline file: ${ratchetPath}`);
  }
  const parsed = JSON.parse(readFileSync(ratchetPath, 'utf8'));
  if (
    !parsed ||
    typeof parsed !== 'object' ||
    Array.isArray(parsed) ||
    !Number.isInteger(parsed.total) ||
    parsed.total < 0 ||
    !parsed.files ||
    typeof parsed.files !== 'object' ||
    Array.isArray(parsed.files)
  ) {
    throw new Error(
      `Invalid i18n ratchet schema in ${ratchetPath}: expected { total: integer >= 0, files: { [path]: positive integer } }`
    );
  }

  let sum = 0;
  for (const [file, ceiling] of Object.entries(parsed.files)) {
    if (!Number.isInteger(ceiling) || ceiling <= 0) {
      throw new Error(
        `Invalid ratchet ceiling for "${file}" in ${ratchetPath}: expected positive integer, got ${String(ceiling)}`
      );
    }
    sum += ceiling;
  }

  if (sum !== parsed.total) {
    throw new Error(
      `Ratchet total mismatch in ${ratchetPath}: total=${parsed.total} but sum(files)=${sum}`
    );
  }

  return /** @type {{ total: number, files: Record<string, number> }} */ (
    parsed
  );
}

/**
 * Formats and writes `scan` counts as the new ratchet baseline.
 *
 * @param {string} ratchetPath
 * @param {{ total: number, files: Record<string, number> }} scan
 */
function writeRatchetFile(ratchetPath, scan) {
  const sortedFiles = Object.fromEntries(
    Object.entries(scan.files).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
  );
  const payload = {
    total: scan.total,
    files: sortedFiles,
  };
  writeFileSync(ratchetPath, `${JSON.stringify(payload, null, 2)}\n`);
}

/**
 * Compares scan results against `ratchetPath`, supporting `'check'`,
 * `'tighten'` (check first, rewrite only when zero regressions), and `'write'`.
 *
 * @param {{ repoRoot?: string, ratchetPath?: string, mode?: 'check' | 'tighten' | 'write', write?: boolean }} [options]
 * @returns {{ ok: boolean, total: number, scannedFiles: number, elapsedMs: number, failures: Array<{ file: string, count: number, ceiling: number, hits: Array<{ line: number, text: string, snippet: string }> }>, improvements: Array<{ file: string, count: number, ceiling: number }>, tightened: boolean }}
 */
export function checkI18nRatchet(options = {}) {
  const repoRoot = options.repoRoot ?? DEFAULT_REPO_ROOT;
  const ratchetPath =
    options.ratchetPath ?? join(repoRoot, 'scripts/ci/i18n-ratchet.json');
  const mode = options.mode ?? (options.write ? 'write' : 'check');

  const scan = scanI18nLiterals(repoRoot);

  if (mode === 'write') {
    writeRatchetFile(ratchetPath, scan);
    return {
      ok: true,
      total: scan.total,
      scannedFiles: scan.scannedFiles,
      elapsedMs: scan.elapsedMs,
      failures: [],
      improvements: [],
      tightened: true,
    };
  }

  const ratchet = loadValidatedRatchet(ratchetPath);
  const allowed = ratchet.files;

  /** @type {Array<{ file: string, count: number, ceiling: number, hits: Array<{ line: number, text: string, snippet: string }> }>} */
  const failures = [];
  for (const [file, count] of Object.entries(scan.files)) {
    const ceiling = allowed[file] ?? 0;
    if (count > ceiling) {
      failures.push({
        file,
        count,
        ceiling,
        hits: scan.hitsByFile[file] ?? [],
      });
    }
  }

  /** @type {Array<{ file: string, count: number, ceiling: number }>} */
  const improvements = [];
  for (const [file, ceiling] of Object.entries(allowed)) {
    const count = scan.files[file] ?? 0;
    if (count < ceiling) {
      improvements.push({ file, count, ceiling });
    }
  }

  let tightened = false;
  if (mode === 'tighten' && failures.length === 0 && improvements.length > 0) {
    writeRatchetFile(ratchetPath, scan);
    tightened = true;
  }

  return {
    ok: failures.length === 0,
    total: scan.total,
    scannedFiles: scan.scannedFiles,
    elapsedMs: scan.elapsedMs,
    failures,
    improvements,
    tightened,
  };
}

/**
 * CLI entrypoint.
 *
 * @param {string[]} argv
 */
function main(argv) {
  /** @type {'check' | 'tighten' | 'write'} */
  let mode = 'check';
  let repoRoot = DEFAULT_REPO_ROOT;
  /** @type {string | null} */
  let explicitRatchetPath = null;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--write' || arg === '--update-baseline') {
      mode = 'write';
    } else if (arg === '--tighten') {
      mode = 'tighten';
    } else if (arg === '--repo-root' && argv[i + 1]) {
      repoRoot = resolve(argv[++i]);
    } else if (arg === '--ratchet' && argv[i + 1]) {
      explicitRatchetPath = resolve(argv[++i]);
    } else {
      throw new Error(
        `Unknown argument "${arg}". Usage: node packages/frontend/scripts/check-i18n-literals.mjs [--tighten | --write] [--repo-root <dir>] [--ratchet <file>]`
      );
    }
  }

  const ratchetPath =
    explicitRatchetPath ?? join(repoRoot, 'scripts/ci/i18n-ratchet.json');
  const result = checkI18nRatchet({ repoRoot, ratchetPath, mode });
  const elapsed = result.elapsedMs.toFixed(1);

  if (mode === 'write') {
    console.log(
      `Wrote ${ratchetPath} (total=${result.total}, scanned=${result.scannedFiles} files in ${elapsed} ms).`
    );
    return;
  }

  if (!result.ok) {
    for (const fail of result.failures) {
      console.error(
        `i18n literal ratchet exceeded in ${fail.file} (${fail.count} > ceiling ${fail.ceiling}):`
      );
      for (const hit of fail.hits) {
        console.error(`${fail.file}:${hit.line}: ${hit.snippet}`);
      }
    }
    process.exitCode = 1;
    return;
  }

  if (mode === 'tighten') {
    if (result.tightened) {
      console.log(
        `Tightened ${ratchetPath} (total=${result.total}, scanned=${result.scannedFiles} files in ${elapsed} ms).`
      );
    } else {
      console.log(
        `i18n literal ratchet already tight (${result.total} tracked across ${result.scannedFiles} files in ${elapsed} ms).`
      );
    }
    return;
  }

  for (const item of result.improvements) {
    console.log(
      `Hint: ${item.file} dropped from ${item.ceiling} to ${item.count}; run node packages/frontend/scripts/check-i18n-literals.mjs --tighten to lower the ceiling.`
    );
  }

  console.log(
    `i18n literal ratchet passed (${result.total} tracked across ${result.scannedFiles} files in ${elapsed} ms).`
  );
}

const isMain =
  process.argv[1] &&
  resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isMain) {
  try {
    main(process.argv.slice(2));
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exitCode = 1;
  }
}
