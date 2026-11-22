// Gate 8 (pg-lock-order) and shared Rust lexical helpers for L0 Tier A.
// Enforces that `workspaces` row locks using `FOR UPDATE` (not
// `FOR NO KEY UPDATE` or `FOR KEY SHARE`) carry an adjacent
// `// pg-lock-order: delete-only FOR UPDATE` marker, and rejects orphan
// markers.

export const lineOf = (text, index) => text.slice(0, index).split('\n').length;

// Skip Rust comments, string literals, raw strings, and char literals.
export function skipRustNonCodeOrLiteral(source, i) {
  const n = source.length;
  const ch = source[i];
  // Line comment // ...
  if (ch === '/' && source[i + 1] === '/') {
    let j = i + 2;
    while (j < n && source[j] !== '\n') j++;
    return { next: j, isComment: true };
  }
  // Arbitrarily nested block comment /* ... /* ... */ ... */
  if (ch === '/' && source[i + 1] === '*') {
    let j = i + 2;
    let depth = 1;
    while (j < n && depth > 0) {
      if (source[j] === '/' && source[j + 1] === '*') {
        depth++;
        j += 2;
      } else if (source[j] === '*' && source[j + 1] === '/') {
        depth--;
        j += 2;
      } else {
        j++;
      }
    }
    return { next: j, isComment: true };
  }
  // Raw string / raw byte string: r#*"..."#* or br#*"..."#*
  const prev = i > 0 ? source[i - 1] : '';
  const identBoundary = !/[A-Za-z0-9_]/.test(prev);
  if (identBoundary && (ch === 'r' || (ch === 'b' && source[i + 1] === 'r'))) {
    let j = ch === 'b' ? i + 2 : i + 1;
    let hashes = 0;
    while (j < n && source[j] === '#') {
      hashes++;
      j++;
    }
    if (source[j] === '"') {
      j++;
      while (j < n) {
        if (source[j] === '"') {
          let ok = true;
          for (let h = 0; h < hashes; h++) {
            if (source[j + 1 + h] !== '#') {
              ok = false;
              break;
            }
          }
          if (ok) {
            return { next: j + 1 + hashes, isComment: false };
          }
        }
        j++;
      }
      return { next: n, isComment: false };
    }
  }
  // Byte string b"..."
  if (identBoundary && ch === 'b' && source[i + 1] === '"') {
    let j = i + 2;
    while (j < n) {
      if (source[j] === '\\') j += 2;
      else if (source[j] === '"') return { next: j + 1, isComment: false };
      else j++;
    }
    return { next: n, isComment: false };
  }
  // Regular string "..."
  if (ch === '"') {
    let j = i + 1;
    while (j < n) {
      if (source[j] === '\\') j += 2;
      else if (source[j] === '"') return { next: j + 1, isComment: false };
      else j++;
    }
    return { next: n, isComment: false };
  }
  // Char or byte char literal ('x', '\n', '\x7f', '\u{1f600}', b'{')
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
        while (j < n && source[j] !== '}' && source[j] !== '\n') j++;
        if (source[j] === '}') j++;
      } else {
        j += 1;
      }
      if (source[j] === "'") return { next: j + 1, isComment: false };
    } else if (
      next &&
      next !== "'" &&
      next !== '\n' &&
      source[quoteIdx + 2] === "'"
    ) {
      return { next: quoteIdx + 3, isComment: false };
    }
  }
  return null;
}

// Strip Rust `#[cfg(test)]` items (modules, functions, impls) while preserving
// any production code that appears after them in the same file.
export function stripCfgTestItems(source, { keepComments = false } = {}) {
  const out = source.split('');
  const n = source.length;
  const blank = (from, to) => {
    for (let k = from; k < to; k++) {
      if (out[k] !== '\n') out[k] = ' ';
    }
  };
  let i = 0;
  while (i < n) {
    const skipped = skipRustNonCodeOrLiteral(source, i);
    if (skipped) {
      if (skipped.isComment && !keepComments) blank(i, skipped.next);
      i = skipped.next;
      continue;
    }
    if (source.startsWith('#[cfg(test)]', i)) {
      const start = i;
      i += '#[cfg(test)]'.length;
      while (i < n && source[i] !== '{' && source[i] !== ';') {
        const innerSkip = skipRustNonCodeOrLiteral(source, i);
        if (innerSkip) i = innerSkip.next;
        else i++;
      }
      if (i < n && source[i] === ';') {
        i++;
      } else if (i < n && source[i] === '{') {
        let depth = 0;
        while (i < n) {
          const innerSkip = skipRustNonCodeOrLiteral(source, i);
          if (innerSkip) {
            i = innerSkip.next;
            continue;
          }
          if (source[i] === '{') {
            depth++;
            i++;
          } else if (source[i] === '}') {
            depth--;
            i++;
            if (depth === 0) break;
          } else {
            i++;
          }
        }
      }
      blank(start, i);
      continue;
    }
    i++;
  }
  return out.join('');
}

const SQL_CLAUSE_KEYWORDS = new Set([
  'WHERE',
  'ON',
  'USING',
  'JOIN',
  'LEFT',
  'RIGHT',
  'INNER',
  'OUTER',
  'FULL',
  'CROSS',
  'NATURAL',
  'GROUP',
  'ORDER',
  'HAVING',
  'WINDOW',
  'LIMIT',
  'OFFSET',
  'FETCH',
  'FOR',
  'UNION',
  'EXCEPT',
  'INTERSECT',
  'SET',
  'RETURNING',
  'VALUES',
]);

const SQL_FROM_TERMINATORS = new Set([
  'WHERE',
  'GROUP',
  'HAVING',
  'WINDOW',
  'ORDER',
  'LIMIT',
  'OFFSET',
  'FETCH',
  'FOR',
  'UNION',
  'EXCEPT',
  'INTERSECT',
  'SET',
  'VALUES',
  'RETURNING',
]);

const SIMPLE_RUST_ESCAPES = {
  n: '\n',
  r: '\r',
  t: '\t',
  0: '\0',
  '"': '"',
  "'": "'",
  '\\': '\\',
};

function unescapeRustString(raw) {
  let out = '';
  let i = 0;
  const n = raw.length;
  while (i < n) {
    if (raw[i] !== '\\') {
      out += raw[i++];
      continue;
    }
    i++;
    if (i >= n) break;
    const ch = raw[i];
    if (ch === '\n' || (ch === '\r' && raw[i + 1] === '\n')) {
      i += ch === '\r' ? 2 : 1;
      while (i < n && (raw[i] === ' ' || raw[i] === '\t')) i++;
      continue;
    }
    if (Object.hasOwn(SIMPLE_RUST_ESCAPES, ch)) {
      out += SIMPLE_RUST_ESCAPES[ch];
      i++;
      continue;
    }
    if (
      ch === 'x' &&
      i + 2 < n &&
      /^[0-9a-fA-F]{2}$/.test(raw.slice(i + 1, i + 3))
    ) {
      out += String.fromCharCode(parseInt(raw.slice(i + 1, i + 3), 16));
      i += 3;
      continue;
    }
    if (ch === 'u' && raw[i + 1] === '{') {
      const close = raw.indexOf('}', i + 2);
      if (close > i + 2) {
        const hex = raw.slice(i + 2, close).replace(/_/g, '');
        if (/^[0-9a-fA-F]{1,6}$/.test(hex)) {
          const cp = parseInt(hex, 16);
          if (cp <= 0x10ffff) out += String.fromCodePoint(cp);
        }
        i = close + 1;
        continue;
      }
    }
    out += ch;
    i++;
  }
  return out;
}

function lexRustProduction(source) {
  const lineComments = [];
  const stringLiterals = [];
  const n = source.length;
  let i = 0;
  while (i < n) {
    const ch = source[i];
    if (ch === '/' && source[i + 1] === '/') {
      const skipped = skipRustNonCodeOrLiteral(source, i);
      const end = skipped ? skipped.next : n;
      lineComments.push({
        line: lineOf(source, i),
        text: source.slice(i, end),
      });
      i = end;
      continue;
    }
    if (ch === '/' && source[i + 1] === '*') {
      const skipped = skipRustNonCodeOrLiteral(source, i);
      i = skipped ? skipped.next : n;
      continue;
    }
    const prev = i > 0 ? source[i - 1] : '';
    const identBoundary = !/[A-Za-z0-9_]/.test(prev);
    if (
      identBoundary &&
      (ch === 'r' || (ch === 'b' && source[i + 1] === 'r'))
    ) {
      let j = ch === 'b' ? i + 2 : i + 1;
      let hashes = 0;
      while (j < n && source[j] === '#') {
        hashes++;
        j++;
      }
      if (source[j] === '"') {
        const skipped = skipRustNonCodeOrLiteral(source, i);
        const end = skipped ? skipped.next : n;
        stringLiterals.push({
          line: lineOf(source, i),
          content: source.slice(j + 1, Math.max(j + 1, end - 1 - hashes)),
        });
        i = end;
        continue;
      }
    }
    if ((identBoundary && ch === 'b' && source[i + 1] === '"') || ch === '"') {
      const contentStart = ch === 'b' ? i + 2 : i + 1;
      const skipped = skipRustNonCodeOrLiteral(source, i);
      const end = skipped ? skipped.next : n;
      const raw = source.slice(contentStart, Math.max(contentStart, end - 1));
      stringLiterals.push({
        line: lineOf(source, i),
        content: unescapeRustString(raw),
      });
      i = end;
      continue;
    }
    const skipped = skipRustNonCodeOrLiteral(source, i);
    if (skipped) {
      i = skipped.next;
      continue;
    }
    i++;
  }
  return { lineComments, stringLiterals };
}

function tokenizeSql(sql) {
  const tokens = [];
  const n = sql.length;
  let i = 0;
  while (i < n) {
    const ch = sql[i];
    if (/\s/.test(ch)) {
      i++;
      continue;
    }
    if (ch === '-' && sql[i + 1] === '-') {
      i += 2;
      while (i < n && sql[i] !== '\n') i++;
      continue;
    }
    if (ch === '/' && sql[i + 1] === '*') {
      i += 2;
      let depth = 1;
      while (i < n && depth > 0) {
        if (sql[i] === '/' && sql[i + 1] === '*') {
          depth++;
          i += 2;
        } else if (sql[i] === '*' && sql[i + 1] === '/') {
          depth--;
          i += 2;
        } else {
          i++;
        }
      }
      continue;
    }
    if (ch === "'" || ((ch === 'E' || ch === 'e') && sql[i + 1] === "'")) {
      const escaped = ch !== "'";
      i += escaped ? 2 : 1;
      while (i < n) {
        if (escaped && sql[i] === '\\') {
          i += 2;
        } else if (sql[i] === "'" && sql[i + 1] === "'") {
          i += 2;
        } else if (sql[i] === "'") {
          i++;
          break;
        } else {
          i++;
        }
      }
      tokens.push({ type: 'string', value: "''", upper: "''", quoted: false });
      continue;
    }
    if (ch === '$') {
      const m = /^\$([A-Za-z_][A-Za-z0-9_]*)?\$/.exec(sql.slice(i));
      if (m) {
        const tag = m[0];
        const end = sql.indexOf(tag, i + tag.length);
        i = end >= 0 ? end + tag.length : n;
        tokens.push({
          type: 'string',
          value: "''",
          upper: "''",
          quoted: false,
        });
        continue;
      }
    }
    if (ch === '"') {
      i++;
      let val = '';
      while (i < n) {
        if (sql[i] === '"' && sql[i + 1] === '"') {
          val += '"';
          i += 2;
        } else if (sql[i] === '"') {
          i++;
          break;
        } else {
          val += sql[i++];
        }
      }
      tokens.push({
        type: 'ident',
        value: val,
        upper: val.toUpperCase(),
        quoted: true,
      });
      continue;
    }
    if (/[A-Za-z_]/.test(ch)) {
      let j = i + 1;
      while (j < n && /[A-Za-z0-9_$]/.test(sql[j])) j++;
      const word = sql.slice(i, j);
      tokens.push({
        type: 'word',
        value: word,
        upper: word.toUpperCase(),
        quoted: false,
      });
      i = j;
      continue;
    }
    if (ch === '(' || ch === ')' || ch === ',' || ch === ';' || ch === '.') {
      tokens.push({ type: 'punct', value: ch, upper: ch, quoted: false });
      i++;
      continue;
    }
    tokens.push({ type: 'other', value: ch, upper: ch, quoted: false });
    i++;
  }
  return tokens;
}

function isKeyword(tok, word) {
  return Boolean(tok && tok.type === 'word' && tok.upper === word);
}

function isNameToken(tok) {
  return Boolean(tok && (tok.type === 'word' || tok.type === 'ident'));
}

function normSqlName(tok) {
  return tok.quoted ? tok.value : tok.value.toLowerCase();
}

function findMatchingParen(tokens, openIdx) {
  let depth = 0;
  for (let i = openIdx; i < tokens.length; i++) {
    if (tokens[i].type === 'punct' && tokens[i].value === '(') depth++;
    else if (tokens[i].type === 'punct' && tokens[i].value === ')') {
      depth--;
      if (depth === 0) return i;
    }
  }
  return tokens.length - 1;
}

function splitTopLevelStatements(tokens) {
  const stmts = [];
  let start = 0;
  let depth = 0;
  for (let i = 0; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.type === 'punct' && t.value === '(') depth++;
    else if (t.type === 'punct' && t.value === ')') {
      depth = Math.max(0, depth - 1);
    } else if (depth === 0 && t.type === 'punct' && t.value === ';') {
      if (i > start) stmts.push(tokens.slice(start, i));
      start = i + 1;
    }
  }
  if (start < tokens.length) stmts.push(tokens.slice(start));
  return stmts;
}

function parseQualifiedName(tokens, idx) {
  if (!isNameToken(tokens[idx])) return null;
  if (
    tokens[idx + 1]?.type === 'punct' &&
    tokens[idx + 1].value === '.' &&
    isNameToken(tokens[idx + 2])
  ) {
    return {
      schema: normSqlName(tokens[idx]),
      name: normSqlName(tokens[idx + 2]),
      next: idx + 3,
    };
  }
  return { schema: null, name: normSqlName(tokens[idx]), next: idx + 1 };
}

function parseOptionalAlias(tokens, idx) {
  if (isKeyword(tokens[idx], 'AS') && isNameToken(tokens[idx + 1])) {
    return { alias: normSqlName(tokens[idx + 1]), next: idx + 2 };
  }
  if (
    isNameToken(tokens[idx]) &&
    (tokens[idx].quoted || !SQL_CLAUSE_KEYWORDS.has(tokens[idx].upper))
  ) {
    return { alias: normSqlName(tokens[idx]), next: idx + 1 };
  }
  return { alias: null, next: idx };
}

function matchForLockClause(tokens, i) {
  if (isKeyword(tokens[i + 1], 'UPDATE')) {
    return { isForUpdate: true, next: i + 2 };
  }
  if (
    isKeyword(tokens[i + 1], 'NO') &&
    isKeyword(tokens[i + 2], 'KEY') &&
    isKeyword(tokens[i + 3], 'UPDATE')
  ) {
    return { isForUpdate: false, next: i + 4 };
  }
  if (isKeyword(tokens[i + 1], 'KEY') && isKeyword(tokens[i + 2], 'SHARE')) {
    return { isForUpdate: false, next: i + 3 };
  }
  if (isKeyword(tokens[i + 1], 'SHARE')) {
    return { isForUpdate: false, next: i + 2 };
  }
  return null;
}

const SQL_QUERY_STARTERS = new Set(['SELECT', 'WITH', 'VALUES', 'TABLE']);
const SYNTHETIC_FROM_TOKEN = {
  type: 'word',
  value: 'FROM',
  upper: 'FROM',
  quoted: false,
};

function unwrapOuterParens(tokens) {
  let cur = tokens;
  while (
    cur.length >= 2 &&
    cur[0].type === 'punct' &&
    cur[0].value === '(' &&
    findMatchingParen(cur, 0) === cur.length - 1
  ) {
    cur = cur.slice(1, -1);
  }
  return cur;
}

function isQueryStart(tok) {
  return Boolean(
    tok && tok.type === 'word' && SQL_QUERY_STARTERS.has(tok.upper)
  );
}

function analyzeSqlScope(tokens, outerCtes = new Set()) {
  let i = 0;
  const n = tokens.length;
  let locksWorkspacesForUpdate = false;
  let hasWsSource = false;
  const wsTargets = new Set();
  const cteNames = new Set(outerCtes);

  // WITH [RECURSIVE] CTEs are isolated from outer FOR UPDATE in PostgreSQL,
  // while each CTE body is checked for its own `workspaces ... FOR UPDATE`.
  if (isKeyword(tokens[i], 'WITH')) {
    i++;
    const recursive = isKeyword(tokens[i], 'RECURSIVE');
    if (recursive) i++;
    while (i < n && isNameToken(tokens[i])) {
      const cteName = normSqlName(tokens[i]);
      if (recursive) cteNames.add(cteName);
      i++;
      if (tokens[i]?.type === 'punct' && tokens[i].value === '(') {
        i = findMatchingParen(tokens, i) + 1;
      }
      if (!isKeyword(tokens[i], 'AS')) break;
      i++;
      if (
        isKeyword(tokens[i], 'NOT') &&
        isKeyword(tokens[i + 1], 'MATERIALIZED')
      ) {
        i += 2;
      } else if (isKeyword(tokens[i], 'MATERIALIZED')) {
        i++;
      }
      if (tokens[i]?.type === 'punct' && tokens[i].value === '(') {
        const close = findMatchingParen(tokens, i);
        const cte = analyzeSqlScope(tokens.slice(i + 1, close), cteNames);
        if (cte.locksWorkspacesForUpdate) {
          locksWorkspacesForUpdate = true;
        }
        i = close + 1;
      }
      if (!recursive) cteNames.add(cteName);
      if (tokens[i]?.type === 'punct' && tokens[i].value === ',') {
        i++;
        continue;
      }
      break;
    }
  }

  let inFromClause = false;
  let expectTableItem = false;

  while (i < n) {
    const tok = tokens[i];

    if (
      inFromClause &&
      tok.type === 'word' &&
      SQL_FROM_TERMINATORS.has(tok.upper)
    ) {
      inFromClause = false;
      expectTableItem = false;
    }

    if (isKeyword(tok, 'FROM') || isKeyword(tok, 'TABLE')) {
      inFromClause = true;
      expectTableItem = true;
      i++;
      continue;
    }

    if (
      inFromClause &&
      (isKeyword(tok, 'JOIN') || (tok.type === 'punct' && tok.value === ','))
    ) {
      expectTableItem = true;
      i++;
      continue;
    }

    if (inFromClause && (isKeyword(tok, 'ON') || isKeyword(tok, 'USING'))) {
      expectTableItem = false;
      i++;
      continue;
    }

    if (inFromClause && expectTableItem) {
      if (isKeyword(tok, 'LATERAL') || isKeyword(tok, 'ONLY')) {
        i++;
        continue;
      }
      if (tok.type === 'punct' && tok.value === '(') {
        const close = findMatchingParen(tokens, i);
        const inner = unwrapOuterParens(tokens.slice(i + 1, close));
        const { alias, next } = parseOptionalAlias(tokens, close + 1);
        if (isQueryStart(inner[0])) {
          const sub = analyzeSqlScope(inner, cteNames);
          if (sub.locksWorkspacesForUpdate) locksWorkspacesForUpdate = true;
          if (sub.selectsFromWorkspaces) {
            hasWsSource = true;
            wsTargets.add(alias ?? 'workspaces');
          }
        } else {
          const sub = analyzeSqlScope(
            [SYNTHETIC_FROM_TOKEN, ...inner],
            cteNames
          );
          if (sub.locksWorkspacesForUpdate) locksWorkspacesForUpdate = true;
          if (sub.selectsFromWorkspaces) {
            hasWsSource = true;
            if (alias) {
              wsTargets.add(alias);
            } else {
              for (const t of sub.wsTargets) wsTargets.add(t);
            }
          }
        }
        expectTableItem = false;
        i = next;
        continue;
      }
      const qn = parseQualifiedName(tokens, i);
      if (qn) {
        const isShadowedByCte = qn.schema === null && cteNames.has(qn.name);
        const isWorkspaces =
          !isShadowedByCte &&
          qn.name === 'workspaces' &&
          (qn.schema === null || qn.schema === 'public');
        const { alias, next } = parseOptionalAlias(tokens, qn.next);
        if (isWorkspaces) {
          hasWsSource = true;
          wsTargets.add(alias ?? 'workspaces');
        }
        expectTableItem = false;
        i = next;
        continue;
      }
      expectTableItem = false;
    }

    if (tok.type === 'punct' && tok.value === '(') {
      const close = findMatchingParen(tokens, i);
      const sub = analyzeSqlScope(tokens.slice(i + 1, close), cteNames);
      if (sub.locksWorkspacesForUpdate) locksWorkspacesForUpdate = true;
      i = close + 1;
      continue;
    }

    if (isKeyword(tok, 'FOR')) {
      const lockClause = matchForLockClause(tokens, i);
      if (lockClause) {
        i = lockClause.next;
        let hasOf = false;
        const ofTargets = [];
        if (isKeyword(tokens[i], 'OF')) {
          hasOf = true;
          i++;
          while (i < n) {
            const target = parseQualifiedName(tokens, i);
            if (!target) break;
            ofTargets.push(target.name);
            i = target.next;
            if (tokens[i]?.type === 'punct' && tokens[i].value === ',') {
              i++;
              continue;
            }
            break;
          }
        }
        if (isKeyword(tokens[i], 'NOWAIT')) {
          i++;
        } else if (
          isKeyword(tokens[i], 'SKIP') &&
          isKeyword(tokens[i + 1], 'LOCKED')
        ) {
          i += 2;
        }
        if (
          lockClause.isForUpdate &&
          hasWsSource &&
          (!hasOf || ofTargets.some(t => wsTargets.has(t)))
        ) {
          locksWorkspacesForUpdate = true;
        }
        continue;
      }
    }

    i++;
  }

  return {
    locksWorkspacesForUpdate,
    selectsFromWorkspaces: hasWsSource,
    wsTargets,
  };
}

export function countWorkspacesForUpdateStatements(sql) {
  const tokens = tokenizeSql(sql);
  let count = 0;
  for (const stmt of splitTopLevelStatements(tokens)) {
    if (analyzeSqlScope(stmt).locksWorkspacesForUpdate) count++;
  }
  return count;
}

export function sqlLocksWorkspacesForUpdate(sql) {
  return countWorkspacesForUpdateStatements(sql) > 0;
}

const PG_LOCK_ORDER_MARKER_PREFIX = /^\/\/\s*pg-lock-order\b(.*)$/;
const PG_LOCK_ORDER_EXPECTED = ': delete-only FOR UPDATE';

export function checkPgLockOrderSource(source, path = '<input>') {
  const problems = [];
  const text = stripCfgTestItems(source, { keepComments: true });
  const lines = text.split('\n');
  const { lineComments, stringLiterals } = lexRustProduction(text);

  const availableMarkers = new Set();
  for (const comment of lineComments) {
    const m = PG_LOCK_ORDER_MARKER_PREFIX.exec(comment.text);
    if (!m) continue;
    if (m[1].trim() !== PG_LOCK_ORDER_EXPECTED) {
      problems.push(
        `${path}:${comment.line}: expected "// pg-lock-order: delete-only FOR UPDATE"`
      );
    } else {
      availableMarkers.add(comment.line);
    }
  }

  for (const lit of stringLiterals) {
    const lockCount = countWorkspacesForUpdateStatements(lit.content);
    for (let k = 0; k < lockCount; k++) {
      let guardedBy = null;
      for (let ln = lit.line - 1; ln >= Math.max(1, lit.line - 8); ln--) {
        if (availableMarkers.has(ln)) {
          guardedBy = ln;
          break;
        }
        const trimmed = lines[ln - 1].trim();
        if (trimmed === '') break;
        if (!trimmed.startsWith('//') && /[;{}]/.test(trimmed)) break;
      }
      if (guardedBy !== null) {
        availableMarkers.delete(guardedBy);
      } else {
        problems.push(
          `${path}:${lit.line}: workspaces FOR UPDATE requires "// pg-lock-order: delete-only FOR UPDATE" above the query (use FOR NO KEY UPDATE on non-delete paths)`
        );
      }
    }
  }

  for (const ln of availableMarkers) {
    problems.push(
      `${path}:${ln}: unused "// pg-lock-order: delete-only FOR UPDATE" marker without a workspaces FOR UPDATE query`
    );
  }

  return problems;
}
