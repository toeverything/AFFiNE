#!/usr/bin/env node
// Generate the Rust `catalog.rs` of one text catalog from its `<locale>.json` files.
//
// Usage:
//   node packages/ui/i18n/scripts/generate-i18n.mjs --dir <locales> --out <catalog.rs> \
//     --namespace <a,b,...> [--allow-ai] [--source-only] [--check]
//
// Each `<locale>.json` file is a flat object of `"<key>": "<text>"`. The script stops with a
// list of errors when a file breaks one of these rules:
//   V1  Each key of a locale is a key of `en`, or a plural category of a plural key of `en`.
//   V2  Each text has the same set of `{placeholder}` names as its `en` text.
//   V3  A Tier-1 locale translates each key of `en`. Locales without a singular form
//       (`ja`, `zh-Hans`, `zh-HK`, `zh-TW`) need no `.one` key.
//   V4  A key is `<domain>.<surface>.<element>[.<state>][.<plural>]` in lowercase `snake_case`.
//       A plural key has an `en` text for `.one` and `.other`, and a `{count}` placeholder.
//   V5  The domain of each key is one of `--namespace`.
//   V6  Without `--allow-ai`, no key uses the `ai` domain and no text names an assistant.
//   V7  A text holds no control character other than a line feed, and no leading or trailing
//       white space that its `en` text does not have.
//
// `--source-only` makes a catalog of `en` texts only: the directory holds `en.json` and no
// other locale file, V3 does not apply, and every other locale takes the `en` text.
//
// `--check` compares the output with the file on disk and does not write it. With
// `--pools-out`, it still writes the pool files, so a build can check the catalog and stage
// its pools in one step.
//
// On `wasm32` the catalog bundles `en` only. `--pools-out <dir>` writes the pool file of each
// other locale (`<dir>/<locale>.pool`), which a Web host loads with `install_pool`. The format
// is `UIP1`, the catalog ID (u64, little endian), the length of the bit set (u32, little
// endian), the bit set, and the NUL-terminated texts. The catalog ID hashes the key list, so a
// pool file of another key list does not load.

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// Canonical tags in `ui_i18n::Locale` order. `check_locale_order` in the generated file stops
// the Rust build when this list and the enum differ.
export const LOCALES = [
  'en', 'ko', 'pt-BR', 'zh-Hans', 'zh-HK', 'zh-TW', 'fr', 'es', 'es-AR', 'es-CL', 'pl', 'de',
  'ru', 'ja', 'it', 'ca', 'da', 'hi', 'sv-SE', 'ur', 'ar', 'fa', 'uk', 'nb-NO', 'kk', 'tr',
  'hu',
];
export const TIER1 = ['en', 'zh-Hans', 'zh-HK', 'zh-TW', 'fr', 'de', 'ja'];
const NO_SINGULAR = new Set(['ja', 'zh-Hans', 'zh-HK', 'zh-TW']);
const PLURALS = ['zero', 'one', 'two', 'few', 'many', 'other'];
const SEGMENT = '[a-z][a-z0-9_]*';
const KEY_RE = new RegExp(`^${SEGMENT}(?:\\.${SEGMENT}){2,4}$`);
const PLACEHOLDER_RE = /\{([a-z][a-z0-9_]*)\}/g;
// `AI` is matched in capitals only: `ai` is a common word in Italian and French.
const AI_TEXT_RE = /(?<![A-Za-z])AI(?![A-Za-z])|AI[-_ ]?[Cc]hat|[Cc]opilot|(?<![A-Za-z])LLMs?(?![a-z])|(?<![A-Za-z])[Aa]gents?(?![a-z])/;
const RUST_KEYWORDS = new Set(['as', 'break', 'const', 'continue', 'crate', 'else', 'enum',
  'extern', 'false', 'fn', 'for', 'if', 'impl', 'in', 'let', 'loop', 'match', 'mod', 'move',
  'mut', 'pub', 'ref', 'return', 'self', 'static', 'struct', 'super', 'trait', 'true', 'type',
  'unsafe', 'use', 'where', 'while', 'async', 'await', 'dyn', 'gen', 'locale']);

function pluralParts(key) {
  const dot = key.lastIndexOf('.');
  const tail = key.slice(dot + 1);
  return PLURALS.includes(tail) ? { base: key.slice(0, dot), category: tail } : null;
}

/** Placeholder names of `text` in order of first use, or `null` when a brace stands alone. */
export function placeholders(text) {
  const unescaped = text.replaceAll('{{', '').replaceAll('}}', '');
  const names = [];
  for (const [, name] of unescaped.matchAll(PLACEHOLDER_RE)) {
    if (!names.includes(name)) names.push(name);
  }
  const rest = unescaped.replace(PLACEHOLDER_RE, '');
  return /[{}]/.test(rest) ? null : names;
}

const sameSet = (a, b) => a.length === b.length && a.every(name => b.includes(name));

/** Read and check the locale files. Return `{ locales, errors }`. */
export function readCatalog(dir, { namespaces, allowAi = false, sourceOnly = false }) {
  const errors = [];
  const locales = {};
  for (const code of LOCALES) {
    const file = path.join(dir, `${code}.json`);
    if (sourceOnly && code !== 'en') {
      if (fs.existsSync(file)) errors.push(`${code}.json: a source-only catalog has en.json only`);
      locales[code] = {};
      continue;
    }
    if (!fs.existsSync(file)) {
      errors.push(`${code}.json: file is missing`);
      locales[code] = {};
      continue;
    }
    let data;
    try {
      data = JSON.parse(fs.readFileSync(file, 'utf8'));
    } catch (error) {
      errors.push(`${code}.json: ${error.message}`);
      data = {};
    }
    if (data === null || typeof data !== 'object' || Array.isArray(data)) {
      errors.push(`${code}.json: the file is not a JSON object`);
      data = {};
    }
    for (const [key, text] of Object.entries(data)) {
      if (typeof text !== 'string') errors.push(`${code}.json: ${key}: the value is not a string`);
    }
    locales[code] = data;
  }
  const en = locales.en;
  const pluralBases = new Map();
  for (const key of Object.keys(en)) {
    if (!KEY_RE.test(key)) {
      errors.push(`en.json: ${key}: the key is not <domain>.<surface>.<element> in snake_case (V4)`);
      continue;
    }
    const domain = key.split('.')[0];
    if (!namespaces.includes(domain)) {
      errors.push(`en.json: ${key}: the domain ${domain} is not one of ${namespaces.join(', ')} (V5)`);
    }
    if (domain === 'ai' && !allowAi) errors.push(`en.json: ${key}: the ai domain needs --allow-ai (V6)`);
    const plural = pluralParts(key);
    if (plural) {
      if (!pluralBases.has(plural.base)) pluralBases.set(plural.base, new Set());
      pluralBases.get(plural.base).add(plural.category);
    }
  }
  for (const [base, categories] of pluralBases) {
    if (!categories.has('one') || !categories.has('other')) {
      errors.push(`en.json: ${base}: a plural key needs .one and .other (V4)`);
    }
    if (base in en) errors.push(`en.json: ${base}: a key is both a text and a plural key (V4)`);
    if (!(placeholders(en[`${base}.other`] ?? '') ?? []).includes('count')) {
      errors.push(`en.json: ${base}: a plural text needs a {count} placeholder (V4)`);
    }
  }
  const enText = key => en[key] ?? en[`${pluralParts(key)?.base}.other`];
  for (const code of LOCALES) {
    const texts = locales[code];
    for (const [key, text] of Object.entries(texts)) {
      if (typeof text !== 'string') continue;
      const plural = pluralParts(key);
      const known = key in en || (plural && pluralBases.has(plural.base));
      if (!known) {
        errors.push(`${code}.json: ${key}: the key is not in en.json (V1)`);
        continue;
      }
      const reference = enText(key);
      const names = placeholders(text);
      const enNames = placeholders(reference);
      if (names === null) errors.push(`${code}.json: ${key}: a brace has no placeholder name (V2)`);
      else if (enNames !== null && !sameSet(names, enNames)) {
        errors.push(`${code}.json: ${key}: placeholders {${names.join('}, {')}} differ from en {${enNames.join('}, {')}} (V2)`);
      }
      if (!allowAi && AI_TEXT_RE.test(text)) errors.push(`${code}.json: ${key}: the text names an assistant (V6)`);
      if ([...text].some(ch => ch !== '\n' && (ch < ' ' || ch === '\u007f'))) {
        errors.push(`${code}.json: ${key}: the text has a control character (V7)`);
      }
      const edge = s => [/^\s/.test(s), /\s$/.test(s)];
      const [lead, trail] = edge(text);
      const [enLead, enTrail] = edge(reference);
      if ((lead && !enLead) || (trail && !enTrail)) {
        errors.push(`${code}.json: ${key}: the text has white space at its start or end (V7)`);
      }
    }
    if (TIER1.includes(code) && !sourceOnly) {
      for (const key of Object.keys(en)) {
        if (key in texts) continue;
        if (NO_SINGULAR.has(code) && pluralParts(key)?.category === 'one') continue;
        errors.push(`${code}.json: ${key}: a Tier-1 locale must translate the key (V3)`);
      }
    }
  }
  return { locales, errors, pluralBases, sourceOnly };
}

const pascal = key => key.split(/[._]/).map(s => s[0].toUpperCase() + s.slice(1)).join('');
const snake = key => key.replaceAll('.', '_');
const param = name => (RUST_KEYWORDS.has(name) ? `${name}_value` : name);

function rustString(text) {
  let out = '"';
  for (const ch of text) {
    const code = ch.codePointAt(0);
    if (ch === '\\') out += '\\\\';
    else if (ch === '"') out += '\\"';
    else if (ch === '\n') out += '\\n';
    else if (code < 0x20 || code === 0x7f) out += `\\u{${code.toString(16)}}`;
    else out += ch;
  }
  return `${out}"`;
}

/** FNV-1a 64 of the key list: the ID that a pool file must match. */
export function catalogId(slots) {
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(slots.join('\n'), 'utf8')) {
    hash ^= BigInt(byte);
    hash = (hash * 0x100000001b3n) & 0xffffffffffffffffn;
  }
  return hash;
}

/** The slots of a catalog and the pool of each locale. */
export function layoutCatalog({ locales, pluralBases }) {
  const en = locales.en;
  // One slot for each key of `en` and each plural category that any locale uses.
  const slotKeys = new Set(Object.keys(en));
  for (const code of LOCALES) {
    for (const key of Object.keys(locales[code])) {
      const plural = pluralParts(key);
      if (plural && pluralBases.has(plural.base)) slotKeys.add(key);
    }
  }
  const slots = [...slotKeys].sort();
  const pools = Object.fromEntries(
    LOCALES.map(code => {
      const bits = new Uint8Array(Math.ceil(slots.length / 8));
      const texts = [];
      slots.forEach((key, i) => {
        if (typeof locales[code][key] === 'string') {
          bits[i >> 3] |= 1 << (i & 7);
          texts.push(locales[code][key]);
        }
      });
      return [code, { bits, texts }];
    })
  );
  return { slots, pools, id: catalogId(slots) };
}

/** The file form of one pool. */
export function encodePool(id, { bits, texts }) {
  const header = Buffer.alloc(16);
  header.write('UIP1', 0, 'latin1');
  header.writeBigUInt64LE(id, 4);
  header.writeUInt32LE(bits.length, 12);
  return Buffer.concat([header, Buffer.from(bits), Buffer.from(texts.map(text => `${text}\0`).join(''), 'utf8')]);
}

const docText = text => text.replaceAll('\n', ' ').replaceAll('`', "'");

/** Make the Rust source of a catalog. */
export function renderCatalog({ locales, pluralBases, sourceOnly = false }, source) {
  const en = locales.en;
  const { slots, pools, id } = layoutCatalog({ locales, pluralBases });
  const index = new Map(slots.map((key, i) => [key, i]));
  const lines = [
    `// @generated by packages/ui/i18n/scripts/generate-i18n.mjs from ${source}. Do not edit.`,
    '',
    'use std::fmt::Display;',
    '',
    'use ui_i18n::{Catalog, Locale, PluralSlots, Pool, PoolError, check_locale_order, fill};',
    '',
    `const _: () = check_locale_order(&[${LOCALES.map(c => `"${c}"`).join(', ')}]);`,
    '',
    '/// A text without placeholders.',
    '#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]',
    '#[repr(u16)]',
    'pub enum Key {',
  ];
  const names = new Set();
  const unique = (name, key) => {
    if (names.has(name)) throw new Error(`${key}: the Rust name ${name} is used twice`);
    names.add(name);
    return name;
  };
  const textKeys = slots.filter(key => key in en && !pluralParts(key) && placeholders(en[key]).length === 0);
  for (const key of textKeys) {
    lines.push(`    /// \`${key}\`: ${docText(en[key])}`);
    lines.push(`    ${unique(pascal(key), key)} = ${index.get(key)},`);
  }
  lines.push('}', '', 'impl Key {');
  lines.push('    /// Text of the key in `locale`.');
  lines.push('    pub fn t(self, locale: Locale) -> &\'static str {');
  lines.push('        CATALOG.text(locale, self as usize)');
  lines.push('    }', '}', '');
  const tuple = (name, countValue) => `("${name}", ${name === 'count' && countValue ? '&count' : param(name)})`;
  for (const key of slots.filter(key => key in en && !pluralParts(key) && placeholders(en[key]).length > 0)) {
    const args = placeholders(en[key]);
    lines.push(`/// \`${key}\`: ${docText(en[key])}`);
    lines.push(`pub fn ${unique(snake(key), key)}(locale: Locale, ${args.map(a => `${param(a)}: &dyn Display`).join(', ')}) -> String {`);
    lines.push(`    fill(CATALOG.text(locale, ${index.get(key)}), &[${args.map(a => tuple(a, false)).join(', ')}])`);
    lines.push('}', '');
  }
  for (const base of [...pluralBases.keys()].sort()) {
    const args = placeholders(en[`${base}.other`]);
    const rest = args.filter(a => a !== 'count');
    const categories = PLURALS.slice(0, 5).map(c => (index.has(`${base}.${c}`) ? `Some(${index.get(`${base}.${c}`)})` : 'None'));
    lines.push(`/// \`${base}\`: ${docText(en[`${base}.other`])}`);
    lines.push(`pub fn ${unique(snake(base), base)}(locale: Locale, count: u64${rest.map(a => `, ${param(a)}: &dyn Display`).join('')}) -> String {`);
    lines.push(`    const SLOTS: PluralSlots = PluralSlots::new([${categories.join(', ')}], ${index.get(`${base}.other`)});`);
    const fillArgs = args.map(a => tuple(a, true)).join(', ');
    lines.push(`    fill(CATALOG.plural(locale, count, &SLOTS), &[${fillArgs}])`);
    lines.push('}', '');
  }
  const constName = code => code.toUpperCase().replaceAll('-', '_');
  if (sourceOnly) {
    const bytes = Math.ceil(slots.length / 8);
    lines.push(`static CATALOG: Catalog = Catalog::new(${slots.length}, ${`0x${id.toString(16).padStart(16, '0')}`}, [`);
    for (const code of LOCALES) lines.push(code === 'en' ? '    Pool::new(TEXT_EN, &PRESENT_EN),' : '    Pool::new("", &[0; ' + bytes + ']),');
    lines.push(']);');
    renderPool(lines, 'EN', pools.en, slots.length, []);
    lines.push('');
    return lines.join('\n').replace('use ui_i18n::{Catalog, Locale, PluralSlots, Pool, PoolError, check_locale_order, fill};', 'use ui_i18n::{Catalog, Locale, PluralSlots, Pool, check_locale_order, fill};');
  }
  lines.push(
    '/// ID of the key list. A pool file must carry the same ID to load.',
    `pub const CATALOG_ID: u64 = 0x${id.toString(16).padStart(16, '0')};`,
    '',
    '/// Load the pool file `bytes` as the pool of `locale` (see `ui_i18n::Catalog::install_pool`).',
    'pub fn install_pool(locale: Locale, bytes: &[u8]) -> Result<(), PoolError> {',
    '    CATALOG.install_pool(locale, bytes)',
    '}',
    '',
    '/// Locales of the fallback chain of `locale` whose pools the host must still load.',
    'pub fn missing_pools(locale: Locale) -> impl Iterator<Item = Locale> {',
    '    CATALOG.missing_pools(locale)',
    '}',
    '',
    '#[cfg(not(target_arch = "wasm32"))]',
    `static CATALOG: Catalog = Catalog::new(${slots.length}, CATALOG_ID, [`
  );
  for (const code of LOCALES) lines.push(`    Pool::new(TEXT_${constName(code)}, &PRESENT_${constName(code)}),`);
  lines.push(']);', '', '// The Web bundles `en` only and loads the other pools at run time.', '#[cfg(target_arch = "wasm32")]', `static CATALOG: Catalog = Catalog::new(${slots.length}, CATALOG_ID, [`);
  for (const code of LOCALES) lines.push(code === 'en' ? '    Pool::new(TEXT_EN, &PRESENT_EN),' : '    Pool::remote(),');
  lines.push(']);');
  for (const code of LOCALES) {
    const native = code === 'en' ? [] : ['#[cfg(not(target_arch = "wasm32"))]'];
    renderPool(lines, constName(code), pools[code], slots.length, native, code);
  }
  lines.push('');
  return lines.join('\n');
}

function renderPool(lines, name, { bits, texts }, slotCount, native, code = 'en') {
  lines.push('', `// ${code}: ${texts.length} of ${slotCount} texts.`, ...native);
  if (texts.length === 0) lines.push(`const TEXT_${name}: &str = "";`);
  else {
    lines.push(`const TEXT_${name}: &str = concat!(`);
    for (const text of texts) lines.push(`    ${rustString(text).slice(0, -1)}\\0",`);
    lines.push(');');
  }
  lines.push(...native, `const PRESENT_${name}: [u8; ${bits.length}] = [`);
  for (let i = 0; i < bits.length; i += 16) {
    lines.push(`    ${Array.from(bits.slice(i, i + 16), b => `0x${b.toString(16).padStart(2, '0')}`).join(', ')},`);
  }
  lines.push('];');
}

function parseArgs(argv) {
  const options = { namespaces: [], allowAi: false, sourceOnly: false, check: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--dir') options.dir = argv[++i];
    else if (arg === '--out') options.out = argv[++i];
    else if (arg === '--namespace') options.namespaces.push(...argv[++i].split(','));
    else if (arg === '--allow-ai') options.allowAi = true;
    else if (arg === '--source-only') options.sourceOnly = true;
    else if (arg === '--check') options.check = true;
    else if (arg === '--pools-out') options.poolsOut = argv[++i];
    else throw new Error(`unknown argument ${arg}`);
  }
  if (!options.dir || !options.out || options.namespaces.length === 0) {
    throw new Error('usage: generate-i18n.mjs --dir <locales> --out <catalog.rs> --namespace <a,b> [--allow-ai] [--source-only] [--check] [--pools-out <dir>]');
  }
  return options;
}

export function main(argv) {
  const options = parseArgs(argv);
  const catalog = readCatalog(options.dir, options);
  if (catalog.errors.length > 0) {
    for (const error of catalog.errors) console.error(`error: ${error}`);
    return 1;
  }
  const source = path.relative(path.dirname(options.out), options.dir).split(path.sep).join('/');
  const output = renderCatalog(catalog, source);
  if (options.check) {
    const current = fs.existsSync(options.out) ? fs.readFileSync(options.out, 'utf8') : '';
    if (current !== output) {
      console.error(`error: ${options.out} is out of date; run generate-i18n.mjs without --check`);
      return 1;
    }
    console.log(`${options.out} is up to date.`);
  } else {
    fs.writeFileSync(options.out, output);
    console.log(`wrote ${options.out}`);
  }
  if (options.poolsOut && options.sourceOnly) {
    console.error('error: a source-only catalog has no pool files');
    return 1;
  }
  if (options.poolsOut) {
    const { pools, id } = layoutCatalog(catalog);
    fs.mkdirSync(options.poolsOut, { recursive: true });
    for (const code of LOCALES.filter(code => code !== 'en')) {
      fs.writeFileSync(path.join(options.poolsOut, `${code}.pool`), encodePool(id, pools[code]));
    }
    console.log(`wrote ${LOCALES.length - 1} pool files to ${options.poolsOut}`);
  }
  return 0;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
