#!/usr/bin/env node
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));

const CORE_ICONS = [
  // Mode switch
  ['TEXT_ALIGN_LEFT', 'TextAlignLeftIcon'],
  ['TEXT_ALIGN_CENTER', 'TextAlignCenterIcon'],
  ['TEXT_ALIGN_RIGHT', 'TextAlignRightIcon'],
  ['FONT', 'FontIcon'],
  ['TABLE', 'TableIcon'],
  ['EMBED', 'EmbedIcon'],
  ['EXPORT_TO_PDF', 'ExportToPdfIcon'],
  ['DATABASE_KANBAN_VIEW', 'DatabaseKanbanViewIcon'],
  ['DUAL_LINK', 'DualLinkIcon'],
  ['NEW_PAGE', 'NewPageIcon'],
  ['GROUP', 'GroupIcon'],
  ['CLOUD_WORKSPACE', 'CloudWorkspaceIcon'],
  ['ARROW_LEFT_BIG', 'ArrowLeftBigIcon'],
  ['HIGHLIGHT_DUOTONE', 'HighLightDuotoneIcon'],
  ['TEXT_COLOR', 'TextColorIcon'],
  ['SIGN_OUT', 'SignOutIcon'],
  ['PAYMENT', 'PaymentIcon'],
  ['TEXT_BACKGROUND', 'TextBackgroundDuotoneIcon'],
  ['YOUTUBE_DUOTONE', 'YoutubeDuotoneIcon'],
  ['GITHUB_DUOTONE', 'GithubDuotoneIcon'],
  ['FIGMA_DUOTONE', 'FigmaDuotoneIcon'],
  ['LOOM_LOGO_DUOTONE', 'LoomLogoDuotoneIcon'],
  ['LOOM_LOGO', 'LoomLogoIcon'],
  ['PAGE', 'PageIcon'],
  ['EDGELESS', 'EdgelessIcon'],
  // Headings
  ['HEADING_1', 'Heading1Icon'],
  ['HEADING_2', 'Heading2Icon'],
  ['HEADING_3', 'Heading3Icon'],
  ['HEADING_4', 'Heading4Icon'],
  ['HEADING_5', 'Heading5Icon'],
  ['HEADING_6', 'Heading6Icon'],
  ['HEADINGS', 'HeadingsIcon'],
  // Lists
  ['BULLETED_LIST', 'BulletedListIcon'],
  ['NUMBERED_LIST', 'NumberedListIcon'],
  ['CHECKBOX_UNCHECKED', 'CheckBoxUnIcon'],
  ['CHECKBOX_CHECKED_SOLID', 'CheckBoxCheckSolidIcon'],
  ['CHECKBOX_CHECKED_LINEAR', 'CheckBoxCheckLinearIcon'],
  ['TOGGLE_DOWN', 'ToggleDownIcon'],
  ['TOGGLE_RIGHT', 'ToggleRightIcon'],
  // Blocks
  ['QUOTE', 'QuoteIcon'],
  ['DIVIDER', 'DividerIcon'],
  ['CODE_BLOCK', 'CodeBlockIcon'],
  ['INLINE_CODE', 'CodeIcon'],
  ['IMAGE', 'ImageIcon'],
  ['ATTACHMENT', 'AttachmentIcon'],
  // Formatting & actions
  ['COPY', 'CopyIcon'],
  ['DUPLICATE', 'DuplicateIcon'],
  ['LINK', 'LinkIcon'],
  ['LINKED_PAGE', 'LinkedPageIcon'],
  ['LINKED_EDGELESS', 'LinkedEdgelessIcon'],
  ['ALIAS', 'AliasIcon'],
  ['BLOCK_LINK', 'BlockLinkIcon'],
  ['BOLD', 'BoldIcon'],
  ['ITALIC', 'ItalicIcon'],
  ['UNDERLINE', 'UnderLineIcon'],
  ['STRIKETHROUGH', 'StrikeThroughIcon'],
  ['DELETE', 'DeleteIcon'],
  ['DRAG_HANDLE', 'DragCursorIcon'],
  ['DRAG_HANDLE_GRIP', 'DragHandleIcon'],
  ['UNDO', 'UndoIcon'],
  ['REDO', 'RedoIcon'],
  ['RIGHT_TAB', 'RightTabIcon'],
  ['COLLAPSE_TAB', 'CollapseTabIcon'],
  ['KEYBOARD', 'KeyboardIcon'],
  ['TEX', 'TeXIcon'],
  ['NEW_XXX_PAGE', 'NewXxxPageIcon'],
  ['NEW_XXX_EDGELESS', 'NewXxxEdgelessIcon'],
  ['ELLIPSE', 'EllipseIcon'],
  ['MORE_HORIZONTAL', 'MoreHorizontalIcon'],
  ['INFORMATION', 'InformationIcon'],
  ['INFORMATION_FILL_DUOTONE', 'InformationFillDuotoneIcon'],
  ['INFO', 'InfoIcon'],
  ['ACCOUNT', 'AccountIcon'],
  ['WARNING', 'WarningIcon'],
  // Edgeless tools
  ['SHAPE', 'ShapeIcon'],
  ['SQUARE', 'SquareIcon'],
  ['ROUNDED_RECTANGLE', 'RoundedRectangleIcon'],
  ['DIAMOND', 'DiamondIcon'],
  ['TRIANGLE', 'TriangleIcon'],
  ['CONNECTOR_STRAIGHT', 'ConnectorLIcon'],
  ['CONNECTOR_ELBOW', 'ConnectorEIcon'],
  ['CONNECTOR_CURVE', 'ConnectorCIcon'],
  ['BRUSH', 'BrushIcon'],
  ['ERASER', 'EraserIcon'],
  ['PEN', 'PenIcon'],
  ['HAND', 'HandIcon'],
  ['SELECT', 'SelectIcon'],
  ['NOTE', 'NoteShadowDuotoneIcon'],
  ['FRAME', 'FrameIcon'],
  ['TEXT', 'TextIcon'],
  ['ADD_TEXT', 'AddTextIcon'],
  ['ZOOM_IN', 'ZoomUpIcon'],
  ['ZOOM_OUT', 'ZoomDownIcon'],
  ['PLUS', 'PlusIcon'],
  ['ADD_CURSOR', 'AddCursorIcon'],
  ['MINUS', 'MinusIcon'],
  ['SUB_NODE', 'SubNodeIcon'],
  ['SIBLING_NODE', 'SiblingNodeIcon'],
  // Database column menu & record peek
  ['DATABASE_TABLE_VIEW', 'DatabaseTableViewIcon'],
  ['PROGRESS', 'ProgressIcon'],
  ['SINGLE_SELECT', 'SingleSelectIcon'],
  ['SINGLE_SELECT_CHECK_SOLID', 'SingleSelectCheckSolidIcon'],
  ['CENTER_PEEK', 'CenterPeekIcon'],
  ['MOVE_LEFT', 'MoveLeftIcon'],
  ['ARROW_UP_BIG_TOP', 'ArrowUpBigTopIcon'],
  ['ARROW_UP_BIG', 'ArrowUpBigIcon'],
  ['ARROW_DOWN_BIG', 'ArrowDownBigIcon'],
  ['ARROW_DOWN_BIG_BOTTOM', 'ArrowDownBigBottomIcon'],
  ['LOCK', 'LockIcon'],
  ['UNLOCK', 'UnlockIcon'],
  ['MOVE_RIGHT', 'MoveRightIcon'],
  ['INSERT_ABOVE', 'InsertAboveIcon'],
  ['INSERT_BELOW', 'InsertBelowIcon'],
  ['INSERT_LEFT', 'InsertLeftIcon'],
  ['INSERT_RIGHT', 'InsertRightIcon'],
  ['INVISIBLE', 'InvisibleIcon'],
  // Explorer, collections & actions
  ['INSERT_INTO_PAGE', 'InsertIntoPageIcon'],
  ['UNGROUP', 'UngroupIcon'],
  ['FILTER', 'FilterIcon'],
  ['FILTER_MINUS', 'FilterMinusIcon'],
  ['SORT', 'SortIcon'],
  ['SORT_UP', 'SortUpIcon'],
  ['SORT_DOWN', 'SortDownIcon'],
  ['RESET', 'ResetIcon'],
  ['DELETE_PERMANENTLY', 'DeletePermanentlyIcon'],
  ['RELEASE_FROM_GROUP', 'ReleaseFromGroupIcon'],
  ['ALIGN_LEFT', 'AlignLeftIcon'],
  ['ALIGN_HORIZONTAL_CENTER', 'AlignHorizontalCenterIcon'],
  ['ALIGN_RIGHT', 'AlignRightIcon'],
  ['DISTRIBUTE_HORIZONTAL', 'DistributeHorizontalIcon'],
  ['ALIGN_TOP', 'AlignTopIcon'],
  ['ALIGN_VERTICAL_CENTER', 'AlignVerticalCenterIcon'],
  ['ALIGN_BOTTOM', 'AlignBottomIcon'],
  ['DISTRIBUTE_VERTICAL', 'DistributeVerticalIcon'],
  ['RESIZE_TIDY_UP', 'ResizeTidyUpIcon'],
  ['AUTO_TIDY_UP', 'AutoTidyUpIcon'],
  ['PALETTE', 'PaletteIcon'],
  ['AUTO_HEIGHT', 'AutoHeightIcon'],
  ['CUSTOMIZED_HEIGHT', 'CustomizedHeightIcon'],
  ['MULTI_SELECT', 'MultiSelectIcon'],
  ['GRID', 'GridIcon'],
  // Code toolbar, captions & filterable menus
  ['CAPTION', 'CaptionIcon'],
  ['WRAP', 'WrapIcon'],
  ['CANCEL_WRAP', 'CancelWrapIcon'],
  ['COLLAPSE', 'CollapseIcon'],
  ['EXPAND', 'ExpandIcon'],
  ['ARROW_DOWN_SMALL', 'ArrowDownSmallIcon'],
  ['MORE_VERTICAL', 'MoreVerticalIcon'],
  ['DONE', 'DoneIcon'],
  ['SEARCH', 'SearchIcon'],
  ['COMMENT', 'CommentIcon'],
  // Shell navigation & workspace icons
  ['ARROW_LEFT_SMALL', 'ArrowLeftSmallIcon'],
  ['ARROW_RIGHT_SMALL', 'ArrowRightSmallIcon'],
  ['CLOSE', 'CloseIcon'],
  ['DOWNLOAD', 'DownloadIcon'],
  ['REPLACE', 'ReplaceIcon'],
  ['FAVORITED', 'FavoritedIcon'],
  ['FAVORITE', 'FavoriteIcon'],
  ['SIDEBAR', 'SidebarIcon'],
  ['TODAY', 'TodayIcon'],
  ['TOMORROW', 'TomorrowIcon'],
  ['YESTERDAY', 'YesterdayIcon'],
  ['NOW', 'NowIcon'],
  ['CALENDAR_XMARK', 'CalendarXmarkIcon'],
  ['GROUPING', 'GroupingIcon'],
  ['MINDMAP', 'MindmapIcon'],
  ['FOLDER', 'FolderIcon'],
  ['VIEW_LAYERS', 'ViewLayersIcon'],
  ['VIEW_BAR', 'ViewBarIcon'],
  ['TAG', 'TagIcon'],
  ['TAGS', 'TagsIcon'],
  ['SETTINGS', 'SettingsIcon'],
  ['NOTIFICATION', 'NotificationIcon'],
  ['SPLIT_VIEW', 'SplitViewIcon'],
  ['EXPAND_FULL', 'ExpandFullIcon'],
  ['HOME', 'HomeIcon'],
  ['ALL_DOCS', 'AllDocsIcon'],
  ['JOURNAL', 'JournalIcon'],
  ['COLLECTIONS', 'CollectionsIcon'],
  ['ADMIN', 'AdminIcon'],
  ['TOC', 'TocIcon'],
  ['EDIT', 'EditIcon'],
  ['SHARE', 'ShareIcon'],
  ['OPEN_IN_NEW', 'OpenInNewIcon'],
  ['PAGE_WIDTH', 'LongerIcon'],
  // Presentation toolbar
  ['FLIP_DIRECTION', 'FlipDirectionIcon'],
  ['START_POINT', 'StartPointIcon'],
  ['START_POINT_ARROW', 'StartPointArrowIcon'],
  ['START_POINT_TRIANGLE', 'StartPointTriangleIcon'],
  ['START_POINT_CIRCLE', 'StartPointCircleIcon'],
  ['START_POINT_DIAMOND', 'StartPointDiamondIcon'],
  ['END_POINT_ARROW', 'EndPointArrowIcon'],
  ['END_POINT_TRIANGLE', 'EndPointTriangleIcon'],
  ['END_POINT_CIRCLE', 'EndPointCircleIcon'],
  ['END_POINT_DIAMOND', 'EndPointDiamondIcon'],
  ['LAYER', 'LayerIcon'],
  ['STOP_AI', 'StopAiIcon'],
  ['EXPAND_CLOSE', 'ExpandCloseIcon'],
  ['PRESENTATION', 'PresentationIcon'],
  // Document properties
  ['NUMBER', 'NumberIcon'],
  ['DATE_TIME', 'DateTimeIcon'],
  ['FILE', 'FileIcon'],
  ['HISTORY', 'HistoryIcon'],
  ['VIEW', 'ViewIcon'],
  ['SMILE_SOLID', 'SmileSolidIcon'],
  ['TEMPLATE', 'TemplateIcon'],
  ['ARROW_UP_SMALL', 'ArrowUpSmallIcon'],
  // Import and export
  ['EXPORT', 'ExportIcon'],
  ['EXPORT_TO_HTML', 'ExportToHtmlIcon'],
  ['EXPORT_TO_MARKDOWN', 'ExportToMarkdownIcon'],
  ['EXPORT_TO_PNG', 'ExportToPngIcon'],
  ['IMPORT', 'ImportIcon'],
  ['NOTION', 'NotionIcon'],
  ['ZIP', 'ZipIcon'],
  ['HELP', 'HelpIcon'],
  ['PRINTER', 'PrinterIcon'],
  // Sign-in and sharing
  ['LOGO_1', 'Logo1Icon'],
  ['GOOGLE', 'GoogleIcon'],
  ['GITHUB', 'GithubIcon'],
  ['APPLE', 'AppleIcon'],
  ['PUBLISH', 'PublishIcon'],
  ['LOCAL_WORKSPACE', 'LocalWorkspaceIcon'],
  ['ARROW_RIGHT_BIG', 'ArrowRightBigIcon'],
  // Settings sidebar
  ['APPEARANCE', 'AppearanceIcon'],
  ['PROPERTY', 'PropertyIcon'],
  ['SAVE', 'SaveIcon'],
  ['COLLABORATION', 'CollaborationIcon'],
  // Toolbar chrome & layout icons
  ['BOOKMARK', 'BookmarkIcon'],
  ['SMILE', 'SmileIcon'],
  ['UNLINK', 'UnlinkIcon'],
  ['STYLE', 'StyleIcon'],
  ['STYLE_GENERAL', 'StyleGeneralIcon'],
  ['STYLE_SCRIBBLE', 'StyleScribbleIcon'],
  ['RIGHT_LAYOUT', 'RightLayoutIcon'],
  ['RADIANT', 'RadiantIcon'],
  ['LAYOUT', 'LayoutIcon'],
  ['SELFHOST', 'SelfhostIcon'],
  ['TITLE', 'TitleIcon'],
  ['MEMBER', 'MemberIcon'],
  ['BLOCK', 'BlockIcon'],
  ['SHARE_IOS', 'ShareiOsIcon'],
  ['NOTE_NO_SHADOW', 'NoteNoShadowIcon'],
  ['EXPERIMENT', 'ExperimentIcon'],
  ['ADD_ORGANIZE', 'AddOrganizeIcon'],
  ['ADD_TAG', 'AddTagIcon'],
  ['ADD_COLLECTION', 'AddCollectionIcon'],
  ['REMOVE_FOLDER', 'RemoveFolderIcon'],
  // The upstream export spells Image as Imgae.
  ['COPY_AS_IMAGE', 'CopyAsImgaeIcon'],
  ['SCRIBBLED_SQUARE', 'ScribbledSquareIcon'],
  ['SCRIBBLED_ELLIPSE', 'ScribbledEllipseIcon'],
  ['SCRIBBLED_DIAMOND', 'ScribbledDiamondIcon'],
  ['SCRIBBLED_TRIANGLE', 'ScribbledTriangleIcon'],
  ['SCRIBBLED_ROUNDED_RECTANGLE', 'ScribbledRoundedRectangleIcon'],
  ['DISCORD', 'DiscordIcon'],
  ['VOICE', 'VoiceIcon'],
  ['PLAY_FILL', 'PlayFillIcon'],
];

/**
 * Deterministic UTF-8 / code-unit byte-order comparison matching Rust `&str` `Ord`.
 */
function cmpCodeUnit(a, b) {
  return a < b ? -1 : a > b ? 1 : 0;
}

function parseArgs(argv) {
  const opts = {
    check: false,
    outDir: __dirname,
    nodeModules: process.env.NP_NODE_MODULES ?? null,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--check') {
      opts.check = true;
    } else if (arg === '--out-dir') {
      opts.outDir = path.resolve(argv[++i]);
    } else if (arg === '--node-modules') {
      opts.nodeModules = path.resolve(argv[++i]);
    } else if (arg === '--help' || arg === '-h') {
      console.log(
        'Usage: extract-tokens.mjs [--check] [--out-dir <dir>] [--node-modules <dir>]'
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function findNodeModulesDir(explicitDir) {
  if (explicitDir) {
    const themeCss = path.join(
      explicitDir,
      '@toeverything/theme/dist/style.css'
    );
    if (!fs.existsSync(themeCss)) {
      throw new Error(`Theme stylesheet not found at ${themeCss}`);
    }
    return explicitDir;
  }

  let dir = __dirname;
  while (true) {
    const candidate = path.join(dir, 'node_modules');
    if (
      fs.existsSync(path.join(candidate, '@toeverything/theme/dist/style.css'))
    ) {
      return candidate;
    }
    const parent = path.dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }

  throw new Error(
    'Could not locate node_modules/@toeverything/theme/dist/style.css. Pass --node-modules <dir> or set NP_NODE_MODULES.'
  );
}

/**
 * Strip CSS comments and all `@...` at-rules (including nested `@media print { ... }`)
 * using balanced brace scanning so screen `:root` and `[data-theme=...]` tokens are
 * never overwritten by print or conditional media blocks.
 */
function stripCssAtRules(cssText) {
  const noComments = cssText.replace(/\/\*[\s\S]*?\*\//g, '');
  let out = '';
  let i = 0;
  const n = noComments.length;

  while (i < n) {
    const ch = noComments[i];
    if (ch === '@') {
      // Advance to either ';' (statement at-rule) or '{' (block at-rule)
      while (i < n && noComments[i] !== ';' && noComments[i] !== '{') {
        i += 1;
      }
      if (i < n && noComments[i] === ';') {
        i += 1;
      } else if (i < n && noComments[i] === '{') {
        let depth = 1;
        i += 1;
        while (i < n && depth > 0) {
          if (noComments[i] === '{') depth += 1;
          else if (noComments[i] === '}') depth -= 1;
          i += 1;
        }
      }
      continue;
    }
    out += ch;
    i += 1;
  }

  return out;
}

function parseCssCustomProperties(cssText) {
  const stripped = stripCssAtRules(cssText);
  const root = new Map();
  const light = new Map();
  const dark = new Map();

  for (const match of stripped.matchAll(/([^{}]+)\{([^{}]+)\}/g)) {
    const selector = match[1].trim();
    const body = match[2];
    const target =
      selector === ':root'
        ? root
        : selector === '[data-theme=light]' ||
            selector === '[data-theme="light"]'
          ? light
          : selector === '[data-theme=dark]' ||
              selector === '[data-theme="dark"]'
            ? dark
            : null;
    if (!target) continue;

    for (const decl of body.matchAll(/(--[a-zA-Z0-9_-]+)\s*:\s*([^;]+)/g)) {
      target.set(decl[1].trim(), decl[2].trim());
    }
  }

  return { root, light, dark };
}

function clampByte(n) {
  return Math.max(0, Math.min(255, Math.round(n)));
}

function parseColor(raw) {
  const val = raw.trim();
  if (val === 'transparent') {
    return { r: 0, g: 0, b: 0, a: 0 };
  }

  if (val.startsWith('#')) {
    const hex = val.slice(1);
    if (hex.length === 3 && /^[0-9a-fA-F]{3}$/.test(hex)) {
      return {
        r: parseInt(hex[0] + hex[0], 16),
        g: parseInt(hex[1] + hex[1], 16),
        b: parseInt(hex[2] + hex[2], 16),
        a: 255,
      };
    }
    if (hex.length === 4 && /^[0-9a-fA-F]{4}$/.test(hex)) {
      return {
        r: parseInt(hex[0] + hex[0], 16),
        g: parseInt(hex[1] + hex[1], 16),
        b: parseInt(hex[2] + hex[2], 16),
        a: parseInt(hex[3] + hex[3], 16),
      };
    }
    if (hex.length === 6 && /^[0-9a-fA-F]{6}$/.test(hex)) {
      return {
        r: parseInt(hex.slice(0, 2), 16),
        g: parseInt(hex.slice(2, 4), 16),
        b: parseInt(hex.slice(4, 6), 16),
        a: 255,
      };
    }
    if (hex.length === 8 && /^[0-9a-fA-F]{8}$/.test(hex)) {
      return {
        r: parseInt(hex.slice(0, 2), 16),
        g: parseInt(hex.slice(2, 4), 16),
        b: parseInt(hex.slice(4, 6), 16),
        a: parseInt(hex.slice(6, 8), 16),
      };
    }
    return null;
  }

  const rgbaMatch = val.match(
    /^rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)(?:\s*[,/]\s*([\d.]+%?))?\s*\)$/i
  );
  if (rgbaMatch) {
    const r = clampByte(Number(rgbaMatch[1]));
    const g = clampByte(Number(rgbaMatch[2]));
    const b = clampByte(Number(rgbaMatch[3]));
    let a = 255;
    if (rgbaMatch[4] !== undefined) {
      if (rgbaMatch[4].endsWith('%')) {
        a = clampByte((Number(rgbaMatch[4].slice(0, -1)) / 100) * 255);
      } else {
        a = clampByte(Number(rgbaMatch[4]) * 255);
      }
    }
    return { r, g, b, a };
  }

  return null;
}

function requireVar(map, name) {
  const value = map.get(name);
  if (value === undefined || value.trim() === '') {
    throw new Error(`Required CSS custom property missing: ${name}`);
  }
  return value.trim();
}

function parsePxStrict(raw, name) {
  const m = raw.trim().match(/^(-?\d+(?:\.\d+)?)px$/i);
  if (m) return Number(m[1]);
  const num = Number(raw.trim());
  if (Number.isFinite(num)) return num;
  throw new Error(`Expected px or numeric value for ${name}, got: ${raw}`);
}

function requirePx(map, name) {
  return parsePxStrict(requireVar(map, name), name);
}

const STRICT_NUMBER_RE = /^[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?$/;

function parseStrictNumber(raw, context) {
  const trimmed = String(raw).trim();
  if (!STRICT_NUMBER_RE.test(trimmed)) {
    throw new Error(`Invalid numeric value "${raw}" in ${context}`);
  }
  const n = Number(trimmed);
  if (!Number.isFinite(n)) {
    throw new Error(`Non-finite numeric value "${raw}" in ${context}`);
  }
  return n;
}

export function formatF32(n, context = 'value') {
  if (
    typeof n !== 'number' ||
    !Number.isFinite(n) ||
    !Number.isFinite(Math.fround(n))
  ) {
    throw new Error(
      `Out-of-range or non-finite f32 value "${n}" in ${context}`
    );
  }
  const normalized = Object.is(n, -0) ? 0 : n;
  const s = String(normalized);
  return /[eE]/.test(s) || s.includes('.') ? `${s}_f32` : `${s}.0_f32`;
}

function rustStr(s) {
  return JSON.stringify(String(s));
}

function formatRgba(c) {
  return `Rgba::new(${c.r}, ${c.g}, ${c.b}, ${c.a})`;
}

function resolveColorVar(map, name, depth = 0) {
  if (depth > 8) return null;
  const raw = map.get(name);
  if (!raw) return null;
  const varRef = raw.match(/^var\(\s*(--[a-zA-Z0-9_-]+)\s*\)$/);
  if (varRef) {
    return resolveColorVar(map, varRef[1], depth + 1);
  }
  return parseColor(raw);
}

function clampRange(n, min, max) {
  return Math.max(min, Math.min(max, n));
}

export function parseShadowColor(raw, tokenName = 'shadow') {
  const val = raw.trim();
  if (val.startsWith('#')) {
    const hex = val.slice(1);
    if (hex.length === 3 && /^[0-9a-fA-F]{3}$/.test(hex)) {
      const r = parseInt(hex[0] + hex[0], 16);
      const g = parseInt(hex[1] + hex[1], 16);
      const b = parseInt(hex[2] + hex[2], 16);
      return {
        rExpr: `${r}.0_f32 / 255.0_f32`,
        gExpr: `${g}.0_f32 / 255.0_f32`,
        bExpr: `${b}.0_f32 / 255.0_f32`,
        alphaExpr: '1.0_f32',
      };
    }
    if (hex.length === 4 && /^[0-9a-fA-F]{4}$/.test(hex)) {
      const r = parseInt(hex[0] + hex[0], 16);
      const g = parseInt(hex[1] + hex[1], 16);
      const b = parseInt(hex[2] + hex[2], 16);
      const a = parseInt(hex[3] + hex[3], 16);
      return {
        rExpr: `${r}.0_f32 / 255.0_f32`,
        gExpr: `${g}.0_f32 / 255.0_f32`,
        bExpr: `${b}.0_f32 / 255.0_f32`,
        alphaExpr: `${a}.0_f32 / 255.0_f32`,
      };
    }
    if (hex.length === 6 && /^[0-9a-fA-F]{6}$/.test(hex)) {
      const r = parseInt(hex.slice(0, 2), 16);
      const g = parseInt(hex.slice(2, 4), 16);
      const b = parseInt(hex.slice(4, 6), 16);
      return {
        rExpr: `${r}.0_f32 / 255.0_f32`,
        gExpr: `${g}.0_f32 / 255.0_f32`,
        bExpr: `${b}.0_f32 / 255.0_f32`,
        alphaExpr: '1.0_f32',
      };
    }
    if (hex.length === 8 && /^[0-9a-fA-F]{8}$/.test(hex)) {
      const r = parseInt(hex.slice(0, 2), 16);
      const g = parseInt(hex.slice(2, 4), 16);
      const b = parseInt(hex.slice(4, 6), 16);
      const a = parseInt(hex.slice(6, 8), 16);
      return {
        rExpr: `${r}.0_f32 / 255.0_f32`,
        gExpr: `${g}.0_f32 / 255.0_f32`,
        bExpr: `${b}.0_f32 / 255.0_f32`,
        alphaExpr: `${a}.0_f32 / 255.0_f32`,
      };
    }
    return null;
  }

  const fnMatch = val.match(/^rgba?\(\s*([^)]+?)\s*\)$/i);
  if (fnMatch) {
    const inner = fnMatch[1];
    let rgbParts;
    let alphaPart;
    if (inner.includes(',')) {
      const parts = inner.split(',').map(p => p.trim());
      if (parts.length !== 3 && parts.length !== 4) {
        throw new Error(
          `Expected 3 or 4 channels in shadow color "${raw}" of ${tokenName}`
        );
      }
      rgbParts = parts.slice(0, 3);
      alphaPart = parts[3];
    } else {
      const slashParts = inner.split('/').map(p => p.trim());
      if (slashParts.length > 2) {
        throw new Error(
          `Invalid slash syntax in shadow color "${raw}" of ${tokenName}`
        );
      }
      rgbParts = slashParts[0].split(/\s+/).filter(Boolean);
      if (rgbParts.length !== 3) {
        throw new Error(
          `Expected 3 RGB channels in shadow color "${raw}" of ${tokenName}`
        );
      }
      alphaPart = slashParts[1];
    }

    const parseChannelExpr = chRaw => {
      if (chRaw.endsWith('%')) {
        const pct = clampRange(
          parseStrictNumber(chRaw.slice(0, -1), tokenName),
          0,
          100
        );
        return `${formatF32(pct / 100, tokenName)}`;
      }
      const ch = clampRange(parseStrictNumber(chRaw, tokenName), 0, 255);
      return `${formatF32(ch, tokenName)} / 255.0_f32`;
    };

    const rExpr = parseChannelExpr(rgbParts[0]);
    const gExpr = parseChannelExpr(rgbParts[1]);
    const bExpr = parseChannelExpr(rgbParts[2]);
    let alphaExpr = '1.0_f32';
    if (alphaPart !== undefined) {
      if (alphaPart.endsWith('%')) {
        const pct = clampRange(
          parseStrictNumber(alphaPart.slice(0, -1), tokenName),
          0,
          100
        );
        alphaExpr = formatF32(pct / 100, tokenName);
      } else {
        const alpha = clampRange(parseStrictNumber(alphaPart, tokenName), 0, 1);
        alphaExpr = formatF32(alpha, tokenName);
      }
    }
    return { rExpr, gExpr, bExpr, alphaExpr };
  }

  return null;
}

function parseShadowLengthPx(token, tokenName) {
  const m = token.trim().match(/^(.+?)(?:px)?$/i);
  if (!m) {
    throw new Error(`Unparseable shadow length "${token}" in ${tokenName}`);
  }
  return parseStrictNumber(m[1], tokenName);
}

export function parseShadowLayers(raw, tokenName = 'shadow') {
  const trimmed = raw.trim();
  if (trimmed === 'unset' || trimmed === 'none') {
    return [];
  }

  // Split by commas outside parentheses so `rgba(r, g, b, a)` stays intact.
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < trimmed.length; i += 1) {
    const ch = trimmed[i];
    if (ch === '(') depth += 1;
    else if (ch === ')') depth -= 1;
    else if (ch === ',' && depth === 0) {
      parts.push(trimmed.slice(start, i));
      start = i + 1;
    }
  }
  if (depth !== 0) {
    throw new Error(`Unbalanced parentheses in shadow ${tokenName}: ${raw}`);
  }
  parts.push(trimmed.slice(start));

  const layers = [];
  for (const rawLayer of parts) {
    const layer = rawLayer.trim();
    if (!layer) {
      throw new Error(`Empty shadow layer in ${tokenName}: ${raw}`);
    }
    if (layer.split(/\s+/).includes('inset')) {
      continue;
    }

    const rgbIdx = layer.search(/\brgba?\(/i);
    const hexIdx = layer.indexOf('#');
    let colorIdx = -1;
    if (rgbIdx !== -1 && (hexIdx === -1 || rgbIdx < hexIdx)) {
      colorIdx = rgbIdx;
    } else if (hexIdx !== -1) {
      colorIdx = hexIdx;
    }
    if (colorIdx === -1) {
      throw new Error(
        `Missing color in outer shadow layer of ${tokenName}: ${layer}`
      );
    }

    const lengthsText = layer.slice(0, colorIdx).trim();
    const colorText = layer.slice(colorIdx).trim();
    const color = parseShadowColor(colorText, tokenName);
    if (!color) {
      throw new Error(
        `Unparseable shadow color "${colorText}" in ${tokenName}: ${layer}`
      );
    }

    const lengthTokens = lengthsText ? lengthsText.split(/\s+/) : [];
    if (lengthTokens.length < 2 || lengthTokens.length > 4) {
      throw new Error(
        `Expected 2-4 lengths in shadow layer of ${tokenName}, got ${lengthTokens.length}: ${layer}`
      );
    }
    const lengths = lengthTokens.map(tok =>
      parseShadowLengthPx(tok, tokenName)
    );
    const blurRadius = lengths[2] ?? 0;
    if (blurRadius < 0) {
      throw new Error(
        `Negative blur radius ${blurRadius} in shadow ${tokenName}: ${layer}`
      );
    }
    layers.push({
      offset_x: lengths[0],
      offset_y: lengths[1],
      blur_radius: blurRadius,
      spread_radius: lengths[3] ?? 0,
      rExpr: color.rExpr,
      gExpr: color.gExpr,
      bExpr: color.bExpr,
      alphaExpr: color.alphaExpr,
    });
  }

  return layers;
}

export function formatShadowLayer(l, tokenName = 'shadow') {
  return `ShadowLayer { offset_x: ${formatF32(l.offset_x, tokenName)}, offset_y: ${formatF32(l.offset_y, tokenName)}, blur_radius: ${formatF32(l.blur_radius, tokenName)}, spread_radius: ${formatF32(l.spread_radius, tokenName)}, r: ${l.rExpr}, g: ${l.gExpr}, b: ${l.bExpr}, a: ${l.alphaExpr} }`;
}

function buildThemeSection(mergedMap) {
  const colors = [];
  const shadows = [];

  const sortedNames = [...mergedMap.keys()].sort(cmpCodeUnit);
  for (const name of sortedNames) {
    const raw = mergedMap.get(name);
    if (/shadow/i.test(name) && !parseColor(raw)) {
      shadows.push([name, parseShadowLayers(raw, name)]);
      continue;
    }

    const color = resolveColorVar(mergedMap, name);
    if (color) {
      colors.push([name, color]);
    }
  }

  return { colors, shadows };
}

function generateTokensRs(nodeModulesDir) {
  const themePkg = JSON.parse(
    fs.readFileSync(
      path.join(nodeModulesDir, '@toeverything/theme/package.json'),
      'utf8'
    )
  );
  const cssText = fs.readFileSync(
    path.join(nodeModulesDir, '@toeverything/theme/dist/style.css'),
    'utf8'
  );
  const { root, light, dark } = parseCssCustomProperties(cssText);

  const lightMerged = new Map([...root, ...light]);
  const darkMerged = new Map([...root, ...dark]);

  const lightData = buildThemeSection(lightMerged);
  const darkData = buildThemeSection(darkMerged);

  const pickColor = (map, key) => {
    const c = resolveColorVar(map, key);
    if (!c) {
      throw new Error(`Required color token missing or unparseable: ${key}`);
    }
    return c;
  };

  const renderColorSlice = entries =>
    entries
      .map(([k, c]) => `    (${rustStr(k)}, ${formatRgba(c)}),`)
      .join('\n');

  const renderShadowSlice = entries =>
    entries
      .map(([k, layers]) => {
        if (layers.length === 0) {
          return `    (${rustStr(k)}, &[]),`;
        }
        const items = layers
          .map(layer => `        ${formatShadowLayer(layer, k)},`)
          .join('\n');
        return `    (${rustStr(k)}, &[\n${items}\n    ]),`;
      })
      .join('\n');

  const renderThemeConst = (
    constName,
    map,
    data
  ) => `pub const ${constName}: ThemeTokens = ThemeTokens {
    brand: ${formatRgba(pickColor(map, '--affine-brand-color'))},
    primary: ${formatRgba(pickColor(map, '--affine-primary-color'))},
    secondary: ${formatRgba(pickColor(map, '--affine-secondary-color'))},
    text_primary: ${formatRgba(pickColor(map, '--affine-text-primary-color'))},
    text_secondary: ${formatRgba(pickColor(map, '--affine-text-secondary-color'))},
    text_emphasis: ${formatRgba(pickColor(map, '--affine-text-emphasis-color'))},
    text_disable: ${formatRgba(pickColor(map, '--affine-text-disable-color'))},
    background_primary: ${formatRgba(pickColor(map, '--affine-background-primary-color'))},
    background_secondary: ${formatRgba(pickColor(map, '--affine-background-secondary-color'))},
    background_tertiary: ${formatRgba(pickColor(map, '--affine-background-tertiary-color'))},
    background_code_block: ${formatRgba(pickColor(map, '--affine-background-code-block'))},
    background_modal: ${formatRgba(pickColor(map, '--affine-background-modal-color'))},
    background_overlay_panel: ${formatRgba(pickColor(map, '--affine-background-overlay-panel-color'))},
    border: ${formatRgba(pickColor(map, '--affine-border-color'))},
    divider: ${formatRgba(pickColor(map, '--affine-divider-color'))},
    quote: ${formatRgba(pickColor(map, '--affine-quote-color'))},
    link: ${formatRgba(pickColor(map, '--affine-link-color'))},
    icon: ${formatRgba(pickColor(map, '--affine-icon-color'))},
    icon_secondary: ${formatRgba(pickColor(map, '--affine-icon-secondary'))},
    placeholder: ${formatRgba(pickColor(map, '--affine-placeholder-color'))},
    hover: ${formatRgba(pickColor(map, '--affine-hover-color'))},
    edgeless_grid: ${formatRgba(pickColor(map, '--affine-edgeless-grid-color'))},
    colors: &[
${renderColorSlice(data.colors)}
    ],
    shadows: &[
${renderShadowSlice(data.shadows)}
    ],
};`;

  const lineHeightRaw = requireVar(root, '--affine-line-height');
  const basePx = requirePx(root, '--affine-font-base');
  const lineHeightCalcMatch = lineHeightRaw.match(
    /^calc\(\s*1em\s*\+\s*(\d+(?:\.\d+)?)px\s*\)$/i
  );
  const resolvedLineHeightPx = lineHeightCalcMatch
    ? basePx + Number(lineHeightCalcMatch[1])
    : parsePxStrict(lineHeightRaw, '--affine-line-height');

  return `// @generated by packages/ui/tokens/extract-tokens.mjs
// Source: @toeverything/theme@${themePkg.version} (dist/style.css)
// Do not edit manually; regenerate with extract-tokens.mjs.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 24)
            | ((self.g as u32) << 16)
            | ((self.b as u32) << 8)
            | (self.a as u32)
    }

    pub fn to_f32(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowLayer {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur_radius: f32,
    pub spread_radius: f32,
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy)]
pub struct TypographyTokens {
    pub font_family: &'static str,
    pub font_mono_family: &'static str,
    pub font_sans_family: &'static str,
    pub font_code_family: &'static str,
    pub font_base_px: f32,
    pub font_sm_px: f32,
    pub font_xs_px: f32,
    pub font_h1_px: f32,
    pub font_h2_px: f32,
    pub font_h3_px: f32,
    pub font_h4_px: f32,
    pub font_h5_px: f32,
    pub font_h6_px: f32,
    pub line_height_base_px: f32,
    pub editor_width_px: f32,
    pub paragraph_space_px: f32,
}

pub const TYPOGRAPHY: TypographyTokens = TypographyTokens {
    font_family: ${rustStr(requireVar(root, '--affine-font-family'))},
    font_mono_family: ${rustStr(requireVar(root, '--affine-font-mono-family'))},
    font_sans_family: ${rustStr(requireVar(root, '--affine-font-sans-family'))},
    font_code_family: ${rustStr(requireVar(root, '--affine-font-code-family'))},
    font_base_px: ${formatF32(basePx)},
    font_sm_px: ${formatF32(requirePx(root, '--affine-font-sm'))},
    font_xs_px: ${formatF32(requirePx(root, '--affine-font-xs'))},
    font_h1_px: ${formatF32(requirePx(root, '--affine-font-h-1'))},
    font_h2_px: ${formatF32(requirePx(root, '--affine-font-h-2'))},
    font_h3_px: ${formatF32(requirePx(root, '--affine-font-h-3'))},
    font_h4_px: ${formatF32(requirePx(root, '--affine-font-h-4'))},
    font_h5_px: ${formatF32(requirePx(root, '--affine-font-h-5'))},
    font_h6_px: ${formatF32(requirePx(root, '--affine-font-h-6'))},
    line_height_base_px: ${formatF32(resolvedLineHeightPx)},
    editor_width_px: ${formatF32(requirePx(root, '--affine-editor-width'))},
    paragraph_space_px: ${formatF32(requirePx(root, '--affine-paragraph-space'))},
};

#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub brand: Rgba,
    pub primary: Rgba,
    pub secondary: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_emphasis: Rgba,
    pub text_disable: Rgba,
    pub background_primary: Rgba,
    pub background_secondary: Rgba,
    pub background_tertiary: Rgba,
    pub background_code_block: Rgba,
    pub background_modal: Rgba,
    pub background_overlay_panel: Rgba,
    pub border: Rgba,
    pub divider: Rgba,
    pub quote: Rgba,
    pub link: Rgba,
    pub icon: Rgba,
    pub icon_secondary: Rgba,
    pub placeholder: Rgba,
    pub hover: Rgba,
    pub edgeless_grid: Rgba,
    pub colors: &'static [(&'static str, Rgba)],
    pub shadows: &'static [(&'static str, &'static [ShadowLayer])],
}

impl ThemeTokens {
    pub fn color(&self, css_var: &str) -> Option<Rgba> {
        self.colors
            .binary_search_by_key(&css_var, |(name, _)| *name)
            .ok()
            .map(|idx| self.colors[idx].1)
    }

    pub fn shadow(&self, css_var: &str) -> Option<&'static [ShadowLayer]> {
        self.shadows
            .binary_search_by_key(&css_var, |(name, _)| *name)
            .ok()
            .map(|idx| self.shadows[idx].1)
    }
}

${renderThemeConst('LIGHT_THEME', lightMerged, lightData)}

${renderThemeConst('DARK_THEME', darkMerged, darkData)}

pub const fn theme(mode: ThemeMode) -> &'static ThemeTokens {
    match mode {
        ThemeMode::Light => &LIGHT_THEME,
        ThemeMode::Dark => &DARK_THEME,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_strictly_sorted<T>(slice: &[(&str, T)], label: &str) {
        for pair in slice.windows(2) {
            assert!(
                pair[0].0 < pair[1].0,
                "{label} is not strictly sorted in Rust Ord: {:?} >= {:?}",
                pair[0].0,
                pair[1].0
            );
        }
    }

    #[test]
    fn token_tables_are_sorted_and_round_trip() {
        assert_strictly_sorted(LIGHT_THEME.colors, "LIGHT_THEME.colors");
        assert_strictly_sorted(DARK_THEME.colors, "DARK_THEME.colors");
        assert_strictly_sorted(LIGHT_THEME.shadows, "LIGHT_THEME.shadows");
        assert_strictly_sorted(DARK_THEME.shadows, "DARK_THEME.shadows");

        for &(k, v) in LIGHT_THEME.colors {
            assert_eq!(LIGHT_THEME.color(k), Some(v), "LIGHT_THEME.color({k})");
        }
        for &(k, v) in DARK_THEME.colors {
            assert_eq!(DARK_THEME.color(k), Some(v), "DARK_THEME.color({k})");
        }
        for &(k, v) in LIGHT_THEME.shadows {
            assert_eq!(LIGHT_THEME.shadow(k), Some(v), "LIGHT_THEME.shadow({k})");
        }
        for &(k, v) in DARK_THEME.shadows {
            assert_eq!(DARK_THEME.shadow(k), Some(v), "DARK_THEME.shadow({k})");
        }
    }

    #[test]
    fn screen_font_stack_not_overwritten_by_print_media_rule() {
        assert!(
            TYPOGRAPHY.font_family.contains("apple-system"),
            "expected screen font stack to retain apple-system, got: {}",
            TYPOGRAPHY.font_family
        );
        assert!(
            TYPOGRAPHY.font_family.contains("BlinkMacSystemFont"),
            "expected screen font stack to retain BlinkMacSystemFont, got: {}",
            TYPOGRAPHY.font_family
        );
    }
}
`;
}

function parseSvgAttributes(tagText) {
  const attrs = {};
  for (const m of tagText.matchAll(
    /([a-zA-Z_:][-a-zA-Z0-9_:.]*)\s*=\s*(?:"([^"]*)"|'([^']*)')/g
  )) {
    attrs[m[1]] = m[2] ?? m[3] ?? '';
  }
  return attrs;
}

function quantizePathData(data) {
  const command = /[MmZzLlHhVvCcSsQqTtAa]/y;
  const separator = /[\t\n\r ,]+/y;
  const number = /[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?/iy;
  let arcArgument = -1;
  let previousNumber = '';
  let previousChanged = false;
  let result = '';
  for (let offset = 0; offset < data.length;) {
    command.lastIndex = separator.lastIndex = number.lastIndex = offset;
    const commandToken = command.exec(data)?.[0];
    const boundary = commandToken ?? separator.exec(data)?.[0];
    if (boundary) {
      if (commandToken) arcArgument = /a/i.test(commandToken) ? 0 : -1;
      previousNumber = '';
      previousChanged = false;
      result += boundary;
      offset += boundary.length;
      continue;
    }

    // Each arc flag is one digit. The flags and the next coordinate can touch.
    if (arcArgument === 3 || arcArgument === 4) {
      const flag = data[offset];
      if (flag !== '0' && flag !== '1')
        throw new Error(`Invalid SVG arc flag in ${data}`);
      result += flag;
      arcArgument += 1;
      previousNumber = '';
      previousChanged = false;
      offset += 1;
      continue;
    }

    const token = number.exec(data)?.[0];
    if (!token) throw new Error(`Invalid SVG path number in ${data}`);
    const [mantissa, exponent = '0'] = token.split(/e/i);
    const decimalPlaces =
      (mantissa.split('.')[1]?.length ?? 0) - Number(exponent);
    let rounded = token;
    if (Object.is(Number(token), -0)) {
      rounded = '0';
    } else if (decimalPlaces > 2) {
      const cents = Math.round(
        Math.abs(Number(`${mantissa}e${Number(exponent) + 2}`))
      );
      const sign = cents > 0 && /^[+-]/.test(token) ? token[0] : '';
      rounded = sign + String(cents / 100).replace(/^0\./, '.');
    }

    // Keep adjacent coordinates separate if rounding removes a sign or decimal point.
    if (
      previousNumber &&
      (previousChanged || rounded !== token) &&
      (/^\d/.test(rounded) ||
        (rounded.startsWith('.') && !/[.e]/i.test(previousNumber)))
    ) {
      result += ' ';
    }
    result += rounded;
    previousNumber = rounded;
    previousChanged = rounded !== token;
    offset = number.lastIndex;
    if (arcArgument >= 0) arcArgument = (arcArgument + 1) % 7;
  }
  return result;
}

// The Web draws built-in SVGs with `Path2D`, so every shape becomes a `<path>`. A transform must
// be a translation: the only other transforms in the sources skew by under 0.001.
function shapePathData(tag, attrs) {
  const n = name => Number(attrs[name] ?? 0);
  const [a, b, c, d, e, f] = (
    attrs.transform?.match(/-?[\d.]+(?:e-?\d+)?/g) ?? []
  ).map(Number);
  const matrix = attrs.transform?.startsWith('matrix(');
  if (
    attrs.transform &&
    !(matrix
      ? Math.max(Math.abs(a - 1), Math.abs(b), Math.abs(c), Math.abs(d - 1)) <
        1e-3
      : /^translate\(/.test(attrs.transform))
  ) {
    throw new Error(`Unsupported shape transform: ${attrs.transform}`);
  }
  const [dx, dy] = matrix ? [e, f] : [a ?? 0, b ?? 0];
  const num = value => String(Math.round(value * 100) / 100);
  if (tag === 'circle') {
    const [x, y, r] = [n('cx') + dx, n('cy') + dy, n('r')];
    return `M${num(x - r)} ${num(y)}A${num(r)} ${num(r)} 0 1 0 ${num(x + r)} ${num(y)}A${num(r)} ${num(r)} 0 1 0 ${num(x - r)} ${num(y)}Z`;
  }
  const [x, y, w, h] = [n('x') + dx, n('y') + dy, n('width'), n('height')];
  const r = Math.min(n('rx') || n('ry'), w / 2, h / 2);
  if (!r) return `M${num(x)} ${num(y)}H${num(x + w)}V${num(y + h)}H${num(x)}Z`;
  const arc = (ex, ey) => `A${num(r)} ${num(r)} 0 0 1 ${num(ex)} ${num(ey)}`;
  return (
    `M${num(x + r)} ${num(y)}H${num(x + w - r)}${arc(x + w, y + r)}V${num(y + h - r)}` +
    `${arc(x + w - r, y + h)}H${num(x + r)}${arc(x, y + h - r)}V${num(y + r)}${arc(x + r, y)}Z`
  );
}

// Turns each `<rect>` and `<circle>` into a `<path>` and moves `<defs>` before its first use.
function flattenSvgShapes(svg) {
  const defs = svg.match(/<defs>[\s\S]*?<\/defs>/)?.[0] ?? '';
  return svg
    .replace(defs, '')
    .replace(/(<svg\b[^>]*>)/, `$1${defs}`)
    .replace(
      /<(rect|circle)\b((?:[^"'>]|"[^"]*")*?)\s*\/>/g,
      (_, tag, body) => {
        const attrs = Object.fromEntries(
          [...body.matchAll(/([\w:-]+)="([^"]*)"/g)].map(m => [m[1], m[2]])
        );
        const rest = Object.entries(attrs)
          .filter(
            ([name]) =>
              ![
                'x',
                'y',
                'width',
                'height',
                'rx',
                'ry',
                'cx',
                'cy',
                'r',
                'transform',
              ].includes(name)
          )
          .map(([name, value]) => ` ${name}="${value}"`)
          .join('');
        return `<path d="${shapePathData(tag, attrs)}"${rest}/>`;
      }
    );
}

function buildMonochromeIconSvg(viewBox, paths, compact) {
  let svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${viewBox}"${compact ? '' : ' fill="none"'}>`;
  for (const p of paths) {
    svg += p.rect
      ? `<path d="${shapePathData('rect', Object.fromEntries(p.rect))}"`
      : `<path d="${quantizePathData(p.d)}"`;
    const attr = (name, value) => {
      if (value) {
        svg += ` ${name}="${value}"`;
      }
    };
    const fill = p.fill === '' || p.fill === 'currentColor' ? '#000' : p.fill;
    attr('fill', compact && fill === '#000' ? '' : fill);
    attr('fill-rule', compact && p.fill_rule === 'nonzero' ? '' : p.fill_rule);
    attr('clip-rule', compact ? '' : p.clip_rule);
    attr('opacity', p.opacity);
    attr('fill-opacity', p.fill_opacity);
    attr('stroke', p.stroke === 'currentColor' ? '#000' : p.stroke);
    attr('stroke-linecap', p.stroke_linecap);
    attr('stroke-linejoin', p.stroke_linejoin);
    if (p.stroke_width > 0) {
      svg += ` stroke-width="${p.stroke_width}"`;
    }
    svg += '/>';
  }
  svg += '</svg>';
  return svg;
}

function compactSvg(svg) {
  return flattenSvgShapes(
    svg
      .replace(
        /<(?:!--[\s\S]*?--|!\[CDATA\[[\s\S]*?\]\]|(?:[^"'<>]|"[^"]*"|'[^']*')+)>/g,
        tag =>
          /^<path\s/.test(tag)
            ? tag.replace(
                /([\w:.-]+)(\s*=\s*)(["'])(.*?)\3/gs,
                (attribute, name, equals, quote, value) =>
                  name === 'd'
                    ? `${name}${equals}${quote}${quantizePathData(value)}${quote}`
                    : attribute
              )
            : tag
      )
      .replace(/\s+/g, ' ')
      .replace(/> </g, '><')
      .replace(/ (\/?>)/g, '$1')
  );
}

function roundedRectPath(x, y, w, h, r) {
  return shapePathData('rect', {
    x: String(x),
    y: String(y),
    width: String(w),
    height: String(h),
    ...(r > 0 ? { rx: String(r) } : {}),
  });
}

function topRoundedRectPath(x, y, w, h, r) {
  const num = value => String(Math.round(value * 100) / 100);
  const arc = (ex, ey) => `A${num(r)} ${num(r)} 0 0 1 ${num(ex)} ${num(ey)}`;
  return `M${num(x)} ${num(y + r)}${arc(x + r, y)}H${num(x + w - r)}${arc(x + w, y + r)}V${num(y + h)}H${num(x)}Z`;
}

function twoShadowRings(kind, geom, stroke, rings) {
  return rings
    .map(([inset, width, opacity, dy = 0]) => {
      if (kind === 'drop-rect') {
        const x = geom.x + inset;
        const y = geom.y + dy;
        const w = geom.w - inset * 2;
        const h = geom.h;
        const r = Math.max(0, (geom.r ?? 0) - inset);
        const d = roundedRectPath(x, y, w, h, r);
        return `<path d="${d}" fill="${stroke}" fill-opacity="${opacity}"/>`;
      }
      const expand = inset + width / 2;
      const x = geom.x - expand;
      const y = geom.y - expand + dy;
      const w = geom.w + expand * 2;
      const h = geom.h + expand * 2;
      const r = geom.r ? geom.r + expand : 0;
      const d =
        kind === 'top-rounded'
          ? topRoundedRectPath(x, y, w, h, r)
          : roundedRectPath(x, y, w, h, r);
      return `<path d="${d}" stroke="${stroke}" stroke-opacity="${opacity}" stroke-width="${width}"/>`;
    })
    .join('');
}

const LINKED_DOC_LARGE_BANNERS = [
  {
    rustConst: 'LINKED_DOC_LIGHT_PAGE_EMPTY_LARGE_BANNER',
    exportName: 'LightLinkedPageEmptyLargeBanner',
    shadows: [
      {
        kind: 'rect',
        geom: { x: 36, y: 26, w: 268, h: 300, r: 0 },
        stroke: '#424149',
        rings: [
          [0, 3, '0.035'],
          [3, 5, '0.018'],
        ],
      },
    ],
  },
  {
    rustConst: 'LINKED_DOC_DARK_PAGE_EMPTY_LARGE_BANNER',
    exportName: 'DarkLinkedPageEmptyLargeBanner',
    shadows: [
      {
        kind: 'rect',
        geom: { x: 36, y: 26, w: 268, h: 300, r: 0 },
        stroke: '#000',
        rings: [
          [0, 4, '0.16'],
          [4, 6, '0.08'],
        ],
      },
    ],
  },
  {
    rustConst: 'LINKED_DOC_LIGHT_PAGE_DELETED_LARGE_BANNER',
    exportName: 'LightLinkedPageDeletedLargeBanner',
    shadows: [
      {
        kind: 'rect',
        geom: { x: 41, y: 61, w: 124, h: 154, r: 0 },
        stroke: '#424149',
        rings: [
          [0, 3, '0.05'],
          [3, 4, '0.02'],
        ],
      },
    ],
  },
  {
    rustConst: 'LINKED_DOC_DARK_PAGE_DELETED_LARGE_BANNER',
    exportName: 'DarkLinkedPageDeletedLargeBanner',
    shadows: [
      {
        kind: 'rect',
        geom: { x: 41, y: 61, w: 124, h: 154, r: 0 },
        stroke: '#424149',
        rings: [
          [0, 3, '0.05'],
          [3, 5, '0.025'],
        ],
      },
    ],
  },
  {
    rustConst: 'LINKED_DOC_LIGHT_EDGELESS_EMPTY_LARGE_BANNER',
    exportName: 'LightLinkedEdgelessEmptyLargeBanner',
    shadows: [
      {
        kind: 'drop-rect',
        geom: { x: 32, y: 19.38, w: 119, h: 78, r: 8 },
        stroke: '#424149',
        rings: [
          [2, 0, '0.075', 4],
          [0.5, 0, '0.055', 9],
        ],
      },
      {
        kind: 'drop-rect',
        geom: { x: 189, y: 102.38, w: 119, h: 54, r: 8 },
        stroke: '#424149',
        rings: [
          [2, 0, '0.075', 4],
          [0.5, 0, '0.055', 9],
        ],
      },
    ],
  },
  {
    rustConst: 'LINKED_DOC_DARK_EDGELESS_EMPTY_LARGE_BANNER',
    exportName: 'DarkLinkedEdgelessEmptyLargeBanner',
    shadows: [],
  },
  {
    rustConst: 'LINKED_DOC_LIGHT_EDGELESS_DELETED_LARGE_BANNER',
    exportName: 'LightLinkedEdgelessDeletedLargeBanner',
    shadows: [
      {
        kind: 'top-rounded',
        geom: { x: 30, y: 67, w: 149, h: 103, r: 4 },
        stroke: '#424149',
        rings: [
          [0, 1.5, '0.06'],
          [1.5, 2, '0.025'],
        ],
      },
    ],
  },
  {
    rustConst: 'LINKED_DOC_DARK_EDGELESS_DELETED_LARGE_BANNER',
    exportName: 'DarkLinkedEdgelessDeletedLargeBanner',
    shadows: [
      {
        kind: 'top-rounded',
        geom: { x: 30, y: 67, w: 149, h: 103, r: 4 },
        stroke: '#000',
        rings: [
          [0, 1.5, '0.11'],
          [1.5, 2, '0.045'],
        ],
      },
    ],
  },
];

function stripFiltersAndInjectShadowRings(svg, shadows) {
  let out = svg
    .replace(/<filter\b[\s\S]*?<\/filter>/g, '')
    .replace(/\s+shape-rendering="crispEdges"/g, '')
    .replace(/<defs>\s*<\/defs>/g, '');
  let shadowIdx = 0;
  out = out.replace(
    /<g\s+filter="url\(#[^"]+\)"[^>]*>([\s\S]*?)<\/g>/g,
    (_, inner) => {
      const spec = shadows[shadowIdx++];
      const rings = spec
        ? twoShadowRings(spec.kind, spec.geom, spec.stroke, spec.rings)
        : '';
      return `${rings}${inner}`;
    }
  );
  if (shadowIdx !== shadows.length) {
    throw new Error(
      `Expected ${shadows.length} filtered groups, replaced ${shadowIdx}`
    );
  }
  return compactSvg(out);
}

function generateLinkedDocLargeBanners() {
  const source = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../../blocksuite/affine/blocks/embed-doc/src/embed-linked-doc-block/styles.ts'
    ),
    'utf8'
  );
  const consts = LINKED_DOC_LARGE_BANNERS.map(
    ({ rustConst, exportName, shadows }) => {
      const template = source.split(`export const ${exportName} = html`)[1];
      const svg = template?.match(/<svg\b[\s\S]*?<\/svg>/)?.[0];
      if (!svg)
        throw new Error(`Missing linked doc large banner ${exportName}`);
      const pure = stripFiltersAndInjectShadowRings(svg, shadows);
      return `#[rustfmt::skip]\npub const ${rustConst}: &str = ${rustStr(pure)};`;
    }
  ).join('\n');
  return `${consts}

/// Returns the pure-path vertical linked-doc banner SVG for the given theme, mode, and state.
pub const fn linked_doc_large_banner(dark: bool, edgeless: bool, deleted: bool) -> &'static str {
    match (dark, edgeless, deleted) {
        (false, false, false) => LINKED_DOC_LIGHT_PAGE_EMPTY_LARGE_BANNER,
        (true, false, false) => LINKED_DOC_DARK_PAGE_EMPTY_LARGE_BANNER,
        (false, false, true) => LINKED_DOC_LIGHT_PAGE_DELETED_LARGE_BANNER,
        (true, false, true) => LINKED_DOC_DARK_PAGE_DELETED_LARGE_BANNER,
        (false, true, false) => LINKED_DOC_LIGHT_EDGELESS_EMPTY_LARGE_BANNER,
        (true, true, false) => LINKED_DOC_DARK_EDGELESS_EMPTY_LARGE_BANNER,
        (false, true, true) => LINKED_DOC_LIGHT_EDGELESS_DELETED_LARGE_BANNER,
        (true, true, true) => LINKED_DOC_DARK_EDGELESS_DELETED_LARGE_BANNER,
    }
}`;
}

function generateCardStyleThumbnails() {
  const source = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../../blocksuite/affine/components/src/icons/text.ts'
    ),
    'utf8'
  );
  return ['Light', 'Dark']
    .flatMap(theme =>
      ['Horizontal', 'List', 'Vertical', 'Cube'].map(style => {
        const name = `EmbedCard${theme}${style}Icon`;
        const template = source.split(`export const ${name} = html`)[1];
        const svg = template?.match(/<svg\b[\s\S]*?<\/svg>/)?.[0];
        if (!svg) throw new Error(`Missing card style thumbnail ${name}`);
        return `pub const EMBED_CARD_${theme.toUpperCase()}_${style.toUpperCase()}: &str = ${rustStr(compactSvg(svg))};`;
      })
    )
    .join('\n');
}

function readIconPackage(nodeModulesDir) {
  const iconsPkg = JSON.parse(
    fs.readFileSync(
      path.join(nodeModulesDir, '@blocksuite/icons/package.json'),
      'utf8'
    )
  );
  const litMjs = fs.readFileSync(
    path.join(nodeModulesDir, '@blocksuite/icons/dist/lit.mjs'),
    'utf8'
  );

  const exportBlockMatch = litMjs.match(/export\s*\{([\s\S]*?)\};/);
  if (!exportBlockMatch) {
    throw new Error(
      'Could not locate export block in @blocksuite/icons/dist/lit.mjs'
    );
  }
  const exportToLocal = new Map();
  for (const m of exportBlockMatch[1].matchAll(/(\w+)\s+as\s+(\w+)/g)) {
    exportToLocal.set(m[2], m[1]);
  }

  const localToSvg = new Map();
  for (const m of litMjs.matchAll(
    /const\s+(\w+)\s*=\s*\([^)]*\)\s*=>\s*html`([\s\S]*?)`;/g
  )) {
    localToSvg.set(m[1], m[2]);
  }

  const templates = new Map(
    [...exportToLocal].map(([name, local]) => [name, localToSvg.get(local)])
  );
  return { version: iconsPkg.version, templates };
}

function staticIconSvg(templates, name) {
  const svg = templates.get(name)?.match(/<svg\b([^>]*)>([\s\S]*?)<\/svg>/);
  if (!svg || svg[2].includes('${')) {
    throw new Error(`Invalid static SVG template: ${name}`);
  }
  const { viewBox, fill } = parseSvgAttributes(svg[1]);
  if (!viewBox || !fill) throw new Error(`Missing viewBox or fill in ${name}`);
  return compactSvg(
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${viewBox}" fill="${fill}">${svg[2]}</svg>`
  );
}

function generateBrandIconsRs({ version, templates }) {
  const source = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../frontend/core/src/desktop/dialogs/setting/general-setting/about/icons.tsx'
    ),
    'utf8'
  );
  const definitions = [
    ['X', 'TwitterIcon', templates.get('TwitterIcon')],
    ['DISCORD', 'DiscordIcon', source.split('export const DiscordIcon =')[1]],
    [
      'YOUTUBE',
      'YouTubeIcon',
      source.split('export const YouTubeIcon =')[1],
      true,
    ],
    [
      'REDDIT',
      'RedditIcon',
      source.split('export const RedditIcon =')[1],
      true,
    ],
  ].map(([constant, name, template, hasCutout]) => {
    const svg = template?.match(/<svg\b([^>]*)>([\s\S]*?)<\/svg>/);
    const viewBox = svg && parseSvgAttributes(svg[1]).viewBox;
    const paths =
      svg &&
      [...svg[2].matchAll(/<path\b([^>]*)>/g)].map(match =>
        parseSvgAttributes(match[1])
      );
    if (
      !viewBox ||
      paths.length !== (hasCutout ? 2 : 1) ||
      paths.some(path => !path.d) ||
      (hasCutout && paths[1].fill !== 'white')
    ) {
      throw new Error(`Unexpected brand SVG structure: ${name}`);
    }
    // The white foreground paths become cutouts in the alpha mask.
    const rules = hasCutout ? ' fill-rule="evenodd" clip-rule="evenodd"' : '';
    const geometry = paths.map(path => path.d).join('');
    const mask = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${viewBox}" fill="none"><path${rules} d="${geometry}" fill="#000"/></svg>`;
    return `pub const ${constant}: IconDef = IconDef {
    name: ${rustStr(name)},
    svg: ${rustStr(compactSvg(mask))},
};`;
  });

  return `// @generated by packages/ui/tokens/extract-tokens.mjs
// Sources: @blocksuite/icons@${version} and the desktop About page.
// Do not edit manually. Run extract-tokens.mjs to regenerate this file.

//! Monochrome masks for the desktop About page.

use crate::icons::IconDef;

${definitions.join('\n\n')}
`;
}

function generateFileIconsRs({ version, templates }) {
  const source = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../../blocksuite/affine/components/src/icons/file-icons.ts'
    ),
    'utf8'
  );
  const iconMap = source.match(
    /const iconMap = new Map\(\[([\s\S]*?)\]\);/
  )?.[1];
  if (!iconMap) throw new Error('Missing attachment file icon map');

  const icons = iconMap
    .trim()
    .split('\n')
    .map(line => {
      const mapping = line
        .trim()
        .match(/^\['([a-z0-9]+)', (FileIcon\w+Icon)\],$/);
      if (!mapping)
        throw new Error(`Invalid attachment file icon entry: ${line}`);
      const [, ext, exportName] = mapping;
      return {
        ext,
        name: `FILE_ICON_${ext.toUpperCase()}`,
        svg: staticIconSvg(templates, exportName),
      };
    })
    .sort((a, b) => cmpCodeUnit(a.ext, b.ext));

  // Most icons share the paper background and folded corner.
  const paperPrefix = icons[0].svg.match(
    /^<svg [^>]*>(?:<path [^>]*\/>){2}/
  )?.[0];
  const paperMacro = paperPrefix
    ? `
macro_rules! file_icon_with_paper {
    ($body:literal) => {
        concat!(${rustStr(paperPrefix)}, $body)
    };
}
`
    : '';
  const constDefs = icons
    .map(({ name, svg }) => {
      const value =
        paperPrefix && svg.startsWith(paperPrefix)
          ? `file_icon_with_paper!(${rustStr(svg.slice(paperPrefix.length))})`
          : rustStr(svg);
      return `#[rustfmt::skip]\npub const ${name}: &str = ${value};`;
    })
    .join('\n');
  const entries = icons
    .map(({ ext, name }) => `    (${rustStr(ext)}, ${name}),`)
    .join('\n');

  return `// @generated by packages/ui/tokens/extract-tokens.mjs
// Source: @blocksuite/icons@${version} and the upstream attachment file icon map.
// Do not edit manually. Run extract-tokens.mjs to regenerate this file.

//! Multicolor file icons and extension lookup.
//!
//! Use \`SvgRenderer::render_single_frame\` and a \`PolychromeSprite\` for these SVGs.
//! Pass the rendered image to \`ui::img(ImageSource::Render(...))\` or \`Prim::Image\`.
//! \`paint_svg\` only keeps the alpha mask and discards these icons' colors.
${paperMacro}
${constDefs}

const FILE_ICONS: &[(&str, &str)] = &[
${entries}
];

/// Looks up an extension without regard to ASCII case or leading dots.
/// Returns the generic file icon for unknown extensions.
pub fn file_icon_svg(ext: &str) -> &'static str {
    let ext = ext.trim_start_matches('.');
    FILE_ICONS
        .iter()
        .find_map(|&(key, svg)| key.eq_ignore_ascii_case(ext).then_some(svg))
        .unwrap_or(FILE_ICON_NONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_covers_every_extension_and_falls_back_for_unknown_extensions() {
        assert_eq!(FILE_ICONS.len(), 43);
        assert!(FILE_ICONS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for &(ext, svg) in FILE_ICONS {
            assert_eq!(file_icon_svg(ext), svg, "{ext}");
            assert_eq!(file_icon_svg(&ext.to_ascii_uppercase()), svg, "{ext}");
            assert_eq!(file_icon_svg(&format!(".{ext}")), svg, "{ext}");
        }
        assert_eq!(file_icon_svg(".PdF"), FILE_ICON_PDF);
        for ext in ["", ".", "..", "unknown", "report.pdf"] {
            assert_eq!(file_icon_svg(ext), FILE_ICON_NONE, "{ext}");
        }
    }

    #[test]
    fn pdf_icon_keeps_its_badge_and_paper_colors() {
        let svg = file_icon_svg("pdf");
        assert!(!svg.contains("<rect "));
        for color in ["#ED3F3F", "#fff", "#CDCDCD"] {
            assert!(svg.contains(color), "{color}");
        }
    }
}
`;
}

function generateIconsRs(nodeModulesDir, { version, templates }) {
  const panel = JSON.parse(
    fs.readFileSync(
      path.join(nodeModulesDir, '@blocksuite/icons/dist/keywords/en.json'),
      'utf8'
    )
  )['Emoji Panel'];
  const panelNames = new Set(panel.map(({ name }) => `${name}Icon`));
  const definitions = [
    ...CORE_ICONS,
    ...panel.map(({ name }) => [null, `${name}Icon`]),
  ];
  const keyboardSource = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../../blocksuite/affine/widgets/keyboard-toolbar/src/icons.ts'
    ),
    'utf8'
  );
  const settingsSource = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../frontend/core/src/desktop/dialogs/setting/general-setting/icons.tsx'
    ),
    'utf8'
  );
  const noteSource = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../../blocksuite/affine/blocks/note/src/components/icons.ts'
    ),
    'utf8'
  );
  const shapeSource = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../../blocksuite/affine/gfx/shape/src/toolbar/icons.ts'
    ),
    'utf8'
  );
  const dragHandleSource = fs.readFileSync(
    path.resolve(
      __dirname,
      '../../frontend/component/src/ui/drag-handle/index.tsx'
    ),
    'utf8'
  );
  const localSources = new Map([
    ['TextColorIcon', keyboardSource],
    ['TextBackgroundDuotoneIcon', keyboardSource],
    ['PaymentIcon', settingsSource],
    ['NoteNoShadowIcon', noteSource],
    ['ScribbledSquareIcon', shapeSource],
    ['ScribbledEllipseIcon', shapeSource],
    ['ScribbledDiamondIcon', shapeSource],
    ['ScribbledTriangleIcon', shapeSource],
    ['ScribbledRoundedRectangleIcon', shapeSource],
    [
      'DragHandleIcon',
      dragHandleSource.replace(
        'export const DragHandle =',
        'export const DragHandleIcon ='
      ),
    ],
  ]);
  const extracted = [];
  for (const [rustConstName, exportName] of definitions) {
    const source = localSources.get(exportName);
    const svgTemplate = source
      ? source
          .split(`export const ${exportName} =`)[1]
          ?.match(/<svg\b[\s\S]*?<\/svg>/)?.[0]
      : templates.get(exportName);
    if (!svgTemplate) {
      throw new Error(`Icon template not found for ${exportName}`);
    }
    const svgTagMatch = svgTemplate.match(/<svg\b([^>]*)>/);
    if (!svgTagMatch) throw new Error(`Missing <svg> in ${exportName}`);
    const svgAttrs = parseSvgAttributes(svgTagMatch[1]);
    const viewBox = svgAttrs.viewBox ?? '0 0 24 24';
    const inheritedFill = svgAttrs.fill ?? 'currentColor';

    const paths = [];
    for (const pm of svgTemplate.matchAll(
      source ? /<(path|rect|circle)\b([^>]*)>/g : /<(path)\b([^>]*)>/g
    )) {
      const attrs = parseSvgAttributes(pm[2]);
      const rect =
        pm[1] === 'rect'
          ? ['x', 'y', 'width', 'height', 'rx', 'ry']
              .filter(name => attrs[name] !== undefined)
              .map(name => [name, attrs[name]])
          : null;
      const circleD =
        pm[1] === 'circle' && Number(attrs.r) > 0
          ? (() => {
              const cx = Number(attrs.cx ?? 0);
              const cy = Number(attrs.cy ?? 0);
              const r = Number(attrs.r);
              return `M${cx - r} ${cy}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0-${2 * r} 0`;
            })()
          : undefined;
      const d = attrs.d ?? circleD;
      if (!d && !rect) continue;
      const strokeWidthNum =
        attrs['stroke-width'] !== undefined ? Number(attrs['stroke-width']) : 0;
      paths.push({
        d,
        rect,
        fill_rule: attrs['fill-rule'] ?? attrs.fillRule ?? 'nonzero',
        clip_rule: attrs['clip-rule'] ?? attrs.clipRule ?? 'nonzero',
        fill:
          source && (rect || attrs.fill?.startsWith('${'))
            ? 'currentColor'
            : (attrs.fill ?? inheritedFill),
        opacity: attrs.opacity ?? '',
        fill_opacity: attrs['fill-opacity'] ?? '',
        stroke: attrs.stroke ?? '',
        stroke_width: Number.isFinite(strokeWidthNum) ? strokeWidthNum : 0,
        stroke_linecap: attrs['stroke-linecap'] ?? '',
        stroke_linejoin: attrs['stroke-linejoin'] ?? '',
      });
    }

    if (paths.length === 0) {
      throw new Error(`No <path d=...> elements found in icon ${exportName}`);
    }

    if (exportName === 'TextColorIcon') {
      // The renderer applies the swatch color to the first layer.
      paths.unshift(paths.pop());
    }

    extracted.push({
      rustConstName,
      exportName,
      viewBox,
      svg: buildMonochromeIconSvg(viewBox, paths, panelNames.has(exportName)),
      paths,
    });
  }

  const core = extracted.filter(item => item.rustConstName);
  const sortedByExport = [...core].sort((a, b) =>
    cmpCodeUnit(a.exportName, b.exportName)
  );

  const constDefs = core
    .map(
      item =>
        `pub const ${item.rustConstName}: IconDef = IconDef { name: ${rustStr(item.exportName)}, svg: ${rustStr(item.svg)} };`
    )
    .join('\n');

  const tableEntries = [];
  for (let index = 0; index < sortedByExport.length; index += 2) {
    const names = sortedByExport
      .slice(index, index + 2)
      .map(item => item.rustConstName);
    tableEntries.push(`    ${names.join(', ')},`);
  }

  const panelEntries = extracted.slice(core.length).map((icon, index) => {
    const keywords = [...new Set(panel[index].keywords)].join('|');
    return `    (IconDef { name: ${rustStr(icon.exportName)}, svg: ${rustStr(icon.svg)} }, ${rustStr(keywords)}),`;
  });

  const layeredIcons = core.filter(({ exportName }) =>
    [
      'FigmaDuotoneIcon',
      'HighLightDuotoneIcon',
      'LoomLogoIcon',
      'LoomLogoDuotoneIcon',
      'TextBackgroundDuotoneIcon',
      'TextColorIcon',
      'YoutubeDuotoneIcon',
    ].includes(exportName)
  );
  const layerEntries = layeredIcons.map(({ exportName, viewBox, paths }) => {
    const layers = paths.map((p, index) => {
      const fill =
        exportName === 'LoomLogoIcon'
          ? '#625df5'
          : p.fill === 'red'
            ? '#ff0000'
            : p.fill === 'black'
              ? '#000000'
              : p.fill;
      const hex = fill.match(/^#([a-fA-F0-9]{3}|[a-fA-F0-9]{6})$/)?.[1];
      const rgb = hex?.length === 3 ? [...hex].map(c => c + c).join('') : hex;
      const usesThemeInk = exportName === 'HighLightDuotoneIcon' && index === 1;
      const paint =
        rgb && !usesThemeInk ? `Some(0x${rgb.toLowerCase()}u32)` : 'None';
      const svg = buildMonochromeIconSvg(
        viewBox,
        [{ ...p, fill: p.fill === 'none' ? 'none' : '#000' }],
        true
      );
      return `        (${rustStr(`${exportName}.layer.${index}`)}, ${rustStr(svg)}, ${paint}),`;
    });
    return `    (${rustStr(exportName)}, &[\n${layers.join('\n')}\n    ]),`;
  });

  return `// @generated by packages/ui/tokens/extract-tokens.mjs
// Source: @blocksuite/icons@${version} (dist/lit.mjs)
// Do not edit manually; regenerate with extract-tokens.mjs.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconDef {
    pub name: &'static str,
    pub svg: &'static str,
}

${constDefs}

/// TemplateColoredIcon from the original icon set.
/// Render this SVG with \`SvgRenderer::render_single_frame\` and a \`PolychromeSprite\`.
pub const TEMPLATE_COLORED: &str = ${rustStr(staticIconSvg(templates, 'TemplateColoredIcon'))};

// Card style thumbnails from AFFiNE components/src/icons/text.ts.
${generateCardStyleThumbnails()}

// Vertical linked-doc empty and deleted banners from embed-linked-doc-block/styles.ts.
${generateLinkedDocLargeBanners()}

#[rustfmt::skip]
pub const ALL_ICONS: &[IconDef] = &[
${tableEntries.join('\n')}
];

#[rustfmt::skip]
pub const EMOJI_PANEL: &[(IconDef, &str)] = &[
${panelEntries.join('\n')}
];

/// The cache key, SVG alpha mask, and optional fixed RGB color of an icon layer.
pub type IconLayer = (&'static str, &'static str, Option<u32>);

#[rustfmt::skip]
const LAYERED_ICONS: &[(&str, &[IconLayer])] = &[
${layerEntries.join('\n')}
];

pub fn icon_layers(name: &str) -> Option<&'static [IconLayer]> {
    LAYERED_ICONS
        .iter()
        .find_map(|&(key, layers)| (key == name).then_some(layers))
}

pub fn matching_panel_icons(query: &str) -> impl Iterator<Item = (usize, &'static IconDef)> {
    use std::borrow::Cow;

    // The pipe separates keywords. A match cannot include it.
    let (panel, query) = if query.contains('|') {
        (&EMOJI_PANEL[..0], Cow::Borrowed(""))
    } else if query.bytes().any(|byte| byte.is_ascii_uppercase()) {
        (EMOJI_PANEL, Cow::Owned(query.to_ascii_lowercase()))
    } else {
        (EMOJI_PANEL, Cow::Borrowed(query))
    };
    panel
        .iter()
        .enumerate()
        .filter(move |(_, (_, keywords))| query.is_empty() || keywords.contains(query.as_ref()))
        .map(|(index, (icon, _))| (index, icon))
}

pub fn icon_by_name(name: &str) -> Option<&'static IconDef> {
    ALL_ICONS
        .binary_search_by_key(&name, |icon| icon.name)
        .ok()
        .map(|idx| &ALL_ICONS[idx])
        .or_else(|| {
            EMOJI_PANEL
                .iter()
                .find_map(|(icon, _)| (icon.name == name).then_some(icon))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_catalog_keeps_its_order_and_matches_official_keywords() {
        assert_eq!(EMOJI_PANEL.len(), 120);
        assert!(matching_panel_icons("").eq(
            EMOJI_PANEL.iter().enumerate().map(|(index, (icon, _))| (index, icon))
        ));
        assert_eq!(EMOJI_PANEL[0].0.name, "BackwardPanelIcon");
        assert_eq!(EMOJI_PANEL[119].0.name, "YoutubePanelIcon");
        assert!(matching_panel_icons("REPLAY").any(|(_, icon)| icon.name == "BackwardPanelIcon"));
        for (icon, _) in EMOJI_PANEL {
            assert_eq!(icon_by_name(icon.name), Some(icon));
        }
    }

    #[test]
    fn panel_search_matches_substrings_inside_one_keyword() {
        for query in ["BaCkWaRd-PaNeL", "ackward-pan"] {
            assert!(matching_panel_icons(query).eq([(0, &EMOJI_PANEL[0].0)]), "{query:?}");
        }
        for query in ["playback|previous", " backward-panel", "backward-panel ", "réplay", " "] {
            assert!(matching_panel_icons(query).next().is_none(), "{query:?}");
        }
    }

    #[test]
    fn keyboard_duotones_use_the_first_layer_for_the_accent() {
        let foreground = icon_layers("TextColorIcon").unwrap();
        let background = icon_layers("TextBackgroundDuotoneIcon").unwrap();
        assert!(foreground[0].1.contains(r#"<path d="M6.46 24H25.79A1 1"#));
        assert!(background[0].1.contains("<path"));
        assert_eq!(foreground[1].2, None);
        assert_eq!(background[1].2, Some(0));
        assert_eq!(background[2].2, None);
        assert_eq!(icon_layers("HighLightDuotoneIcon").unwrap()[1].2, None);
    }

    #[test]
    fn note_sample_keeps_its_fill_opacity() {
        assert!(NOTE_NO_SHADOW.svg.contains(r##"fill="#000""##));
        assert!(NOTE_NO_SHADOW.svg.contains(r#"fill-opacity="0.1""#));
    }

    #[test]
    fn cloud_workspace_and_tags_resolve_to_monochrome_masks() {
        for (name, definition) in [("CloudWorkspaceIcon", CLOUD_WORKSPACE), ("TagsIcon", TAGS)] {
            let icon = icon_by_name(name).unwrap();
            assert_eq!(icon, &definition);
            assert!(icon.svg.starts_with(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24""#));
            assert!(icon.svg.contains(r#"<path d=""#));
            assert!(icon.svg.contains(r##"fill="#000" fill-rule="evenodd""##));
            assert!(icon.svg.ends_with("/></svg>"));
        }
    }

    #[test]
    fn template_badge_keeps_its_four_paths_and_original_colors() {
        assert!(TEMPLATE_COLORED.starts_with(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none">"#));
        assert!(TEMPLATE_COLORED.ends_with("/></svg>"));
        let fills: Vec<_> = TEMPLATE_COLORED
            .split("<path ")
            .skip(1)
            .map(|path| path.split_once(r#"fill=""#).unwrap().1.split('"').next().unwrap())
            .collect();
        assert_eq!(fills, ["#29A3FA", "#FB7081", "#FCD34D", "#FCD34D"]);
    }

    #[test]
    fn monochrome_catalog_excludes_file_icons() {
        assert!(ALL_ICONS.iter().all(|icon| !icon.name.starts_with("FileIcon") || icon.name == "FileIcon"));
        assert_eq!(icon_by_name("FileIconPdfIcon"), None);
    }

    #[test]
    fn icons_are_sorted_in_rust_ord_and_round_trip() {
        for pair in ALL_ICONS.windows(2) {
            assert!(
                pair[0].name < pair[1].name,
                "ALL_ICONS not strictly sorted: {:?} >= {:?}",
                pair[0].name,
                pair[1].name
            );
        }
        for icon in ALL_ICONS {
            assert_eq!(icon_by_name(icon.name), Some(icon));
            assert!(icon.svg.starts_with("<svg "), "invalid svg for {}", icon.name);
            assert!(icon.svg.ends_with("</svg>"), "unclosed svg for {}", icon.name);
            assert!(icon.svg.contains("<path "), "missing path in {}", icon.name);
            assert!(!icon.svg.contains("currentColor"), "unresolved currentColor in {}", icon.name);
        }
        assert_eq!(icon_by_name("LinkIcon"), Some(&LINK));
        assert_eq!(icon_by_name("LinkedPageIcon"), Some(&LINKED_PAGE));
        assert_eq!(icon_by_name("MoveLeftIcon"), Some(&MOVE_LEFT));
        assert_eq!(icon_by_name("MoveRightIcon"), Some(&MOVE_RIGHT));
        assert_eq!(icon_by_name("InvisibleIcon"), Some(&INVISIBLE));
        assert_eq!(icon_by_name("ArrowLeftSmallIcon"), Some(&ARROW_LEFT_SMALL));
        assert_eq!(icon_by_name("ArrowRightSmallIcon"), Some(&ARROW_RIGHT_SMALL));
        assert_eq!(icon_by_name("AllDocsIcon"), Some(&ALL_DOCS));
        assert_eq!(icon_by_name("FavoriteIcon"), Some(&FAVORITE));
        assert_eq!(icon_by_name("FavoritedIcon"), Some(&FAVORITED));
        assert_eq!(icon_by_name("FolderIcon"), Some(&FOLDER));
        assert_eq!(icon_by_name("HomeIcon"), Some(&HOME));
        assert_eq!(icon_by_name("SettingsIcon"), Some(&SETTINGS));
        assert_eq!(icon_by_name("SidebarIcon"), Some(&SIDEBAR));
        assert_eq!(icon_by_name("TodayIcon"), Some(&TODAY));
        assert_eq!(icon_by_name("ProgressIcon"), Some(&PROGRESS));
        assert_eq!(icon_by_name("SingleSelectIcon"), Some(&SINGLE_SELECT));
        assert_eq!(icon_by_name("MultiSelectIcon"), Some(&MULTI_SELECT));
        assert_eq!(icon_by_name("EllipseIcon"), Some(&ELLIPSE));
        assert_eq!(icon_by_name("StartPointArrowIcon"), Some(&START_POINT_ARROW));
        assert_eq!(icon_by_name("StartPointTriangleIcon"), Some(&START_POINT_TRIANGLE));
        assert_eq!(icon_by_name("StartPointCircleIcon"), Some(&START_POINT_CIRCLE));
        assert_eq!(icon_by_name("StartPointDiamondIcon"), Some(&START_POINT_DIAMOND));
        assert_eq!(icon_by_name("EndPointArrowIcon"), Some(&END_POINT_ARROW));
        assert_eq!(icon_by_name("EndPointTriangleIcon"), Some(&END_POINT_TRIANGLE));
        assert_eq!(icon_by_name("EndPointCircleIcon"), Some(&END_POINT_CIRCLE));
        assert_eq!(icon_by_name("EndPointDiamondIcon"), Some(&END_POINT_DIAMOND));
        assert_eq!(icon_by_name("StyleGeneralIcon"), Some(&STYLE_GENERAL));
        assert_eq!(icon_by_name("StyleScribbleIcon"), Some(&STYLE_SCRIBBLE));
        assert_eq!(icon_by_name("LayerIcon"), Some(&LAYER));
        assert_eq!(icon_by_name("StopAiIcon"), Some(&STOP_AI));
        assert_eq!(icon_by_name("ExpandCloseIcon"), Some(&EXPAND_CLOSE));
        assert_eq!(icon_by_name("PresentationIcon"), Some(&PRESENTATION));
        assert_eq!(icon_by_name("NumberIcon"), Some(&NUMBER));
        assert_eq!(icon_by_name("DateTimeIcon"), Some(&DATE_TIME));
        assert_eq!(icon_by_name("FileIcon"), Some(&FILE));
        assert_eq!(icon_by_name("HistoryIcon"), Some(&HISTORY));
        assert_eq!(icon_by_name("ViewIcon"), Some(&VIEW));
        assert_eq!(icon_by_name("ExportIcon"), Some(&EXPORT));
        assert_eq!(icon_by_name("ExportToHtmlIcon"), Some(&EXPORT_TO_HTML));
        assert_eq!(icon_by_name("ExportToMarkdownIcon"), Some(&EXPORT_TO_MARKDOWN));
        assert_eq!(icon_by_name("ExportToPngIcon"), Some(&EXPORT_TO_PNG));
        assert_eq!(icon_by_name("ImportIcon"), Some(&IMPORT));
        assert_eq!(icon_by_name("PrinterIcon"), Some(&PRINTER));
        assert_eq!(icon_by_name("AdminIcon"), Some(&ADMIN));
        assert_eq!(icon_by_name("JournalIcon"), Some(&JOURNAL));
        assert_eq!(icon_by_name("CollectionsIcon"), Some(&COLLECTIONS));
        assert_eq!(icon_by_name("HeadingsIcon"), Some(&HEADINGS));
        assert_eq!(icon_by_name("InfoIcon"), Some(&INFO));
        assert_eq!(icon_by_name("CalendarXmarkIcon"), Some(&CALENDAR_XMARK));
        assert_eq!(
            icon_by_name("SingleSelectCheckSolidIcon"),
            Some(&SINGLE_SELECT_CHECK_SOLID)
        );
    }

    #[test]
    fn drag_handle_preserves_inherited_fill_none_and_stroke_attributes() {
        assert!(
            DRAG_HANDLE.svg.contains(r#"fill="none""#),
            "DRAG_HANDLE must preserve inherited fill=none: {}",
            DRAG_HANDLE.svg
        );
        assert!(
            DRAG_HANDLE.svg.contains(r##"stroke="#000""##),
            "DRAG_HANDLE must contain stroked paths: {}",
            DRAG_HANDLE.svg
        );
        assert!(
            DRAG_HANDLE.svg.contains(r#"stroke-width="0.5""#),
            "DRAG_HANDLE must preserve stroke-width=0.5: {}",
            DRAG_HANDLE.svg
        );
    }
}
`;
}

function walkFilesSorted(rootDir) {
  const results = [];
  const stack = [rootDir];
  while (stack.length > 0) {
    const dir = stack.pop();
    const entries = fs.readdirSync(dir, { withFileTypes: true });
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        stack.push(full);
      } else if (entry.isFile()) {
        results.push(full);
      }
    }
  }
  results.sort(cmpCodeUnit);
  return results;
}

function parseFontFaces(fontsCssText) {
  const faces = [];
  for (const m of fontsCssText.matchAll(/@font-face\s*\{([\s\S]*?)\}/g)) {
    const body = m[1];
    const pick = prop => {
      const pm = body.match(new RegExp(`${prop}\\s*:\\s*([^;]+);`, 'i'));
      return pm ? pm[1].trim().replace(/^['"]|['"]$/g, '') : null;
    };
    const srcMatch = body.match(/src\s*:\s*url\(\s*['"]?([^)'"]+)['"]?\s*\)/i);
    faces.push({
      family: pick('font-family'),
      style: pick('font-style') ?? 'normal',
      weight: pick('font-weight') ?? 'normal',
      display: pick('font-display'),
      src: srcMatch ? srcMatch[1].trim() : null,
    });
  }
  return faces;
}

function parseCommunityCanvasTextFonts(repoRoot) {
  const configPath = path.join(
    repoRoot,
    'blocksuite/affine/shared/src/services/font-loader/config.ts'
  );
  if (!fs.existsSync(configPath)) return [];

  const text = fs.readFileSync(configPath, 'utf8');
  const startIdx = text.indexOf('export const CommunityCanvasTextFonts');
  if (startIdx === -1) return [];
  const slice = text.slice(startIdx);
  const endIdx = slice.indexOf('];');
  const block = endIdx === -1 ? slice : slice.slice(0, endIdx);

  const descriptors = [];
  for (const objMatch of block.matchAll(/\{([\s\S]*?)\}/g)) {
    const body = objMatch[1];
    const fontM = body.match(/font\s*:\s*FontFamily\.([A-Za-z0-9_]+)/);
    const urlM = body.match(/url\s*:\s*['"]([^'"]+)['"]/);
    const weightM = body.match(/weight\s*:\s*FontWeight\.([A-Za-z0-9_]+)/);
    const styleM = body.match(/style\s*:\s*FontStyle\.([A-Za-z0-9_]+)/);
    if (fontM && urlM) {
      descriptors.push({
        font: fontM[1],
        url: urlM[1],
        weight: weightM ? weightM[1] : 'Regular',
        style: styleM ? styleM[1] : 'Normal',
      });
    }
  }
  return descriptors;
}

function generateFontsLock(nodeModulesDir) {
  const themeDir = path.join(nodeModulesDir, '@toeverything/theme');
  const themePkg = JSON.parse(
    fs.readFileSync(path.join(themeDir, 'package.json'), 'utf8')
  );

  const fontsDir = fs.existsSync(path.join(themeDir, 'fonts'))
    ? path.join(themeDir, 'fonts')
    : path.join(themeDir, 'dist/fonts');
  if (!fs.existsSync(fontsDir)) {
    throw new Error(`Bundled fonts directory not found under ${themeDir}`);
  }

  const allFiles = walkFilesSorted(fontsDir);
  const bundledFiles = allFiles.map(fullPath => {
    const bytes = fs.readFileSync(fullPath);
    const sha256 = crypto.createHash('sha256').update(bytes).digest('hex');
    const relPath = path.relative(themeDir, fullPath).split(path.sep).join('/');
    return {
      path: relPath,
      bytes: bytes.length,
      sha256,
    };
  });

  const fontsCssPath = path.join(fontsDir, 'fonts.css');
  const fontFaces = fs.existsSync(fontsCssPath)
    ? parseFontFaces(fs.readFileSync(fontsCssPath, 'utf8'))
    : [];

  const repoRoot = path.resolve(__dirname, '../../..');
  const communityCanvasTextFonts = parseCommunityCanvasTextFonts(repoRoot);

  if (bundledFiles.length === 0) {
    throw new Error('Generated fonts.lock bundled_files must not be empty');
  }
  if (fontFaces.length === 0) {
    throw new Error('Generated fonts.lock font_faces must not be empty');
  }
  if (communityCanvasTextFonts.length === 0) {
    throw new Error(
      `Generated fonts.lock community_canvas_text_fonts must not be empty (repoRoot=${repoRoot})`
    );
  }

  const manifest = {
    schema_version: 1,
    source_package: `@toeverything/theme@${themePkg.version}`,
    bundled_files: bundledFiles,
    font_faces: fontFaces,
    community_canvas_text_fonts: communityCanvasTextFonts,
  };

  return `${JSON.stringify(manifest, null, 2)}\n`;
}

function readPngDimensions(bytes, filePath) {
  const sig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  if (bytes.length < 24 || !bytes.subarray(0, 8).equals(sig)) {
    throw new Error(`Invalid PNG signature: ${filePath}`);
  }
  return {
    width: bytes.readUInt32BE(16),
    height: bytes.readUInt32BE(20),
  };
}

const ILLUSTRATION_SPECS = [
  ['CollectionDetail', 'COLLECTION_DETAIL', 'collection-detail'],
  ['CollectionList', 'COLLECTION_LIST', 'collection-list'],
  ['Denied', 'DENIED', 'denied'],
  ['Docs', 'DOCS', 'docs'],
  ['TagList', 'TAG_LIST', 'tag-list'],
];

function collectEmptyIllustrations() {
  const srcDir = path.resolve(
    __dirname,
    '../../frontend/core/src/components/affine/empty/assets'
  );
  if (!fs.existsSync(srcDir)) {
    throw new Error(`Empty state illustrations directory not found: ${srcDir}`);
  }
  const files = walkFilesSorted(srcDir).filter(f => f.endsWith('.png'));
  if (files.length !== 10) {
    throw new Error(
      `Expected 10 empty-state PNGs in ${srcDir}, found ${files.length}`
    );
  }
  return files.map(fullPath => {
    const fileName = path.basename(fullPath);
    const bytes = fs.readFileSync(fullPath);
    const sha256 = crypto.createHash('sha256').update(bytes).digest('hex');
    const { width, height } = readPngDimensions(bytes, fullPath);
    return {
      fileName,
      relPath: `illustrations/${fileName}`,
      bytes,
      sha256,
      sha256Prefix12: sha256.slice(0, 12),
      width,
      height,
    };
  });
}

function generateIllustrationsLock(entries) {
  const manifest = {
    schema_version: 1,
    source_package: 'packages/frontend/core/src/components/affine/empty/assets',
    bundled_files: entries.map(e => ({
      path: e.relPath,
      bytes: e.bytes.length,
      sha256: e.sha256,
      width: e.width,
      height: e.height,
    })),
  };
  return `${JSON.stringify(manifest, null, 2)}\n`;
}

function generateIllustrationsRs(entries) {
  const byFile = new Map(entries.map(e => [e.fileName, e]));
  const assetItems = [];
  const nativeArms = [];
  const lookupArms = [];

  for (const [variant, _constName, stem] of ILLUSTRATION_SPECS) {
    for (const [themeVariant, themeSuffix] of [
      ['Light', 'light'],
      ['Dark', 'dark'],
    ]) {
      const fileName = `${stem}.${themeSuffix}.png`;
      const entry = byFile.get(fileName);
      if (!entry) {
        throw new Error(`Missing illustration asset: ${fileName}`);
      }
      const key = `${stem}.${themeSuffix}`;
      const logicalHeight = (300 * entry.height) / entry.width;
      const idx = assetItems.length;
      assetItems.push(`    IllustrationAsset {
        id: IllustrationId::${variant},
        theme: ThemeMode::${themeVariant},
        key: ${rustStr(key)},
        file_name: ${rustStr(fileName)},
        logical_width: 300.0_f32,
        logical_height: ${formatF32(logicalHeight, fileName)},
        pixel_width: ${entry.width},
        pixel_height: ${entry.height},
        sha256_prefix_12: ${rustStr(entry.sha256Prefix12)},
    },`);
      lookupArms.push(
        `        (IllustrationId::${variant}, ThemeMode::${themeVariant}) => &ALL_ILLUSTRATIONS[${idx}],`
      );
      const inc = `include_bytes!("illustrations/${fileName}")`;
      const arm = `        (IllustrationId::${variant}, ThemeMode::${themeVariant}) => ${inc},`;
      nativeArms.push(
        arm.length > 100
          ? `        (IllustrationId::${variant}, ThemeMode::${themeVariant}) => {\n            ${inc}\n        }`
          : arm
      );
    }
  }

  return `// @generated by packages/ui/tokens/extract-tokens.mjs
// Source: packages/frontend/core/src/components/affine/empty/assets
// Do not edit manually. Run extract-tokens.mjs to regenerate this file.

//! Empty-state raster illustration metadata and native bundled PNG payloads.

use crate::ThemeMode;

/// Identifier of an empty-state illustration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IllustrationId {
    CollectionDetail,
    CollectionList,
    Denied,
    Docs,
    TagList,
}

/// Cross-platform metadata for one themed empty-state illustration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IllustrationAsset {
    pub id: IllustrationId,
    pub theme: ThemeMode,
    pub key: &'static str,
    pub file_name: &'static str,
    pub logical_width: f32,
    pub logical_height: f32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub sha256_prefix_12: &'static str,
}

impl IllustrationAsset {
    /// Returns the content-hashed file name used by Web staging (\`<name>.<theme>.<sha256_12>.png\`).
    pub fn hashed_file_name(&self) -> String {
        format!("{}.{}.png", self.key, self.sha256_prefix_12)
    }
}

/// All ten themed empty-state illustrations in deterministic order.
pub const ALL_ILLUSTRATIONS: &[IllustrationAsset; 10] = &[
${assetItems.join('\n')}
];

/// Returns the metadata for an empty-state illustration in the requested theme.
pub const fn illustration_asset(
    id: IllustrationId,
    theme: ThemeMode,
) -> &'static IllustrationAsset {
    match (id, theme) {
${lookupArms.join('\n')}
    }
}

/// Returns the bundled PNG bytes for native targets.
///
/// Web targets omit embedded PNG bytes and fetch them on demand through the host asset manifest.
#[cfg(not(target_family = "wasm"))]
pub const fn bundled_illustration_bytes(id: IllustrationId, theme: ThemeMode) -> &'static [u8] {
    match (id, theme) {
${nativeArms.join('\n')}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_locks_logical_aspect_ratio_for_all_ten_illustrations() {
        assert_eq!(ALL_ILLUSTRATIONS.len(), 10);
        for asset in ALL_ILLUSTRATIONS {
            assert_eq!(illustration_asset(asset.id, asset.theme), asset);
            assert_eq!(asset.logical_width, 300.0);
            let expected_h = 300.0 * asset.pixel_height as f32 / asset.pixel_width as f32;
            assert!((asset.logical_height - expected_h).abs() < 1e-4);
            assert_eq!(asset.sha256_prefix_12.len(), 12);
            assert!(
                asset
                    .sha256_prefix_12
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
            );
            assert_eq!(
                asset.hashed_file_name(),
                format!("{}.{}.png", asset.key, asset.sha256_prefix_12)
            );
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn bundled_illustrations_are_valid_pngs_matching_lock_lengths() {
        let lock = include_str!("illustrations.lock");
        for asset in ALL_ILLUSTRATIONS {
            let bytes = bundled_illustration_bytes(asset.id, asset.theme);
            assert!(bytes.starts_with(b"\\x89PNG\\r\\n\\x1a\\n"));
            let needle = format!("\\"path\\": \\"illustrations/{}\\"", asset.file_name);
            let pos = lock
                .find(&needle)
                .unwrap_or_else(|| panic!("{} missing from illustrations.lock", asset.file_name));
            let after = &lock[pos + needle.len()..];
            let bytes_key = "\\"bytes\\": ";
            let bytes_pos = after.find(bytes_key).unwrap();
            let digits: String = after[bytes_pos + bytes_key.len()..]
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            let lock_len: usize = digits.parse().unwrap();
            assert_eq!(bytes.len(), lock_len, "{}", asset.file_name);
            let sha_key = "\\"sha256\\": \\"";
            let sha_pos = after.find(sha_key).unwrap();
            let lock_sha = &after[sha_pos + sha_key.len()..sha_pos + sha_key.len() + 12];
            assert_eq!(asset.sha256_prefix_12, lock_sha, "{}", asset.file_name);
        }
    }
}
`;
}

function writeOrCheckBytes(filePath, bytes, checkMode) {
  if (checkMode) {
    if (!fs.existsSync(filePath)) {
      throw new Error(`Missing generated binary file: ${filePath}`);
    }
    const existing = fs.readFileSync(filePath);
    if (!existing.equals(bytes)) {
      throw new Error(`Generated binary file is out of date: ${filePath}`);
    }
    return;
  }
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, bytes);
}

function writeOrCheck(filePath, content, checkMode) {
  if (checkMode) {
    if (!fs.existsSync(filePath)) {
      throw new Error(`Missing generated file: ${filePath}`);
    }
    const existing = fs.readFileSync(filePath, 'utf8');
    if (existing !== content) {
      throw new Error(`Generated file is out of date: ${filePath}`);
    }
    return;
  }
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content, 'utf8');
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const nodeModulesDir = findNodeModulesDir(opts.nodeModules);

  const iconPackage = readIconPackage(nodeModulesDir);
  const illustrations = collectEmptyIllustrations();
  const outputs = [
    ['tokens.rs', generateTokensRs(nodeModulesDir)],
    ['icons.rs', generateIconsRs(nodeModulesDir, iconPackage)],
    ['file_icons.rs', generateFileIconsRs(iconPackage)],
    ['brand_icons.rs', generateBrandIconsRs(iconPackage)],
    ['illustrations.rs', generateIllustrationsRs(illustrations)],
    ['fonts.lock', generateFontsLock(nodeModulesDir)],
    ['illustrations.lock', generateIllustrationsLock(illustrations)],
  ];
  for (const [name, content] of outputs) {
    writeOrCheck(path.join(opts.outDir, name), content, opts.check);
  }
  for (const entry of illustrations) {
    writeOrCheckBytes(
      path.join(opts.outDir, entry.relPath),
      entry.bytes,
      opts.check
    );
  }

  if (opts.check) {
    console.log(
      `OK: ${outputs.map(([name]) => name).join(', ')} match their sources byte-for-byte.`
    );
  } else {
    console.log(
      `Generated ${outputs.map(([name]) => name).join(', ')} in ${opts.outDir}.`
    );
  }
}

let isDirectRun = false;
if (process.argv[1]) {
  try {
    isDirectRun =
      fs.realpathSync(process.argv[1]) ===
      fs.realpathSync(fileURLToPath(import.meta.url));
  } catch {
    isDirectRun = false;
  }
}

if (isDirectRun) {
  try {
    main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
