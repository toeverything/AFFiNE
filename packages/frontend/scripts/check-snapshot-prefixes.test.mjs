// @ts-check

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  scanWasmDataPrefixes,
  verifyRuntimeIdPrefixes,
  verifySourcePrefixes,
  ZERO_IN_PRODUCTION,
} from './check-snapshot-prefixes.mjs';

const SCRIPT_PATH = fileURLToPath(
  new URL('./check-snapshot-prefixes.mjs', import.meta.url)
);

const DESKTOP_PREFIXES = [
  'desktop.list.doc.',
  'desktop.trash.row.',
  'desktop.outline.rail.heading.',
  'desktop.inspector.heading.',
  'desktop.qs.doc.',
  'desktop.qs.cmd.',
];

const NEW_DESKTOP_PREFIXES = [
  'desktop.qs.collection.',
  'desktop.qs.tag.',
  'desktop.sidebar.workspace.',
  'desktop.explorer.doc_menu.',
  'desktop.outline.rail.tick.',
  'desktop.outline.rail.open.',
  'desktop.inspector.backlink.',
  'desktop.trash.restore.',
  'desktop.trash.delete.',
  'desktop.inspector.journal.day.',
  'desktop.app_tabs.tab.',
  'desktop.split.resize.',
  'desktop.explorer.group.',
];

const SIDEBAR_AND_PANEL_PREFIXES = [
  'desktop.outline.rail.',
  'desktop.sidebar.sec.',
  'desktop.sidebar.fav.',
  'desktop.sidebar.fdoc.',
  'desktop.sidebar.col_doc.',
  'desktop.sidebar.tag_doc.',
  'desktop.sidebar.folder.',
  'desktop.sidebar.col.',
  'desktop.sidebar.tag.',
  'desktop.trash.open.',
  'desktop.sidebar.resize',
  'desktop.split.resize',
  'desktop.inspector.journal.previous',
  'desktop.inspector.journal.today',
  'desktop.inspector.journal.next',
];

const SNAPSHOT_RATCHET_ADDITIONS = [
  'chrome.doc_panel_toggle',
  'chrome.mode_switcher.edgeless',
  'chrome.mode_switcher.indicator',
  'chrome.mode_switcher.page',
  'chrome.nav_back',
  'chrome.theme_toggle',
  'chrome.topbar',
  'desktop.explorer.favorite.',
  'desktop.explorer.heading',
  'desktop.explorer.menu.',
  'desktop.explorer.selected',
  'desktop.explorer.tag_switch.',
  'desktop.header.trash.body',
  'desktop.inspector.frame.item.',
  'desktop.inspector.journal.activity.empty',
  'desktop.inspector.journal.conflict.more',
  'desktop.inspector.journal.conflict.trash.',
  'desktop.inspector.journal.dot.',
  'desktop.inspector.journal.tab.',
  'desktop.pane.0.tab.',
  'desktop.peek.control.tooltip',
  'desktop.settings.font.size.thumb',
  'desktop.sidebar.node.add',
  'desktop.sidebar.node.more',
  'desktop.trash.confirm.body',
  'desktop.trash.confirm.description',
  'desktop.trash_prompt.body',
  'desktop.trash_prompt.description',
  'edgeless.auto_complete.ghost_preview',
  'edgeless.caption_caret',
  'edgeless.caption_focus',
  'edgeless.frame_drop_highlight',
  'edgeless.inline_edit',
  'edgeless.marquee',
  'edgeless.note_slicer',
  'edgeless.snap_guideline',
  'edgeless.transform_hud',
  'overlay.add_block_button',
  'overlay.block_drag_ghost',
  'overlay.calendar_day_hover',
  'overlay.calendar_day_new_row',
  'overlay.calendar_drag_ghost',
  'overlay.calendar_drop_settle',
  'overlay.calendar_event_hover',
  'overlay.calendar_event_resize_',
  'overlay.code_lang_picker.empty',
  'overlay.code_lang_picker.scrollbar',
  'overlay.code_lang_picker.search',
  'overlay.database_popover',
  'overlay.drag_handle',
  'overlay.drop_indicator',
  'overlay.equation_editor.done',
  'overlay.equation_editor.input',
  'overlay.kanban_card_hover',
  'overlay.kanban_drag_ghost',
  'overlay.kanban_drag_placeholder',
  'overlay.kanban_drop_settle',
  'overlay.kanban_lane_footer_add',
  'overlay.keyboard_toolbar.group.',
  'overlay.keyboard_toolbar.panel.',
  'overlay.linked_doc_menu.create',
  'overlay.linked_doc_menu.input_mask',
  'overlay.linked_doc_menu.more',
  'overlay.page_marquee',
  'overlay.pdf_viewer.close',
  'overlay.pdf_viewer.filename',
  'overlay.pdf_viewer.header_title',
  'overlay.pdf_viewer.indicator',
  'overlay.pdf_viewer.status',
  'overlay.pdf_viewer.thumbnails_toggle',
  'overlay.pdf_viewer.zoom_in',
  'overlay.pdf_viewer.zoom_out',
  'overlay.pdf_viewer.zoom_reset',
  'overlay.slash_menu.preview',
  'overlay.slash_menu.query',
  'overlay.table_column_drag_ghost',
  'overlay.table_header_hover',
  'overlay.table_resize_guide',
  'overlay.table_row_drag_ghost',
  'overlay.table_row_drag_handle',
  'overlay.table_toolbar.axis_selection',
  'overlay.table_toolbar.more',
  'overlay.toolbar_tooltip',
  'overlay.touch_selection_menu',
  'page.block_placeholder',
  'page.block_selection',
  'page.caption_caret',
  'page.caption_focus',
  'page.database_cell_focus',
  'page.local_caret',
  'page.selection',
  'page.status',
  'page.table_area_selection',
  'page.table_cell_caret',
];

const EXTENDED_SNAPSHOT_PREFIXES = [
  '.attachment_card',
  '.bookmark_card',
  '.builtin.',
  '.custom.menu.',
  '.embed_activate',
  '.embed_card',
  '.embed_shield',
  '.highlight_menu.background.',
  '.hscrollbar',
  '.image_card',
  '.journal_next',
  '.journal_previous',
  '.journal_week',
  '.links.',
  '.tag.attached.',
  '.tag.create',
  '.tag.option.',
  '.toolbar.copy',
  '.toolbar.language',
  'desktop.collection_editor.count',
  'desktop.collection_editor.doc.',
  'desktop.collection_editor.filter.remove.',
  'desktop.collection_editor.include.remove.',
  'desktop.collection_editor.menu.item.',
  'desktop.collection_editor.rules.tips',
  'desktop.collection_editor.selected',
  'desktop.header.dialog.close.icon',
  'desktop.header.info.backlink.',
  'desktop.header.info.outgoing.',
  'desktop.header.trash.description',
  'desktop.header.trash.title',
  'desktop.inspector.outgoing.',
  'desktop.settings.appearance.language',
  'desktop.settings.storage.panel',
  'overlay.pdf_viewer.titlebar',
  'overlay.slash_menu.submenu',
  'page.database_cell_caret',
  'root.canvas',
];

const EXPLORER_SNAPSHOT_PREFIXES = [
  'desktop.explorer.display.group.',
  'desktop.explorer.group_header.',
  'desktop.explorer.group_select.',
  'desktop.explorer.group_toggle.',
  'desktop.explorer.pinned.add_option.',
  'desktop.explorer.pinned.item.',
  'desktop.explorer.pinned.remove.',
  'desktop.explorer.quick_select.',
  'desktop.explorer.quick_split.',
  'desktop.explorer.quick_tab.',
  'desktop.explorer.quick_trash.',
];

const SHELL_CONTAINER_AND_DIALOG_PREFIXES = [
  'chrome.edgeless_element_toolbar',
  'chrome.edgeless_toolbar',
  'chrome.edgeless_zoom',
  'chrome.mode_switcher',
  'desktop.explorer.display.body',
  'desktop.explorer.display.icon',
  'desktop.inspector.journal.conflict',
  'desktop.trash.confirm.close.icon',
  'desktop.trash.confirm.title',
  'desktop.trash_prompt.close.icon',
  'desktop.trash_prompt.title',
  'overlay.attachment_toolbar',
  'overlay.code_lang_picker',
  'overlay.code_more_menu',
  'overlay.equation_editor',
  'overlay.format_toolbar',
  'overlay.image_toolbar',
  'overlay.keyboard_toolbar',
  'overlay.linked_doc_menu',
  'overlay.pdf_viewer',
  'overlay.slash_menu',
  'overlay.table_toolbar',
];

const DISPLAY_AND_LINK_PICKER_PREFIXES = [
  'desktop.explorer.display.prop.',
  'desktop.inspector.frame.title.',
  'desktop.sidebar.linked_doc.',
  'edgeless.link_picker',
];

const SETTINGS_AND_TRASH_SELECT_PREFIXES = [
  'desktop.settings.about.version.',
  'desktop.settings.delete_workspace_confirm.body',
  'desktop.settings.delete_workspace_confirm.close.icon',
  'desktop.settings.delete_workspace_confirm.description',
  'desktop.settings.delete_workspace_confirm.title',
  'desktop.settings.storage.export',
  'desktop.trash.select.',
];

const FAVORITE_ROW_PREFIXES = [
  'desktop.sidebar.fav_doc.',
  'desktop.sidebar.fav_folder.',
  'desktop.sidebar.fav_group.',
];

const SHELL_ROOT_PREFIXES = ['desktop.shell.root'];
const PAGE_FIND_PREFIXES = ['overlay.page_find', 'page.find.'];
const DESKTOP_SECTION11_RATCHET_271_PREFIXES = [
  'desktop.anchored_panel',
  'desktop.dnd.',
  'desktop.history.',
  'desktop.invite.',
  'desktop.notifications.',
  'desktop.peek.',
  'desktop.public_reader.',
  'desktop.qs.block.',
];
const DESKTOP_SECTION11_RATCHET_312_PREFIXES = [
  'desktop.comments.anchor.',
  'desktop.comments.delete.bar.',
  'desktop.comments.delete.cancel.',
  'desktop.comments.delete.confirm.',
  'desktop.comments.edit.',
  'desktop.comments.entry.',
  'desktop.comments.resolve.',
  'desktop.comments.thread.',
  'desktop.explorer.collection.add_doc.',
  'desktop.explorer.filters.filter.remove.',
  'desktop.explorer.filters.menu.item.',
  'desktop.header.share.server.',
  'desktop.page_header.icon_picker.emoji.',
  'desktop.page_header.prop.',
  'desktop.page_header.tag.',
  'desktop.page_header.tag_picker.item.',
  'desktop.settings.account.device.',
  'desktop.settings.appearance.',
  'desktop.settings.backup',
  'desktop.settings.delete_workspace_confirm',
  'desktop.settings.editor.',
  'desktop.settings.font.',
  'desktop.settings.license.',
  'desktop.settings.members.row.',
  'desktop.settings.mode.',
  'desktop.settings.navigation',
  'desktop.settings.page_width.',
  'desktop.settings.preference.archive_error',
  'desktop.settings.preference.workspace_access.error',
  'desktop.settings.properties.create.',
  'desktop.settings.properties.item.',
  'desktop.settings.properties.menu.visibility.',
  'desktop.settings.theme.',
  'desktop.shell.cloud_candidate.',
  'desktop.shell.cloud_oauth.',
  'desktop.shell.cloud_server_pick.',
  'desktop.sidebar.cloud_workspace.',
  'desktop.sidebar.fav_fgroup.',
  'desktop.sidebar.fgroup.',
  'desktop.sidebar.link_picker.item.',
  'desktop.topbar.',
];
const DESKTOP_NOTIFY_CARD_PREFIXES = ['desktop.notify.card.'];
const LINKED_DOC_DATE_PICKER_PREFIXES = ['overlay.linked_doc_date_picker'];
const DATABASE_SEARCH_CARET_PREFIXES = ['page.database_search_caret'];
const DESKTOP_LINE_TOAST_PREFIXES = ['desktop.line_toast'];
const DATABASE_HOVER_OP_PREFIXES = [
  'overlay.table_row_op',
  'overlay.table_link_op',
  'overlay.kanban_card_op',
  'overlay.kanban_lane_op',
];
const DESKTOP_EXPLORER_DRAG_HANDLE_PREFIXES = ['desktop.explorer.drag_handle.'];
const DESKTOP_EXPLORER_ROW_PREFIXES = [
  'desktop.explorer.brief.',
  'desktop.explorer.inline_properties.',
];
const RATCHET_312_BROAD_PARENTS = new Set([
  'desktop.settings.appearance.',
  'desktop.settings.delete_workspace_confirm',
  'desktop.settings.font.',
]);

const NON_OVERLAPPING_PREFIXES = new Set([
  'desktop.explorer.display.body',
  'desktop.explorer.display.icon',
  'desktop.trash.confirm.close.icon',
  'desktop.trash.confirm.title',
  'desktop.trash_prompt.close.icon',
  'desktop.trash_prompt.title',
  ...DISPLAY_AND_LINK_PICKER_PREFIXES,
  ...SETTINGS_AND_TRASH_SELECT_PREFIXES,
  ...FAVORITE_ROW_PREFIXES,
  ...SHELL_ROOT_PREFIXES,
  ...PAGE_FIND_PREFIXES,
  ...DESKTOP_SECTION11_RATCHET_271_PREFIXES.filter(
    prefix => prefix !== 'desktop.peek.'
  ),
  ...DESKTOP_SECTION11_RATCHET_312_PREFIXES.filter(
    prefix => !RATCHET_312_BROAD_PARENTS.has(prefix)
  ),
]);

/**
 * Encodes an unsigned integer as LEB128.
 *
 * @param {number} value
 * @returns {number[]}
 */
function encodeU32Leb(value) {
  const out = [];
  let v = value >>> 0;
  do {
    let byte = v & 0x7f;
    v >>>= 7;
    if (v !== 0) byte |= 0x80;
    out.push(byte);
  } while (v !== 0);
  return out;
}

/**
 * Builds a Wasm section byte array.
 *
 * @param {number} id
 * @param {number[]} payload
 * @returns {number[]}
 */
function buildSection(id, payload) {
  return [id, ...encodeU32Leb(payload.length), ...payload];
}

/**
 * Builds a Wasm custom section (ID 0).
 *
 * @param {string} name
 * @param {string} body
 * @returns {number[]}
 */
function buildCustomSection(name, body) {
  const nameBytes = Array.from(Buffer.from(name, 'utf8'));
  const bodyBytes = Array.from(Buffer.from(body, 'utf8'));
  return buildSection(0, [
    ...encodeU32Leb(nameBytes.length),
    ...nameBytes,
    ...bodyBytes,
  ]);
}

/**
 * Builds a Wasm Section 11 (Data) containing passive segments.
 *
 * @param {string[]} payloads
 * @returns {number[]}
 */
function buildPassiveDataSection(payloads) {
  const body = [...encodeU32Leb(payloads.length)];
  for (const text of payloads) {
    const raw = Array.from(Buffer.from(text, 'utf8'));
    body.push(1, ...encodeU32Leb(raw.length), ...raw);
  }
  return buildSection(11, body);
}

/**
 * Builds a complete Wasm module binary.
 *
 * @param {number[][]} sections
 * @returns {Uint8Array}
 */
function buildWasm(sections) {
  return Uint8Array.from([
    0x00,
    0x61,
    0x73,
    0x6d,
    1,
    0,
    0,
    0,
    ...sections.flat(),
  ]);
}

test('rejects bare snapshot container IDs in Wasm Data segments', () => {
  for (const root of [
    'overlay.context_menu',
    'overlay.image_lightbox',
    'overlay.doc_panel',
    'overlay.database_record_sheet',
  ]) {
    const wasm = buildWasm([buildPassiveDataSection([root])]);
    const result = scanWasmDataPrefixes(wasm);
    assert.equal(result.ok, false, root);
    assert.deepEqual(result.hits, [
      { prefix: root, count: 1, firstSegment: 0, firstOffset: 0 },
    ]);
  }
});

test('verifies all 326 live prefixes including desktop production sources', () => {
  assert.equal(ZERO_IN_PRODUCTION.length, 326);
  const firstBatchAdditions = ZERO_IN_PRODUCTION.slice(81, 175);
  assert.deepEqual(
    firstBatchAdditions,
    SNAPSHOT_RATCHET_ADDITIONS,
    'Existing 175 prefixes must keep exact order'
  );
  assert.deepEqual(
    firstBatchAdditions,
    [...firstBatchAdditions].sort(),
    'First ratchet batch must stay sorted lexicographically'
  );
  const extendedAdditions = ZERO_IN_PRODUCTION.slice(175, 213);
  assert.deepEqual(
    extendedAdditions,
    EXTENDED_SNAPSHOT_PREFIXES,
    'Extended snapshot prefixes must match appended order'
  );
  assert.deepEqual(
    extendedAdditions,
    [...extendedAdditions].sort(),
    'Extended snapshot prefixes must stay sorted lexicographically'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(213, 224),
    EXPLORER_SNAPSHOT_PREFIXES,
    'Explorer snapshot prefixes must match appended order'
  );
  const shellAdditions = ZERO_IN_PRODUCTION.slice(224, 246);
  assert.deepEqual(
    shellAdditions,
    SHELL_CONTAINER_AND_DIALOG_PREFIXES,
    'Shell container and dialog prefixes must match appended order'
  );
  assert.deepEqual(
    shellAdditions,
    [...shellAdditions].sort(),
    'Shell container and dialog prefixes must stay sorted lexicographically'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(246, 250),
    DISPLAY_AND_LINK_PICKER_PREFIXES
  );
  const settingsAndTrashAdditions = ZERO_IN_PRODUCTION.slice(250, 257);
  assert.deepEqual(
    settingsAndTrashAdditions,
    SETTINGS_AND_TRASH_SELECT_PREFIXES,
    'Settings and trash select prefixes must match appended order'
  );
  assert.deepEqual(
    settingsAndTrashAdditions,
    [...settingsAndTrashAdditions].sort(),
    'Settings and trash select prefixes must stay sorted lexicographically'
  );
  const favoriteRowAdditions = ZERO_IN_PRODUCTION.slice(257, 260);
  assert.deepEqual(
    favoriteRowAdditions,
    FAVORITE_ROW_PREFIXES,
    'Favorite row prefixes must match appended order'
  );
  assert.deepEqual(
    favoriteRowAdditions,
    [...favoriteRowAdditions].sort(),
    'Favorite row prefixes must stay sorted lexicographically'
  );
  assert.deepEqual(ZERO_IN_PRODUCTION.slice(260, 261), SHELL_ROOT_PREFIXES);
  assert.deepEqual(ZERO_IN_PRODUCTION.slice(261, 263), PAGE_FIND_PREFIXES);
  const ratchet271Additions = ZERO_IN_PRODUCTION.slice(263, 271);
  assert.deepEqual(
    ratchet271Additions,
    DESKTOP_SECTION11_RATCHET_271_PREFIXES,
    'Desktop Section 11 ratchet 271 prefixes must match appended order'
  );
  assert.deepEqual(
    ratchet271Additions,
    [...ratchet271Additions].sort(),
    'Desktop Section 11 ratchet 271 prefixes must stay sorted lexicographically'
  );
  const ratchet312Additions = ZERO_IN_PRODUCTION.slice(271, 312);
  assert.deepEqual(
    ratchet312Additions,
    DESKTOP_SECTION11_RATCHET_312_PREFIXES,
    'Desktop Section 11 ratchet 312 prefixes must match appended order'
  );
  assert.deepEqual(
    ratchet312Additions,
    [...ratchet312Additions].sort(),
    'Desktop Section 11 ratchet 312 prefixes must stay sorted lexicographically'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(312, 313),
    DESKTOP_NOTIFY_CARD_PREFIXES,
    'Desktop notification card prefixes must match appended order'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(313, 314),
    LINKED_DOC_DATE_PICKER_PREFIXES,
    'Linked-doc date picker prefixes must match appended order'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(314, 315),
    DATABASE_SEARCH_CARET_PREFIXES,
    'Database search caret prefix must match appended order'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(315, 316),
    DESKTOP_LINE_TOAST_PREFIXES,
    'Desktop line toast prefixes must match appended order'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(316, 320),
    DATABASE_HOVER_OP_PREFIXES,
    'Database hover op prefixes must match appended order'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(320, 321),
    DESKTOP_EXPLORER_DRAG_HANDLE_PREFIXES,
    'Explorer drag handle prefixes must match appended order'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(321, 323),
    DESKTOP_EXPLORER_ROW_PREFIXES,
    'Explorer row prefixes must match appended order'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(323, 324),
    ['desktop.inspector.resize'],
    'Right sidebar resize prefix must match appended order'
  );
  assert.deepEqual(
    ZERO_IN_PRODUCTION.slice(324),
    ['overlay.audio_rate_menu.', 'overlay.audio_rate_menu'],
    'Audio rate menu prefixes must match appended order'
  );
  assert.equal(
    new Set(ZERO_IN_PRODUCTION).size,
    ZERO_IN_PRODUCTION.length,
    'ZERO_IN_PRODUCTION must not contain duplicate prefixes'
  );
  for (let i = 0; i < SIDEBAR_AND_PANEL_PREFIXES.length; i += 1) {
    for (let j = 0; j < SIDEBAR_AND_PANEL_PREFIXES.length; j += 1) {
      if (i === j) continue;
      assert.equal(
        SIDEBAR_AND_PANEL_PREFIXES[i].startsWith(SIDEBAR_AND_PANEL_PREFIXES[j]),
        false,
        `Redundant prefix pair in desktop additions: ${SIDEBAR_AND_PANEL_PREFIXES[j]} covers ${SIDEBAR_AND_PANEL_PREFIXES[i]}`
      );
    }
  }
  const additionSet = new Set(SNAPSHOT_RATCHET_ADDITIONS);
  for (const prefix of SNAPSHOT_RATCHET_ADDITIONS) {
    for (const existing of ZERO_IN_PRODUCTION.slice(0, 175)) {
      if (existing === prefix) continue;
      assert.equal(
        prefix.startsWith(existing),
        false,
        `Redundant addition ${prefix} is already covered by ${existing}`
      );
      if (!additionSet.has(existing)) {
        assert.equal(
          existing.startsWith(prefix),
          false,
          `Addition ${prefix} shadows existing prefix ${existing}`
        );
      }
    }
  }
  for (const prefix of [
    ...EXTENDED_SNAPSHOT_PREFIXES,
    ...EXPLORER_SNAPSHOT_PREFIXES,
  ]) {
    for (const existing of ZERO_IN_PRODUCTION.slice(0, 224)) {
      if (existing === prefix) continue;
      assert.equal(
        prefix.startsWith(existing),
        false,
        `Redundant addition ${prefix} is already covered by ${existing}`
      );
      assert.equal(
        existing.startsWith(prefix),
        false,
        `Addition ${prefix} shadows existing prefix ${existing}`
      );
    }
  }
  for (const prefix of [
    ...SHELL_CONTAINER_AND_DIALOG_PREFIXES,
    ...DISPLAY_AND_LINK_PICKER_PREFIXES,
    ...SETTINGS_AND_TRASH_SELECT_PREFIXES,
    ...FAVORITE_ROW_PREFIXES,
    ...SHELL_ROOT_PREFIXES,
    ...PAGE_FIND_PREFIXES,
    ...DESKTOP_SECTION11_RATCHET_271_PREFIXES,
  ]) {
    for (const existing of ZERO_IN_PRODUCTION.slice(0, 271)) {
      if (existing === prefix) continue;
      assert.equal(
        prefix.startsWith(existing),
        false,
        `Redundant addition ${prefix} is already covered by ${existing}`
      );
      if (NON_OVERLAPPING_PREFIXES.has(prefix)) {
        assert.equal(
          existing.startsWith(prefix),
          false,
          `Addition ${prefix} shadows existing prefix ${existing}`
        );
      }
    }
  }
  for (const prefix of DESKTOP_SECTION11_RATCHET_312_PREFIXES) {
    for (const existing of ZERO_IN_PRODUCTION) {
      if (existing === prefix) continue;
      assert.equal(
        prefix.startsWith(existing),
        false,
        `Redundant addition ${prefix} is already covered by ${existing}`
      );
      if (NON_OVERLAPPING_PREFIXES.has(prefix)) {
        assert.equal(
          existing.startsWith(prefix),
          false,
          `Addition ${prefix} shadows existing prefix ${existing}`
        );
      }
    }
  }
  const result = verifySourcePrefixes();
  assert.equal(
    result.ok,
    true,
    `Missing prefixes in repo: ${result.missing.join(', ')}`
  );
  assert.equal(Object.keys(result.counts).length, 326);
  for (const prefix of [
    ...DESKTOP_PREFIXES,
    ...NEW_DESKTOP_PREFIXES,
    ...SIDEBAR_AND_PANEL_PREFIXES,
    ...SNAPSHOT_RATCHET_ADDITIONS,
    ...EXTENDED_SNAPSHOT_PREFIXES,
    ...EXPLORER_SNAPSHOT_PREFIXES,
    ...SHELL_CONTAINER_AND_DIALOG_PREFIXES,
    ...DISPLAY_AND_LINK_PICKER_PREFIXES,
    ...SETTINGS_AND_TRASH_SELECT_PREFIXES,
    ...FAVORITE_ROW_PREFIXES,
    ...SHELL_ROOT_PREFIXES,
    ...PAGE_FIND_PREFIXES,
    ...DESKTOP_SECTION11_RATCHET_271_PREFIXES,
    ...DESKTOP_SECTION11_RATCHET_312_PREFIXES,
    ...DESKTOP_NOTIFY_CARD_PREFIXES,
    ...LINKED_DOC_DATE_PICKER_PREFIXES,
    ...DATABASE_SEARCH_CARET_PREFIXES,
    ...DESKTOP_LINE_TOAST_PREFIXES,
    ...DESKTOP_EXPLORER_DRAG_HANDLE_PREFIXES,
  ]) {
    assert.ok(
      result.counts[prefix] >= 1,
      `Expected ${prefix} to appear in production Rust sources`
    );
  }
});

test('ignores desktop prefixes that appear only inside #[cfg(test)] modules', () => {
  const dir = mkdtempSync(join(tmpdir(), 'snapshot-prefix-desktop-tests-'));
  try {
    const desktopSrc = join(dir, 'packages', 'frontend', 'desktop', 'src');
    mkdirSync(join(desktopSrc, 'views_extra'), { recursive: true });
    const files = {
      'lib.rs': [
        'mod views_extra;',
        '#[cfg(test)]',
        'mod tests;',
        '#[cfg(all(test, feature = "harness"))]',
        'mod helpers {',
        '    const H: &str = "desktop.qs.doc.";',
        '}',
        "pub fn live_list() -> &'static str {",
        '    "desktop.list.doc."',
        '}',
      ],
      'tests.rs': ['const T: &str = "desktop.qs.cmd.";'],
      'views_extra/mod.rs': ['mod trash;', '#[cfg(test)]', 'mod tests;'],
      'views_extra/trash.rs': [
        'const T: &str = "desktop.trash.row.";',
        '#[cfg(test)]',
        'mod tests {',
        '    const FAKE: &str = "desktop.inspector.heading.";',
        '}',
      ],
      'views_extra/tests.rs': [
        'const ONLY_TEST: &str = "desktop.outline.rail.heading.";',
      ],
    };
    for (const [rel, lines] of Object.entries(files)) {
      writeFileSync(join(desktopSrc, rel), lines.join('\n') + '\n');
    }

    const result = verifySourcePrefixes({
      repoRoot: dir,
      prefixes: DESKTOP_PREFIXES,
    });
    assert.equal(result.scannedFiles, 3);
    assert.equal(result.ok, false);
    assert.deepEqual(result.counts, {
      'desktop.list.doc.': 1,
      'desktop.trash.row.': 1,
      'desktop.outline.rail.heading.': 0,
      'desktop.inspector.heading.': 0,
      'desktop.qs.doc.': 0,
      'desktop.qs.cmd.': 0,
    });
    assert.deepEqual(result.missing, [
      'desktop.outline.rail.heading.',
      'desktop.inspector.heading.',
      'desktop.qs.doc.',
      'desktop.qs.cmd.',
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('fails CLI gate on desktop prefixes in Section 11 and ignores custom/code sections', () => {
  for (const prefix of [
    ...DESKTOP_PREFIXES,
    ...NEW_DESKTOP_PREFIXES,
    ...SIDEBAR_AND_PANEL_PREFIXES,
    ...SNAPSHOT_RATCHET_ADDITIONS,
    ...EXTENDED_SNAPSHOT_PREFIXES,
    ...EXPLORER_SNAPSHOT_PREFIXES,
    ...SHELL_CONTAINER_AND_DIALOG_PREFIXES,
    ...DISPLAY_AND_LINK_PICKER_PREFIXES,
    ...SETTINGS_AND_TRASH_SELECT_PREFIXES,
    ...DESKTOP_SECTION11_RATCHET_271_PREFIXES,
    ...DESKTOP_SECTION11_RATCHET_312_PREFIXES,
  ]) {
    const payload = `${prefix}item-1`;
    const wasm = buildWasm([buildPassiveDataSection([payload])]);
    const result = scanWasmDataPrefixes(wasm);
    const expectedHits = ZERO_IN_PRODUCTION.filter(candidate =>
      payload.includes(candidate)
    ).map(candidate => ({
      prefix: candidate,
      count: 1,
      firstSegment: 0,
      firstOffset: 0,
    }));
    assert.equal(result.ok, false, prefix);
    assert.deepEqual(result.hits, expectedHits);
  }

  for (const prefix of [
    ...EXTENDED_SNAPSHOT_PREFIXES,
    ...EXPLORER_SNAPSHOT_PREFIXES,
  ]) {
    const splitAt = Math.floor(prefix.length / 2);
    const splitWasm = buildWasm([
      buildPassiveDataSection([
        prefix.slice(0, splitAt),
        prefix.slice(splitAt),
      ]),
    ]);
    const splitResult = scanWasmDataPrefixes(splitWasm);
    assert.equal(splitResult.ok, true, `split segment: ${prefix}`);
    assert.deepEqual(splitResult.hits, []);
  }

  const dir = mkdtempSync(join(tmpdir(), 'snapshot-prefix-desktop-wasm-'));
  try {
    for (const [sample, pattern] of [
      ['desktop.qs.doc.doc-1', /desktop\.qs\.doc\./],
      [
        'desktop.inspector.frame.item.frame-1',
        /desktop\.inspector\.frame\.item\./,
      ],
      ['overlay.equation_editor.input', /overlay\.equation_editor\.input/],
      [
        'desktop.collection_editor.doc.doc-1',
        /desktop\.collection_editor\.doc\./,
      ],
      [
        'desktop.header.info.outgoing.doc-2',
        /desktop\.header\.info\.outgoing\./,
      ],
      ['desktop.inspector.custom.menu.edit', /\.custom\.menu\./],
      ['overlay.pdf_viewer.titlebar', /overlay\.pdf_viewer\.titlebar/],
      ['page.database_cell_caret', /page\.database_cell_caret/],
      ['root.canvas', /root\.canvas/],
      [
        'desktop.settings.about.version.app',
        /desktop\.settings\.about\.version\./,
      ],
      ['desktop.trash.select.doc-1', /desktop\.trash\.select\./],
      ['desktop.settings.storage.export', /desktop\.settings\.storage\.export/],
      [
        'desktop.settings.delete_workspace_confirm.title',
        /desktop\.settings\.delete_workspace_confirm\.title/,
      ],
    ]) {
      const badWasm = join(dir, 'bad.wasm');
      writeFileSync(badWasm, buildWasm([buildPassiveDataSection([sample])]));
      const failRun = spawnSync(process.execPath, [SCRIPT_PATH, badWasm], {
        encoding: 'utf8',
      });
      assert.equal(failRun.status, 1);
      assert.match(failRun.stderr, pattern);
    }

    const nonDataPayload = Buffer.from(
      [
        'desktop.qs.doc.doc-1 desktop.qs.cmd.0 desktop.list.doc.a',
        ...EXTENDED_SNAPSHOT_PREFIXES,
        ...EXPLORER_SNAPSHOT_PREFIXES,
        ...DISPLAY_AND_LINK_PICKER_PREFIXES,
        ...SETTINGS_AND_TRASH_SELECT_PREFIXES,
      ].join(' '),
      'utf8'
    );
    const cleanWasm = join(dir, 'clean.wasm');
    writeFileSync(
      cleanWasm,
      buildWasm([
        buildCustomSection('name', nonDataPayload.toString('utf8')),
        // Code section (ID 10) carrying non-data bytes must not trigger Data scan.
        buildSection(10, [
          1,
          nonDataPayload.length + 2,
          0,
          ...nonDataPayload,
          0x0b,
        ]),
        buildPassiveDataSection([
          'desktop.inspector.outline.empty',
          'desktop.inspector.frame.present',
          'desktop.inspector.frame.empty',
          'desktop.inspector.frame.list',
          'desktop.inspector.tag.list',
          'desktop.explorer.menu',
          'desktop.explorer.display.order.createdAt',
          'desktop.explorer.display.qa.split',
          'desktop.app_tabs.drop_indicator',
          ...EXPLORER_SNAPSHOT_PREFIXES.map(prefix => prefix.slice(0, -1)),
          'desktop.sidebar',
          'desktop.sidebar.settings',
          'desktop.trash.restore_selected',
          'desktop.trash.delete_selected',
          'desktop.pane.1.topbar.day.2026-12-01',
          'desktop.settings.appearance',
          'desktop.collections.add',
          'desktop.collection_editor.filter.method',
          'desktop.collection_editor.include.toggle',
          'desktop.collection_editor.menu.rows',
          'desktop.workbench.topbar',
          'desktop.journals.create',
        ]),
      ])
    );
    const passRun = spawnSync(process.execPath, [SCRIPT_PATH, cleanWasm], {
      encoding: 'utf8',
    });
    assert.equal(passRun.status, 0, passRun.stderr);
    assert.match(passRun.stdout, /326\/326 prefixes at 0/);

    const desktopOnlyOptWasm = join(dir, 'affine_desktop_bg.opt.wasm');
    writeFileSync(
      desktopOnlyOptWasm,
      buildWasm([buildPassiveDataSection(['desktop.settings.appearance'])])
    );
    const singleRun = spawnSync(
      process.execPath,
      [SCRIPT_PATH, desktopOnlyOptWasm],
      { encoding: 'utf8' }
    );
    assert.equal(singleRun.status, 0, singleRun.stderr);
    assert.match(singleRun.stdout, /326\/326 prefixes at 0/);
    assert.match(singleRun.stdout, /affine_desktop_bg\.opt\.wasm/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('detects forbidden snapshot prefixes in runtime .id() calls and local helpers', () => {
  const repoResult = verifyRuntimeIdPrefixes();
  assert.equal(
    repoResult.ok,
    true,
    `Unexpected runtime .id() leaks in repo: ${JSON.stringify(repoResult.violations)}`
  );

  const cases = [
    {
      name: 'direct string literal in .id()',
      rel: 'blocksuite/crates/editor/src/picker.rs',
      src: 'fn view() { div().id("overlay.linked_doc_menu.more"); }\n',
      expected: [
        {
          line: 1,
          prefix: 'overlay.linked_doc_menu.more',
          kind: 'direct .id()',
        },
      ],
    },
    {
      name: 'format! and raw string inside .id()',
      rel: 'packages/frontend/desktop/src/row.rs',
      src: [
        'fn view(id: &str) {',
        '  div().id(SharedString::from(format!("desktop.list.doc.{id}")));',
        '  div().id(r#"overlay.slash_menu"#);',
        '}',
      ].join('\n'),
      expected: [
        { line: 2, prefix: 'desktop.list.doc.', kind: 'direct .id()' },
        { line: 3, prefix: 'overlay.slash_menu', kind: 'direct .id()' },
      ],
    },
    {
      name: 'closure and fn parameter forwarding including .into() and .clone()',
      rel: 'blocksuite/crates/editor/src/date_picker.rs',
      src: [
        "fn nav_btn(elem_id: &'static str) {",
        '  div().id(elem_id.into()).snapshot(elem_id, Some("overlay.slash_menu"));',
        '}',
        'fn view() {',
        "  let header_btn = |elem_id: &'static str, label: &str| {",
        "    let quote = '\"';",
        '    div().id(elem_id.clone()).child(label).child(quote)',
        '  };',
        '  header_btn("overlay.slash_menu.preview", "Month");',
        '  nav_btn("overlay.slash_menu.query");',
        '}',
      ].join('\n'),
      expected: [
        {
          line: 9,
          prefix: 'overlay.slash_menu.preview',
          kind: 'header_btn(arg 0) -> .id()',
        },
        {
          line: 10,
          prefix: 'overlay.slash_menu.query',
          kind: 'nav_btn(arg 0) -> .id()',
        },
      ],
    },
    {
      name: 'escaped quote char literal does not desync scanning',
      rel: 'blocksuite/crates/editor/src/lex.rs',
      src: [
        'fn view() {',
        "  let chars = ['\\'', '\"', b'\"', '😀'];",
        '  let _ = chars;',
        '  div().id("overlay.slash_menu");',
        '}',
      ].join('\n'),
      expected: [
        { line: 4, prefix: 'overlay.slash_menu', kind: 'direct .id()' },
      ],
    },
    {
      name: 'line number stays accurate after inline #[cfg(test)] module',
      rel: 'packages/frontend/desktop/src/after_test.rs',
      src: [
        '#[cfg(test)]',
        'mod tests {',
        '  fn t() { div().id("overlay.slash_menu"); }',
        '}',
        '',
        'fn live() {',
        '  div().id("overlay.slash_menu");',
        '}',
      ].join('\n'),
      expected: [
        { line: 7, prefix: 'overlay.slash_menu', kind: 'direct .id()' },
      ],
    },
    {
      name: 'commented helper calls, snap_id!(), string-only params, and #[cfg(test)] are ignored',
      rel: 'packages/frontend/desktop/src/clean.rs',
      src: [
        '/// Example: nav("overlay.slash_menu.query")',
        "fn nav(elem_id: &'static str, label: &str) {",
        '  div().id(elem_id).id("label").child(label);',
        '}',
        'fn view() {',
        '  // nav("overlay.slash_menu.query");',
        '  /* nav("desktop.list.doc.1"); */',
        '  let doc = "nav(\\"overlay.slash_menu.query\\")";',
        '  let _ = doc;',
        '  nav("safe-runtime-id", "overlay.slash_menu.query");',
        '  div()',
        '    .id("safe-runtime-id")',
        '    .snapshot(ui::snap_id!("overlay.slash_menu"), None);',
        '}',
        '#[cfg(test)]',
        'mod tests {',
        '  fn t() { div().id("overlay.slash_menu"); }',
        '}',
      ].join('\n'),
      expected: [],
    },
    {
      name: 'harness binary under src/bin/ is ignored',
      rel: 'packages/frontend/desktop/src/bin/desktop_harness.rs',
      src: 'fn main() { div().id("overlay.slash_menu"); }\n',
      expected: [],
    },
    {
      name: 'trailing-dot prefix collision via .id() and ElementId::from() without trailing dot',
      rel: 'packages/frontend/desktop/src/rodata_collision.rs',
      src: [
        'fn view(id: &str) {',
        '  div().id(("desktop.explorer.group_toggle", id));',
        '  let _ = ElementId::from(("desktop.comments.anchor", id));',
        '  div().id(("explorer-group-toggle", id));',
        '  div().id("safe").snapshot(ui::snap_id!("desktop.explorer.group_toggle.{}", id), None);',
        '}',
      ].join('\n'),
      expected: [
        {
          line: 2,
          prefix: 'desktop.explorer.group_toggle.',
          kind: 'direct .id()',
        },
        {
          line: 3,
          prefix: 'desktop.comments.anchor.',
          kind: 'direct ElementId::from()',
        },
      ],
    },
    {
      name: 'ElementId::Name, ElementId::NamedInteger, use_keyed_state first arg, and helper to ElementId::from',
      rel: 'packages/frontend/desktop/src/rodata_constructors.rs',
      src: [
        'fn make_id(key: &str) -> ElementId {',
        '  ElementId::from((key, 1usize))',
        '}',
        'fn view(window: &mut Window, app: &mut App) {',
        '  let _ = ui::ElementId::Name("desktop.settings.license".into());',
        '  let _ = ui::ElementId::NamedInteger("desktop.topbar".into(), 0);',
        '  let _ = window.use_keyed_state(("desktop.settings.storage.export", 1), app, |_, _| "desktop.explorer.group_toggle");',
        '  let _ = make_id("desktop.explorer.menu");',
        '  let _ = ElementId::Name("settings-license".into());',
        '  let _ = window.use_keyed_state(("settings-storage-export", 1), app, |_, _| ui::snap_id!("desktop.settings.storage.export"));',
        '}',
      ].join('\n'),
      expected: [
        {
          line: 5,
          prefix: 'desktop.settings.license.',
          kind: 'direct ElementId::Name()',
        },
        {
          line: 6,
          prefix: 'desktop.topbar.',
          kind: 'direct ElementId::NamedInteger()',
        },
        {
          line: 7,
          prefix: 'desktop.settings.storage.export',
          kind: 'direct .use_keyed_state()',
        },
        {
          line: 8,
          prefix: 'desktop.explorer.menu.',
          kind: 'make_id(arg 0) -> ElementId::from()',
        },
      ],
    },
  ];

  for (const tc of cases) {
    const dir = mkdtempSync(join(tmpdir(), 'snapshot-prefix-runtime-id-'));
    try {
      const full = join(dir, tc.rel);
      mkdirSync(join(full, '..'), { recursive: true });
      writeFileSync(full, tc.src);
      const result = verifyRuntimeIdPrefixes({ repoRoot: dir });
      assert.equal(result.ok, tc.expected.length === 0, tc.name);
      assert.deepEqual(
        result.violations.map(({ line, prefix, kind }) => ({
          line,
          prefix,
          kind,
        })),
        tc.expected,
        tc.name
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }
});
