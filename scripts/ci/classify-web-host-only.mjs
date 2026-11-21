#!/usr/bin/env node
// Classify changed paths for CI.

import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

export const ZERO_SHA = '0000000000000000000000000000000000000000';

export const TRUNK_REFS = Object.freeze(
  new Set([
    'darksky/np/nc',
    'canary',
    'darksky/native-playground',
    'main',
    'refs/heads/darksky/np/nc',
    'refs/heads/canary',
    'refs/heads/darksky/native-playground',
    'refs/heads/main',
  ])
);

// Events that always run every lane, Apple jobs included.
const FULL_RUN_EVENTS = Object.freeze(
  new Set(['pull_request', 'workflow_dispatch'])
);

// A change under these paths runs the macOS and iOS jobs on topic branches.
const APPLE_PATH_PREFIXES = [
  '.cargo/',
  '.github/actions/setup-sccache-r2/',
  '.github/actions/show-sccache-stats/',
];

const APPLE_PATHS = new Set([
  '.github/workflows/native-playground.yml',
  '.github/workflows/np-mobile.yml',
  'packages/ui/ui/tests/metal_atlas_fence.rs',
  'scripts/ci/classify-web-host-only.mjs',
  'scripts/ci/classify-web-host-only.test.mjs',
]);

// An Apple directory or Apple source file, such as `platform/macos.rs` or `cloud/macos_http.rs`.
const APPLE_SEGMENT_OR_MANIFEST_RE =
  /(?:^|\/)(?:(?:macos|ios)(?:[_-][^/]+)?|[a-z0-9_-]*[_-](?:macos|ios)|apple(?:_[^/]+)?|[a-z0-9_-]*_apple)(?=\/|\.[^/]+$)|\.(?:swift|metal|m|mm)$|(?:^|\/)(?:Cargo\.toml|Cargo\.lock|build\.rs|rust-toolchain\.toml)$/;

// Source text that compiles only for Apple targets.
export const APPLE_TARGET_CFG_RE =
  /\btarget_os\s*=\s*"(?:macos|ios)"|\btarget_vendor\s*=\s*"apple"/;

export function isAppleSpecificPath(filePath) {
  return (
    APPLE_PATHS.has(filePath) ||
    APPLE_PATH_PREFIXES.some(prefix => filePath.startsWith(prefix)) ||
    APPLE_SEGMENT_OR_MANIFEST_RE.test(filePath)
  );
}

export const WEB_HOST_ONLY_ALLOWLIST = Object.freeze(
  new Set([
    'packages/frontend/hosts/web/src/idb-storage.js',
    'packages/frontend/hosts/web/src/cloud-transport.js',
    'packages/frontend/hosts/web/src/auth-intent.js',
    'packages/frontend/hosts/web/src/auth-host.js',
    'packages/frontend/hosts/web/auth-captcha-frame.html',
    'packages/frontend/hosts/web/desktop/boot.js',
    'packages/frontend/hosts/web/desktop/start.js',
    'packages/frontend/hosts/web/desktop/index.html',
    'packages/frontend/hosts/web/tests/idb-storage.test.mjs',
    'packages/frontend/hosts/web/tests/cloud-transport.test.mjs',
    'packages/frontend/hosts/web/tests/auth-callback.test.mjs',
    'packages/frontend/hosts/web/tests/auth-and-replication.browser.mjs',
    'packages/frontend/hosts/web/tests/captcha-load.browser.mjs',
    'packages/frontend/hosts/web/tests/desktop.test.mjs',
    'packages/frontend/hosts/web/tests/dual-shell-save.browser.mjs',
  ])
);

const DESKTOP_LEAF_DIRS = [
  'packages/frontend/desktop/src/',
  'packages/frontend/desktop/tests/',
];

// The native desktop host is a leaf crate: no other workspace crate depends on it.
// Its manifest can change the shared dependency graph, so it is not a leaf path.
const DESKTOP_HOST_DIR = 'packages/frontend/hosts/desktop/';

function noFastLane(reason) {
  return {
    webHostOnly: false,
    desktopLeafOnly: false,
    desktopRsOnly: false,
    desktopHostOnly: false,
    backendOnly: false,
    webWrapperOnly: false,
    appleSpecific: true,
    reason,
    checkedPaths: [],
  };
}

function fullRunReason(forceAll, ref, event) {
  if (forceAll === true || forceAll === 'true') return 'force_all';
  if (isTrunkRef(ref)) return 'trunk_ref';
  if (event === 'pull_request' || ref.trim().startsWith('refs/pull/')) {
    return 'pull_request';
  }
  if (FULL_RUN_EVENTS.has(event)) return event;
  return null;
}

export function isTrunkRef(ref) {
  return typeof ref === 'string' && TRUNK_REFS.has(ref.trim());
}

export function isValidBaseSha(baseSha) {
  if (typeof baseSha !== 'string') return false;
  const trimmed = baseSha.trim();
  return /^[0-9a-f]{7,64}$/i.test(trimmed) && !/^0+$/.test(trimmed);
}

function parseNulTokens(raw) {
  if (raw === '') return { valid: true, entries: [] };
  const tokens = raw.split('\0');
  if (tokens[tokens.length - 1] === '') {
    tokens.pop();
  }
  const entries = [];
  let i = 0;
  while (i < tokens.length) {
    const status = tokens[i++];
    if (/^[RC]\d*$/.test(status)) {
      const oldPath = tokens[i++];
      const newPath = tokens[i++];
      if (!oldPath || !newPath) {
        return { valid: false, entries: [] };
      }
      entries.push({ status, paths: [oldPath, newPath] });
    } else if (/^[AMDT]$/.test(status)) {
      const filePath = tokens[i++];
      if (!filePath) {
        return { valid: false, entries: [] };
      }
      entries.push({ status, paths: [filePath] });
    } else {
      return { valid: false, entries: [] };
    }
  }
  return { valid: true, entries };
}

function parseTabLines(lines) {
  const entries = [];
  for (const rawLine of lines) {
    if (typeof rawLine !== 'string') {
      return { valid: false, entries: [] };
    }
    if (rawLine.length === 0) continue;
    const parts = rawLine.split('\t');
    const status = parts[0];
    if (/^[RC]\d*$/.test(status)) {
      if (parts.length !== 3 || !parts[1] || !parts[2]) {
        return { valid: false, entries: [] };
      }
      entries.push({ status, paths: [parts[1], parts[2]] });
    } else if (/^[AMDT]$/.test(status)) {
      if (parts.length !== 2 || !parts[1]) {
        return { valid: false, entries: [] };
      }
      entries.push({ status, paths: [parts[1]] });
    } else {
      return { valid: false, entries: [] };
    }
  }
  return { valid: true, entries };
}

export function parseNameStatus(input) {
  if (Buffer.isBuffer(input)) {
    return parseNulTokens(input.toString('utf8'));
  }
  if (typeof input === 'string') {
    if (input.includes('\0')) {
      return parseNulTokens(input);
    }
    return parseTabLines(input.split(/\r?\n/));
  }
  if (Array.isArray(input)) {
    return parseTabLines(input);
  }
  return { valid: false, entries: [] };
}

export function classifyWebHostOnly(options = {}) {
  const {
    nameStatus,
    nameStatusLines,
    forceAll = false,
    baseSha,
    ref = '',
    event = '',
    contentTouchesApple = false,
  } = options;

  const fullRun = fullRunReason(forceAll, ref, event);
  if (fullRun) {
    return noFastLane(fullRun);
  }
  if (baseSha !== undefined && !isValidBaseSha(baseSha)) {
    return noFastLane('invalid_base');
  }

  const rawInput = nameStatus !== undefined ? nameStatus : nameStatusLines;
  if (rawInput === undefined || rawInput === null) {
    return noFastLane('missing_diff');
  }

  const parsed = parseNameStatus(rawInput);
  if (!parsed.valid) {
    return noFastLane('invalid_name_status');
  }
  if (parsed.entries.length === 0) {
    return noFastLane('empty_diff');
  }

  const checkedPaths = parsed.entries.flatMap(entry => entry.paths);
  const webHostOnly = checkedPaths.every(filePath =>
    WEB_HOST_ONLY_ALLOWLIST.has(filePath)
  );
  const isDesktopHostPath = filePath =>
    filePath.startsWith(DESKTOP_HOST_DIR) &&
    !/(?:^|\/)(?:Cargo\.toml|build\.rs)$/.test(filePath);
  const isDesktopRustPath = filePath =>
    filePath.endsWith('.rs') &&
    (isDesktopHostPath(filePath) ||
      DESKTOP_LEAF_DIRS.some(dir => filePath.startsWith(dir)));
  const desktopRsOnly = checkedPaths.every(isDesktopRustPath);
  const appleSpecific =
    contentTouchesApple === true ||
    checkedPaths.some(
      filePath =>
        isAppleSpecificPath(filePath) ||
        (contentTouchesApple instanceof Set &&
          contentTouchesApple.has(filePath))
    );
  return {
    webHostOnly,
    desktopLeafOnly:
      !webHostOnly &&
      checkedPaths.every(
        filePath =>
          WEB_HOST_ONLY_ALLOWLIST.has(filePath) ||
          isDesktopRustPath(filePath) ||
          isDesktopHostPath(filePath)
      ),
    desktopRsOnly,
    desktopHostOnly: checkedPaths.every(isDesktopHostPath),
    backendOnly: checkedPaths.every(filePath =>
      filePath.startsWith('packages/backend/')
    ),
    webWrapperOnly: checkedPaths.every(filePath =>
      filePath.startsWith('packages/frontend/hosts/web/')
    ),
    appleSpecific,
    reason: webHostOnly ? 'allowlist_only' : 'non_allowlist_path',
    checkedPaths,
  };
}

function runGitDiff(cwd, args) {
  return execFileSync('git', ['diff', '--name-status', '-z', ...args], {
    cwd,
    encoding: 'buffer',
    maxBuffer: 64 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
}

function hasRangeOverlap(ranges, start, count) {
  if (count <= 0 || ranges.length === 0) return false;
  const end = start + count - 1;
  return ranges.some(([rStart, rEnd]) => rStart <= end && start <= rEnd);
}

// Finds 1-based inclusive [startLine, endLine] ranges of Rust items/blocks
// guarded by `#[cfg(...)]` attributes that match `APPLE_TARGET_CFG_RE`.
export function findAppleCfgBlockRanges(text) {
  const ranges = [];
  const len = text.length;
  let i = 0;
  let line = 1;

  const advance = count => {
    for (let k = 0; k < count; k++) {
      if (text[i + k] === '\n') line++;
    }
    i += count;
  };

  const skipWsAndComments = () => {
    while (i < len) {
      const ch = text[i];
      if (ch === ' ' || ch === '\t' || ch === '\r' || ch === '\n') {
        advance(1);
      } else if (ch === '/' && text[i + 1] === '/') {
        advance(2);
        while (i < len && text[i] !== '\n') advance(1);
      } else if (ch === '/' && text[i + 1] === '*') {
        advance(2);
        let depth = 1;
        while (i < len && depth > 0) {
          if (text[i] === '/' && text[i + 1] === '*') {
            depth++;
            advance(2);
          } else if (text[i] === '*' && text[i + 1] === '/') {
            depth--;
            advance(2);
          } else {
            advance(1);
          }
        }
      } else {
        break;
      }
    }
  };

  const skipStringOrChar = () => {
    const ch = text[i];
    if (ch === '"') {
      advance(1);
      while (i < len) {
        if (text[i] === '\\') {
          advance(Math.min(2, len - i));
        } else if (text[i] === '"') {
          advance(1);
          break;
        } else {
          advance(1);
        }
      }
      return true;
    }
    if (ch === 'r' && (text[i + 1] === '"' || text[i + 1] === '#')) {
      let hashes = 0;
      let j = i + 1;
      while (j < len && text[j] === '#') {
        hashes++;
        j++;
      }
      if (j < len && text[j] === '"') {
        advance(j - i + 1);
        const closing = `"${'#'.repeat(hashes)}`;
        while (i < len) {
          if (text.startsWith(closing, i)) {
            advance(closing.length);
            break;
          }
          advance(1);
        }
        return true;
      }
    }
    if (ch === "'") {
      // Distinguish char literal ('a', '\n', '\'') from lifetime ('a).
      if (text[i + 1] === '\\') {
        const end = text.indexOf("'", i + 2);
        if (end !== -1 && end - i <= 8) {
          advance(end - i + 1);
          return true;
        }
      } else if (i + 2 < len && text[i + 2] === "'" && text[i + 1] !== '\n') {
        advance(3);
        return true;
      }
    }
    return false;
  };

  const consumeBracketGroup = () => {
    const startIdx = i;
    let depth = 0;
    while (i < len) {
      if (skipStringOrChar()) continue;
      if (
        (text[i] === '/' && text[i + 1] === '/') ||
        (text[i] === '/' && text[i + 1] === '*')
      ) {
        skipWsAndComments();
        continue;
      }
      if (text[i] === '[') {
        depth++;
        advance(1);
      } else if (text[i] === ']') {
        depth--;
        advance(1);
        if (depth === 0) break;
      } else {
        advance(1);
      }
    }
    return text.slice(startIdx, i);
  };

  const isAppleCfgAttr = attrBody =>
    /^\[\s*cfg(?:_attr)?\s*\(/.test(attrBody) &&
    APPLE_TARGET_CFG_RE.test(attrBody);

  const totalLines = text.split('\n').length;
  let outerBraceDepth = 0;

  while (i < len) {
    skipWsAndComments();
    if (i >= len) break;
    if (skipStringOrChar()) continue;

    if (text[i] === '#' && text[i + 1] === '!' && text[i + 2] === '[') {
      const attrStartLine = line;
      advance(2); // skip '#!'
      const attrBody = consumeBracketGroup();
      if (isAppleCfgAttr(attrBody)) {
        if (outerBraceDepth === 0) {
          ranges.push([attrStartLine, totalLines]);
        } else {
          const savedI = i;
          const savedLine = line;
          let depth = 1;
          while (i < len && depth > 0) {
            skipWsAndComments();
            if (i >= len) break;
            if (skipStringOrChar()) continue;
            if (text[i] === '{') {
              depth++;
            } else if (text[i] === '}') {
              depth--;
              if (depth === 0) {
                break;
              }
            }
            advance(1);
          }
          ranges.push([attrStartLine, line]);
          i = savedI;
          line = savedLine;
        }
      }
      continue;
    }

    if (text[i] === '#' && text[i + 1] === '[') {
      const attrStartLine = line;
      advance(1); // skip '#'
      const attrBody = consumeBracketGroup();
      if (isAppleCfgAttr(attrBody)) {
        // Scan the annotated item/block until its closing '}', ';', ',', or unpaired outer '}'.
        let braceDepth = 0;
        let parenDepth = 0;
        let bracketDepth = 0;
        let done = false;
        while (i < len && !done) {
          skipWsAndComments();
          if (i >= len) break;
          if (skipStringOrChar()) continue;
          if (
            braceDepth === 0 &&
            parenDepth === 0 &&
            bracketDepth === 0 &&
            text[i] === '#' &&
            text[i + 1] === '['
          ) {
            advance(1);
            consumeBracketGroup();
            continue;
          }
          const ch = text[i];
          if (ch === '(') {
            parenDepth++;
            advance(1);
          } else if (ch === ')') {
            if (parenDepth > 0) parenDepth--;
            advance(1);
          } else if (ch === '[') {
            bracketDepth++;
            advance(1);
          } else if (ch === ']') {
            if (bracketDepth > 0) bracketDepth--;
            advance(1);
          } else if (ch === '{') {
            braceDepth++;
            advance(1);
          } else if (ch === '}') {
            if (braceDepth > 0) {
              braceDepth--;
              if (braceDepth === 0 && parenDepth === 0 && bracketDepth === 0) {
                ranges.push([attrStartLine, line]);
                advance(1);
                done = true;
                continue;
              }
              advance(1);
            } else if (parenDepth === 0 && bracketDepth === 0) {
              ranges.push([attrStartLine, line]);
              done = true;
            } else {
              advance(1);
            }
          } else if (
            (ch === ';' || ch === ',') &&
            braceDepth === 0 &&
            parenDepth === 0 &&
            bracketDepth === 0
          ) {
            ranges.push([attrStartLine, line]);
            advance(1);
            done = true;
          } else {
            advance(1);
          }
        }
        if (!done) {
          ranges.push([attrStartLine, line]);
        }
      }
      continue;
    }

    if (text[i] === '{') {
      outerBraceDepth++;
    } else if (text[i] === '}' && outerBraceDepth > 0) {
      outerBraceDepth--;
    }
    advance(1);
  }

  return ranges;
}

function isSameRustModuleRename(oldPath, newPath) {
  const toModPath = filePath =>
    filePath.endsWith('.rs') &&
    !filePath.endsWith('/mod.rs') &&
    filePath !== 'mod.rs'
      ? `${filePath.slice(0, -3)}/mod.rs`
      : null;
  return toModPath(oldPath) === newPath || toModPath(newPath) === oldPath;
}

const SIMPLE_RUNTIME_APPLE_CFG_RE =
  /\bcfg![ \t]*\([ \t]*(?:target_os[ \t]*=[ \t]*"(?:macos|ios)"|target_vendor[ \t]*=[ \t]*"apple")[ \t]*\)/g;

function hasOnlyRuntimeAppleCfg(text) {
  return !APPLE_TARGET_CFG_RE.test(
    text.replace(SIMPLE_RUNTIME_APPLE_CFG_RE, ' ')
  );
}

// Returns the changed paths whose diff lines add/remove an Apple target cfg
// or touch lines inside a `#[cfg(...macos|ios|apple...)]` block, or `true`
// when diff/blob inspection fails (fail-closed).
function findAppleCfgPaths(cwd, oldRev, newRev, entries) {
  const hits = new Set();
  const blobCache = new Map();
  const readBlob = (rev, filePath) => {
    const key = `${rev}\0${filePath}`;
    if (!blobCache.has(key)) {
      blobCache.set(
        key,
        execFileSync('git', ['cat-file', '-p', `${rev}:${filePath}`], {
          cwd,
          encoding: 'utf8',
          maxBuffer: 32 * 1024 * 1024,
          stdio: ['ignore', 'pipe', 'pipe'],
        })
      );
    }
    return blobCache.get(key);
  };

  const blockRangeCache = new Map();
  const getBlockRanges = (rev, filePath) => {
    const key = `${rev}\0${filePath}`;
    if (!blockRangeCache.has(key)) {
      blockRangeCache.set(
        key,
        findAppleCfgBlockRanges(readBlob(rev, filePath))
      );
    }
    return blockRangeCache.get(key);
  };

  try {
    for (const { status, paths } of entries) {
      const oldPath = paths[0];
      const newPath = paths[paths.length - 1];
      const uniquePaths = [...new Set(paths)];
      let diffArgs = [
        'diff',
        '-U0',
        '--no-renames',
        '--no-ext-diff',
        oldRev,
        newRev,
        '--',
        ...uniquePaths,
      ];
      let diffedRenamedBlobs = false;
      let renamedBlobsChanged = false;
      if (
        /^R\d*$/.test(status) &&
        oldPath !== newPath &&
        isSameRustModuleRename(oldPath, newPath)
      ) {
        const oldBlob = readBlob(oldRev, oldPath);
        const newBlob = readBlob(newRev, newPath);
        if (oldBlob.includes('\0') || newBlob.includes('\0')) {
          paths.forEach(filePath => hits.add(filePath));
          continue;
        }
        if (
          hasOnlyRuntimeAppleCfg(oldBlob) &&
          hasOnlyRuntimeAppleCfg(newBlob)
        ) {
          diffArgs = [
            'diff',
            '-U0',
            '--no-ext-diff',
            `${oldRev}:${oldPath}`,
            `${newRev}:${newPath}`,
          ];
          diffedRenamedBlobs = true;
          renamedBlobsChanged = oldBlob !== newBlob;
        }
      }
      const diffText = execFileSync('git', diffArgs, {
        cwd,
        encoding: 'utf8',
        maxBuffer: 32 * 1024 * 1024,
        stdio: ['ignore', 'pipe', 'pipe'],
      });

      let matched = false;
      const hunks = [];
      for (const diffLine of diffText.split('\n')) {
        if (
          (diffLine.startsWith('+') && !diffLine.startsWith('+++ ')) ||
          (diffLine.startsWith('-') && !diffLine.startsWith('--- '))
        ) {
          if (APPLE_TARGET_CFG_RE.test(diffLine.slice(1))) {
            matched = true;
            break;
          }
        } else if (diffLine.startsWith('@@ ')) {
          const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(
            diffLine
          );
          if (m) {
            hunks.push({
              oldStart: Number(m[1]),
              oldCount: m[2] === undefined ? 1 : Number(m[2]),
              newStart: Number(m[3]),
              newCount: m[4] === undefined ? 1 : Number(m[4]),
            });
          }
        }
      }

      if (
        !matched &&
        diffedRenamedBlobs &&
        renamedBlobsChanged &&
        hunks.length === 0
      ) {
        matched = true;
      }

      if (!matched && hunks.length > 0) {
        const oldRanges =
          status !== 'A' && hunks.some(h => h.oldCount > 0)
            ? getBlockRanges(oldRev, oldPath)
            : [];
        const newRanges =
          status !== 'D' && hunks.some(h => h.newCount > 0)
            ? getBlockRanges(newRev, newPath)
            : [];
        matched = hunks.some(
          h =>
            hasRangeOverlap(oldRanges, h.oldStart, h.oldCount) ||
            hasRangeOverlap(newRanges, h.newStart, h.newCount)
        );
      }

      if (matched) {
        paths.forEach(filePath => hits.add(filePath));
      }
    }
  } catch {
    return true;
  }
  return hits;
}

export function classifyGitDiff({
  baseSha,
  head = 'HEAD',
  forceAll = false,
  ref = '',
  event = '',
  cwd = process.cwd(),
} = {}) {
  const fullRun = fullRunReason(forceAll, ref, event);
  if (fullRun) {
    return noFastLane(fullRun);
  }
  if (!isValidBaseSha(baseSha)) {
    return noFastLane('invalid_base');
  }

  const trimmedBase = baseSha.trim();
  const gitOpts = {
    cwd,
    encoding: 'buffer',
    stdio: ['ignore', 'pipe', 'pipe'],
  };

  let mergeBase;
  try {
    execFileSync(
      'git',
      ['rev-parse', '--verify', '--quiet', `${trimmedBase}^{commit}`],
      gitOpts
    );
    execFileSync(
      'git',
      ['rev-parse', '--verify', '--quiet', `${head}^{commit}`],
      gitOpts
    );
    mergeBase = execFileSync('git', ['merge-base', trimmedBase, head], gitOpts)
      .toString('utf8')
      .trim();
  } catch {
    return noFastLane('unreachable_base');
  }

  const diffRange = `${trimmedBase}...${head}`;
  let diffBuf;
  try {
    diffBuf = runGitDiff(cwd, [diffRange]);
  } catch {
    return noFastLane('git_diff_error');
  }

  const parsed = parseNameStatus(diffBuf);
  const contentTouchesApple =
    parsed.valid &&
    !parsed.entries.some(entry => entry.paths.some(isAppleSpecificPath))
      ? findAppleCfgPaths(cwd, mergeBase, head, parsed.entries)
      : false;
  const classify = nameStatus =>
    classifyWebHostOnly({
      nameStatus,
      forceAll,
      baseSha: trimmedBase,
      ref,
      event,
      contentTouchesApple,
    });

  const initial = classify(diffBuf);
  if (
    !initial.webHostOnly &&
    !initial.desktopLeafOnly &&
    !initial.backendOnly &&
    !initial.webWrapperOnly
  ) {
    return initial;
  }

  if (!parsed.entries.some(entry => entry.status === 'A')) {
    return initial;
  }

  // Check both paths when Git detects a copy from a file that did not change.
  let copyDiffBuf;
  try {
    copyDiffBuf = runGitDiff(cwd, ['-C', '--find-copies-harder', diffRange]);
  } catch {
    return noFastLane('git_diff_error');
  }

  return classify(copyDiffBuf);
}

function parseCliArgs(argv) {
  const args = {
    baseSha: process.env.BASE ?? '',
    head: 'HEAD',
    forceAll: process.env.FORCE_ALL ?? 'false',
    ref: process.env.GITHUB_REF ?? process.env.GITHUB_REF_NAME ?? '',
    event: process.env.GITHUB_EVENT_NAME ?? '',
    githubOutput: process.env.GITHUB_OUTPUT ?? '',
    cwd: process.cwd(),
  };

  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    const value = argv[i + 1];
    if (flag === '--base' && value !== undefined) {
      args.baseSha = value;
      i++;
    } else if (flag === '--head' && value !== undefined) {
      args.head = value;
      i++;
    } else if (flag === '--force-all' && value !== undefined) {
      args.forceAll = value;
      i++;
    } else if (flag === '--ref' && value !== undefined) {
      args.ref = value;
      i++;
    } else if (flag === '--event' && value !== undefined) {
      args.event = value;
      i++;
    } else if (flag === '--github-output' && value !== undefined) {
      args.githubOutput = value;
      i++;
    } else if (flag === '--cwd' && value !== undefined) {
      args.cwd = value;
      i++;
    } else {
      throw new Error(`Unknown or incomplete argument: ${flag}`);
    }
  }
  return args;
}

function main() {
  const args = parseCliArgs(process.argv.slice(2));
  const result = classifyGitDiff({
    baseSha: args.baseSha,
    head: args.head,
    forceAll: args.forceAll,
    ref: args.ref,
    event: args.event,
    cwd: args.cwd,
  });

  if (args.githubOutput) {
    appendFileSync(
      args.githubOutput,
      `web_host_only=${result.webHostOnly}\n` +
        `desktop_leaf_only=${result.desktopLeafOnly}\n` +
        `desktop_rs_only=${result.desktopRsOnly}\n` +
        `desktop_host_only=${result.desktopHostOnly}\n` +
        `backend_only=${result.backendOnly}\n` +
        `web_wrapper_only=${result.webWrapperOnly}\n` +
        `apple_specific=${result.appleSpecific}\n`
    );
  }
  const summary =
    `web_host_only=${result.webHostOnly} ` +
    `(${result.reason}, ${result.checkedPaths.length} path(s))`;
  console.log(summary);
  console.log(`desktop_leaf_only=${result.desktopLeafOnly}`);
  console.log(`desktop_rs_only=${result.desktopRsOnly}`);
  console.log(`desktop_host_only=${result.desktopHostOnly}`);
  console.log(`apple_specific=${result.appleSpecific}`);
}

const isMain =
  process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href;
if (isMain) {
  main();
}
