// @ts-check

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  checkI18nRatchet,
  isEnglishProseLiteral,
  isPureTestCfg,
  scanRustSourceForI18nLiterals,
  stripRustTestAndComments,
} from './check-i18n-literals.mjs';

const SCRIPT_PATH = fileURLToPath(
  new URL('./check-i18n-literals.mjs', import.meta.url)
);

/**
 * Writes a relative file inside `root`, creating parent directories.
 *
 * @param {string} root
 * @param {string} relPath
 * @param {string} content
 */
function writeRel(root, relPath, content) {
  const full = join(root, relPath);
  mkdirSync(dirname(full), { recursive: true });
  writeFileSync(full, content);
}

test('isEnglishProseLiteral accepts multi-word UI prose and rejects tokens', () => {
  const positives = [
    'Page information',
    'Sign in',
    'Add tag',
    'Search or create tag…',
    'Restore this version? Your current page state will be archived first.',
    'Move this workspace to AFFiNE Cloud to invite collaborators.',
    'Copied link to clipboard',
    'Save & close',
  ];
  for (const text of positives) {
    assert.equal(isEnglishProseLiteral(text), true, `expected match: ${text}`);
  }

  const negatives = [
    '',
    'Cancel',
    'Loading...',
    'AFFiNE',
    'AFFiNE Cloud',
    'AFFiNE Pro',
    'desktop.explorer.menu',
    'flex items-center',
    'px-2 py-1',
    '--affine-text-primary',
    '12px 16px',
    '1px solid',
    'Cmd+K',
    'Cmd + K',
    'Ctrl + Shift + P',
    'Alt + ArrowLeft',
    'https://affine.pro docs',
    'http://localhost:3000 preview',
    '/Users/foo/Application Support',
    'SELECT id FROM docs',
    'DELETE FROM users WHERE id = 1',
    'CREATE TABLE items (id TEXT)',
    'ERROR failed to load document',
    'INFO worker started',
    'aria-label close',
    'YYYY MM DD',
  ];
  for (const text of negatives) {
    assert.equal(isEnglishProseLiteral(text), false, `expected skip: ${text}`);
  }
});

test('scans every explicit UI sink by exact arg index and catches raw strings', () => {
  const source = `
    fn non_ui_helpers() {
      let _ = anyhow!("The disk is full");
      let _ = i18n::tree_menu_label("Add collections", t);
      let _ = std::path::Path::new("Application Support").join("Workspace Data");
      let _ = "://";
      let _ = r#"SELECT id FROM docs WHERE title = "Hello world""#;
      let _ = button("No workspace tags", t.no_tags, palette, false);
      let _ = builder.button("id", "Element Label In Method");
      let _ = show_error(err_title, "Secondary error detail", window, cx);
    }

    fn render_panel() {
      let _ = div()
        .child(
          "Multiline child text",
        )
        .child(r#"Raw English label"#)
        .snapshot_text("Change workspace avatar")
        .placeholder("Type workspace name")
        .label("Workspace role")
        .title("Member settings")
        .tooltip("Copy share link");
      const PLACEHOLDER: &str = "Search or create tag…";
      const RAW_PLACEHOLDER: &str = r#"Raw placeholder text"#;
      let _ = TextField::new(focus, shell, ("a", "b"), "Filter items", String::new(), cb);
      shell.show_line_toast("Edgeless mode", cx);
      show_error("Import failed", err, window, cx);
      let _ = button(id, "Add tag", palette, true);
      let _ = action_button("invite-sign-in", "Sign in to accept", palette, true, false);
      shell.notify_success("Copied link to clipboard", cx);
      let _ = Notification::info("Split view tips").message("Folders stay in one pane");
      let _ = Notification::success("Workspace synced");
      let _ = Notification::warning("Unsaved changes remain");
      let _ = ui_kit::notification::Notification::error("Could not open workspace");
      let _ = NotificationCheck::new("Do not show this again", false);
      let _ = NotificationAction::new("undo", "Undo the move");
    }
  `;

  const hits = scanRustSourceForI18nLiterals(
    source,
    'packages/frontend/desktop/src/views_extra/sample.rs'
  );
  assert.deepEqual(
    hits.map(h => h.text),
    [
      'Multiline child text',
      'Raw English label',
      'Change workspace avatar',
      'Type workspace name',
      'Workspace role',
      'Member settings',
      'Copy share link',
      'Search or create tag…',
      'Raw placeholder text',
      'Filter items',
      'Edgeless mode',
      'Import failed',
      'Add tag',
      'Sign in to accept',
      'Copied link to clipboard',
      'Split view tips',
      'Folders stay in one pane',
      'Workspace synced',
      'Unsaved changes remain',
      'Could not open workspace',
      'Do not show this again',
      'Undo the move',
    ]
  );
});

test('handles char, byte, and C string literals without quote polarity inversion', () => {
  const source = [
    'fn parse_quotes() {',
    "  let q = '\"';",
    "  let b = b'\"';",
    '  let c = c"c string literal";',
    '  let cr = cr#"raw c string"#;',
    '  let bs = b"byte string";',
    '  let br = br#"byte raw string"#;',
    '  let _ = div().child("Real label");',
    '}',
  ].join('\n');

  const hits = scanRustSourceForI18nLiterals(
    source,
    'packages/frontend/desktop/src/import_export/sample.rs'
  );
  assert.deepEqual(
    hits.map(h => ({ line: h.line, text: h.text })),
    [{ line: 8, text: 'Real label' }]
  );
});

test('exempts // i18n-allow: comments while preserving line numbers', () => {
  const source = [
    'fn render() {',
    '  div()',
    '    .child("Allowed inline") // i18n-allow: brand copy',
    '    // i18n-allow: intentional copy',
    '    .tooltip("Allowed above")',
    '    .child("Still flagged")',
    '}',
  ].join('\n');

  const hits = scanRustSourceForI18nLiterals(
    source,
    'packages/frontend/desktop/src/workbench/panel.rs'
  );
  assert.equal(hits.length, 1);
  assert.equal(hits[0].line, 6);
  assert.equal(hits[0].text, 'Still flagged');
});

test('strips #[cfg(test)], #[cfg(all(..., test))], #[tokio::test(...)], and #![cfg(test)]', () => {
  assert.equal(isPureTestCfg('test'), true);
  assert.equal(isPureTestCfg('all(not(target_arch = "wasm32"), test)'), true);
  assert.equal(isPureTestCfg('not(test)'), false);
  assert.equal(isPureTestCfg('any(test, feature = "harness")'), false);

  const source = [
    '#[cfg(not(test))]',
    'fn prod_before() {',
    '  let _ = div().child("Prod before");',
    '}',
    '',
    '#[cfg(all(not(target_arch = "wasm32"), test))]',
    'mod non_wasm_tests {',
    "  const BRACE: char = '{';",
    '  const RAW: &str = r#"{"#;',
    '  fn test_helper() {',
    '    let _ = div().child("Test only literal");',
    '  }',
    '}',
    '',
    '#[tokio::test(flavor = "multi_thread", worker_threads = 2)]',
    '#[ignore = "slow"]',
    'async fn async_test() {',
    '  let _ = div().child("Tokio test literal");',
    '}',
    '',
    'fn prod_after() {',
    '  let _ = div().child("Prod after");',
    '}',
  ].join('\n');

  const { stripped } = stripRustTestAndComments(source);
  assert.equal(stripped.split('\n').length, source.split('\n').length);

  const hits = scanRustSourceForI18nLiterals(
    source,
    'packages/frontend/desktop/src/workbench/sample.rs'
  );
  assert.deepEqual(
    hits.map(h => ({ line: h.line, text: h.text })),
    [
      { line: 3, text: 'Prod before' },
      { line: 22, text: 'Prod after' },
    ]
  );

  const innerCfgTestFile = [
    '#![cfg(test)]',
    'fn helper() { let _ = div().child("Inner cfg test file"); }',
  ].join('\n');
  assert.deepEqual(
    scanRustSourceForI18nLiterals(
      innerCfgTestFile,
      'packages/frontend/desktop/src/workbench/inner_test.rs'
    ),
    []
  );
});

test('excludes tests/, bin/, *_tests.rs, *_test.rs, showcase.rs, and #[cfg(...)] mod files', () => {
  const tempRoot = mkdtempSync(join(tmpdir(), 'i18n-ratchet-exclude-'));
  try {
    writeRel(
      tempRoot,
      'scripts/ci/i18n-ratchet.json',
      JSON.stringify({ total: 0, files: {} })
    );
    writeRel(
      tempRoot,
      'packages/frontend/desktop/src/lib.rs',
      '#[cfg(all(not(target_arch = "wasm32"), test))]\nmod test_support;\nmod clean;\n'
    );
    writeRel(
      tempRoot,
      'packages/frontend/desktop/src/test_support.rs',
      'fn helper() { let _ = div().child("Test support text"); }\n'
    );
    writeRel(
      tempRoot,
      'packages/frontend/desktop/src/clean.rs',
      'fn clean() { let _ = div().child(t.title); }\n'
    );
    writeRel(
      tempRoot,
      'packages/frontend/desktop/src/views_extra/tests/explorer_menus.rs',
      'fn t() { let _ = div().child("Test file literal"); }\n'
    );
    writeRel(
      tempRoot,
      'packages/frontend/desktop/src/bin/desktop_harness/main.rs',
      'fn main() { let _ = div().child("Harness binary literal"); }\n'
    );
    writeRel(
      tempRoot,
      'packages/frontend/desktop/src/foo_tests.rs',
      'fn t() { let _ = div().child("Foo tests literal"); }\n'
    );
    writeRel(
      tempRoot,
      'packages/frontend/desktop/src/bar_test.rs',
      'fn t() { let _ = div().child("Bar test literal"); }\n'
    );
    writeRel(
      tempRoot,
      'packages/frontend/desktop/src/showcase.rs',
      'fn demo() { let _ = div().child("Showcase demo text"); }\n'
    );

    const res = checkI18nRatchet({ repoRoot: tempRoot });
    assert.equal(res.ok, true);
    assert.equal(res.total, 0);
    assert.equal(res.scannedFiles, 2);
  } finally {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});

test('ratchet enforces regressions, --tighten never raises ceilings, and validates total', () => {
  const tempRoot = mkdtempSync(join(tmpdir(), 'i18n-ratchet-enforce-'));
  try {
    const ratchetPath = join(tempRoot, 'scripts/ci/i18n-ratchet.json');
    const legacyRel = 'packages/frontend/desktop/src/legacy.rs';
    const cleanRel = 'packages/frontend/desktop/src/clean_panel.rs';

    mkdirSync(dirname(ratchetPath), { recursive: true });
    writeRel(
      tempRoot,
      legacyRel,
      'fn a() { let _ = div().child("Legacy string one"); }\n'
    );
    writeRel(tempRoot, cleanRel, 'fn b() { let _ = div().child(t.ok); }\n');

    // Seed baseline with --write --repo-root (implicitly targets repoRoot/scripts/ci/i18n-ratchet.json).
    const writeRun = spawnSync(
      process.execPath,
      [SCRIPT_PATH, '--write', '--repo-root', tempRoot],
      { encoding: 'utf8' }
    );
    assert.equal(writeRun.status, 0, writeRun.stderr);
    const written = JSON.parse(readFileSync(ratchetPath, 'utf8'));
    assert.deepEqual(written, {
      total: 1,
      files: { [legacyRel]: 1 },
    });

    // Adding a hardcoded literal to a clean file must fail under both check and --tighten.
    writeRel(
      tempRoot,
      cleanRel,
      'fn b() {\n  let _ = div().child("New hardcoded label");\n}\n'
    );
    const failRun = spawnSync(
      process.execPath,
      [SCRIPT_PATH, '--repo-root', tempRoot],
      { encoding: 'utf8' }
    );
    assert.equal(failRun.status, 1);
    assert.match(
      failRun.stderr,
      /packages\/frontend\/desktop\/src\/clean_panel\.rs:2: let _ = div\(\)\.child\("New hardcoded label"\);/
    );

    const tightenFail = spawnSync(
      process.execPath,
      [SCRIPT_PATH, '--tighten', '--repo-root', tempRoot],
      { encoding: 'utf8' }
    );
    assert.equal(tightenFail.status, 1);
    assert.deepEqual(JSON.parse(readFileSync(ratchetPath, 'utf8')), {
      total: 1,
      files: { [legacyRel]: 1 },
    });

    // Reducing legacy count below ceiling passes check with hint and updates via --tighten.
    writeRel(tempRoot, cleanRel, 'fn b() { let _ = div().child(t.ok); }\n');
    writeRel(tempRoot, legacyRel, 'fn a() { let _ = div().child(t.ok); }\n');
    const improvedRun = spawnSync(
      process.execPath,
      [SCRIPT_PATH, '--repo-root', tempRoot],
      { encoding: 'utf8' }
    );
    assert.equal(improvedRun.status, 0, improvedRun.stderr);
    assert.match(improvedRun.stdout, /dropped from 1 to 0/);

    const tightenOk = spawnSync(
      process.execPath,
      [SCRIPT_PATH, '--tighten', '--repo-root', tempRoot],
      { encoding: 'utf8' }
    );
    assert.equal(tightenOk.status, 0, tightenOk.stderr);
    assert.deepEqual(JSON.parse(readFileSync(ratchetPath, 'utf8')), {
      total: 0,
      files: {},
    });

    // Mismatched ratchet.total must fail validation.
    writeFileSync(
      ratchetPath,
      JSON.stringify({ total: 99, files: { [legacyRel]: 1 } })
    );
    const badTotalRun = spawnSync(
      process.execPath,
      [SCRIPT_PATH, '--repo-root', tempRoot],
      { encoding: 'utf8' }
    );
    assert.equal(badTotalRun.status, 1);
    assert.match(badTotalRun.stderr, /Ratchet total mismatch/);
  } finally {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});

test('scans the editor and playground roots and skips a missing root', () => {
  const tempRoot = mkdtempSync(join(tmpdir(), 'i18n-ratchet-roots-'));
  try {
    writeRel(
      tempRoot,
      'scripts/ci/i18n-ratchet.json',
      JSON.stringify({ total: 0, files: {} })
    );
    writeRel(
      tempRoot,
      'blocksuite/crates/editor/src/lib.rs',
      'fn a() { let _ = div().child("Editor hardcoded label"); }\n'
    );
    writeRel(
      tempRoot,
      'blocksuite/crates/playground/src/lib.rs',
      'fn b() { let _ = div().child(Key::EditorCommonCopy.t(locale)); }\n'
    );
    writeRel(
      tempRoot,
      'blocksuite/crates/playground/src/showcase.rs',
      'fn demo() { let _ = div().child("Showcase demo text"); }\n'
    );

    const res = checkI18nRatchet({ repoRoot: tempRoot });
    assert.equal(res.ok, false);
    assert.equal(res.scannedFiles, 2);
    assert.deepEqual(
      res.failures.map(failure => [failure.file, failure.count]),
      [['blocksuite/crates/editor/src/lib.rs', 1]]
    );
  } finally {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});
