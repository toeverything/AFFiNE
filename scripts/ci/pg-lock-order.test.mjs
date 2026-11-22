import assert from 'node:assert/strict';
import test from 'node:test';

import {
  checkPgLockOrderSource,
  countWorkspacesForUpdateStatements,
  sqlLocksWorkspacesForUpdate,
} from './pg-lock-order.mjs';

void test('sqlLocksWorkspacesForUpdate table-driven cases', () => {
  const cases = [
    // Positive detections (must return true)
    {
      name: 'single-line FOR UPDATE',
      sql: 'SELECT id FROM workspaces WHERE id = $1 FOR UPDATE',
      expected: true,
    },
    {
      name: 'multi-line schema-qualified with alias',
      sql: `
        SELECT id
        FROM public.workspaces w
        WHERE w.id = $1
        FOR UPDATE
      `,
      expected: true,
    },
    {
      name: 'double-quoted workspaces identifier',
      sql: 'SELECT id FROM "workspaces" WHERE id = $1 FOR UPDATE',
      expected: true,
    },
    {
      name: 'double-quoted schema and table',
      sql: `
        SELECT id FROM "public"."workspaces" AS w
        WHERE w.id = $1 FOR UPDATE OF w
      `,
      expected: true,
    },
    {
      name: 'FROM ONLY workspaces',
      sql: 'SELECT id FROM ONLY workspaces WHERE id = $1 FOR UPDATE',
      expected: true,
    },
    {
      name: 'trailing block comment after FOR UPDATE',
      sql: 'SELECT id FROM workspaces WHERE id = $1 FOR UPDATE /* lock */',
      expected: true,
    },
    {
      name: 'multiple lock clauses with FOR UPDATE OF w first',
      sql: `
        SELECT w.id FROM workspaces w
        JOIN users u ON u.id = w.id
        FOR UPDATE OF w FOR KEY SHARE OF u
      `,
      expected: true,
    },
    {
      name: 'multiple lock clauses with FOR UPDATE OF w second',
      sql: `
        SELECT w.id FROM workspaces w
        JOIN users u ON u.id = w.id
        FOR KEY SHARE OF u FOR UPDATE OF w
      `,
      expected: true,
    },
    {
      name: 'derived table in FROM propagates outer FOR UPDATE',
      sql: `
        SELECT id FROM (SELECT id FROM workspaces WHERE id = $1) w
        FOR UPDATE
      `,
      expected: true,
    },
    {
      name: 'double-parenthesized derived table propagates FOR UPDATE',
      sql: `
        SELECT id FROM ((SELECT id FROM workspaces WHERE id = $1)) w
        FOR UPDATE
      `,
      expected: true,
    },
    {
      name: 'derived table in FROM with explicit FOR UPDATE OF alias',
      sql: `
        SELECT id FROM (SELECT id FROM workspaces WHERE id = $1) w
        JOIN users u ON u.id = w.id
        FOR UPDATE OF w
      `,
      expected: true,
    },
    {
      name: 'grouped JOIN tree with FOR UPDATE OF w',
      sql: `
        SELECT w.id
        FROM (workspaces w JOIN workspace_members m ON m.workspace_id = w.id)
        WHERE w.id = $1
        FOR UPDATE OF w
      `,
      expected: true,
    },
    {
      name: 'grouped JOIN tree with bare FOR UPDATE',
      sql: `
        SELECT w.id
        FROM (workspaces w JOIN workspace_members m ON m.workspace_id = w.id)
        WHERE w.id = $1
        FOR UPDATE
      `,
      expected: true,
    },
    {
      name: 'CTE body itself locks workspaces FOR UPDATE',
      sql: `
        WITH locked AS (
          SELECT id FROM workspaces WHERE id = $1 FOR UPDATE
        )
        SELECT id FROM locked
      `,
      expected: true,
    },
    {
      name: 'schema-qualified public.workspaces bypasses CTE shadowing',
      sql: `
        WITH workspaces AS (SELECT id FROM users)
        SELECT id FROM public.workspaces FOR UPDATE
      `,
      expected: true,
    },
    // Negative cases (must return false)
    {
      name: 'FOR NO KEY UPDATE is allowed',
      sql: 'SELECT id FROM workspaces WHERE id = $1 FOR NO KEY UPDATE',
      expected: false,
    },
    {
      name: 'FOR KEY SHARE is allowed',
      sql: 'SELECT id FROM workspaces WHERE id = $1 FOR KEY SHARE',
      expected: false,
    },
    {
      name: 'block comment containing FROM workspaces is ignored',
      sql: `
        /* FROM workspaces */
        SELECT id FROM users WHERE id = $1 FOR UPDATE
      `,
      expected: false,
    },
    {
      name: 'FOR UPDATE OF other table only',
      sql: `
        SELECT u.id FROM workspaces w
        JOIN users u ON u.id = w.id
        FOR UPDATE OF u FOR KEY SHARE OF w
      `,
      expected: false,
    },
    {
      name: 'grouped JOIN tree with FOR UPDATE OF other alias',
      sql: `
        SELECT u.id
        FROM (workspaces w JOIN users u ON u.id = w.id)
        WHERE w.id = $1
        FOR UPDATE OF u
      `,
      expected: false,
    },
    {
      name: 'EXISTS subquery in SELECT list is isolated from FOR UPDATE',
      sql: `
        SELECT
          NOT EXISTS (
            SELECT 1 FROM workspaces workspace WHERE workspace.sid <= 10
          ) AS workspaces_seeded
        FROM search_projection.generations generation
        WHERE generation.id = $1
        FOR UPDATE
      `,
      expected: false,
    },
    {
      name: 'WHERE EXISTS subquery is isolated from FOR UPDATE',
      sql: `
        SELECT id FROM users u
        WHERE EXISTS (SELECT 1 FROM workspaces w WHERE w.id = u.id)
        FOR UPDATE
      `,
      expected: false,
    },
    {
      name: 'WITH CTE is isolated from outer FOR UPDATE',
      sql: `
        WITH w AS (SELECT id FROM workspaces WHERE id = $1)
        SELECT id FROM users FOR UPDATE
      `,
      expected: false,
    },
    {
      name: 'WITH CTE shadows unqualified workspaces table',
      sql: `
        WITH workspaces AS (SELECT id FROM users)
        SELECT id FROM workspaces FOR UPDATE
      `,
      expected: false,
    },
    {
      name: 'separate statements split by semicolon',
      sql: `
        SELECT id FROM workspaces WHERE id = $1;
        SELECT id FROM users WHERE id = $2 FOR UPDATE
      `,
      expected: false,
    },
  ];

  for (const tc of cases) {
    assert.equal(
      sqlLocksWorkspacesForUpdate(tc.sql),
      tc.expected,
      `sqlLocksWorkspacesForUpdate failed for: ${tc.name}`
    );
  }

  const multiStmtSql = `
    SELECT id FROM workspaces WHERE id = $1 FOR UPDATE;
    SELECT id FROM workspaces WHERE id = $2 FOR UPDATE
  `;
  assert.equal(countWorkspacesForUpdateStatements(multiStmtSql), 2);
});

void test('checkPgLockOrderSource Rust lexical and marker rules', () => {
  const cases = [
    {
      name: 'marked single-line delete query passes',
      source: `
fn del() {
  // pg-lock-order: delete-only FOR UPDATE
  let _ = sqlx::query("SELECT id FROM workspaces WHERE id = $1 FOR UPDATE");
}
`,
      expectedCount: 0,
    },
    {
      name: 'marked multi-line raw string delete query passes',
      source: `
fn del() {
  // pg-lock-order: delete-only FOR UPDATE
  let _ = sqlx::query(
    r#"SELECT id
       FROM workspaces
       WHERE id = $1
       FOR UPDATE"#,
  );
}
`,
      expectedCount: 0,
    },
    {
      name: 'unmarked single-line query fails',
      source: `
fn bad() {
  let _ = sqlx::query("SELECT id FROM workspaces WHERE id = $1 FOR UPDATE");
}
`,
      expectedCount: 1,
      expectedMatch: /workspaces FOR UPDATE requires/,
    },
    {
      name: 'escaped quotes in regular string are unescaped and caught',
      source: `
fn bad() {
  let _ = sqlx::query(
    "SELECT id FROM \\"workspaces\\" WHERE id = $1 FOR UPDATE",
  );
}
`,
      expectedCount: 1,
      expectedMatch: /workspaces FOR UPDATE requires/,
    },
    {
      name: 'escaped newline in regular string is unescaped and caught',
      source: `
fn bad() {
  let _ = sqlx::query(
    "SELECT id FROM workspaces WHERE id = $1\\nFOR UPDATE",
  );
}
`,
      expectedCount: 1,
      expectedMatch: /workspaces FOR UPDATE requires/,
    },
    {
      name: 'marker inside block comment cannot guard query',
      source: `
fn bad() {
  /*
  // pg-lock-order: delete-only FOR UPDATE
  */
  let _ = sqlx::query("SELECT id FROM workspaces WHERE id = $1 FOR UPDATE");
}
`,
      expectedCount: 1,
      expectedMatch: /workspaces FOR UPDATE requires/,
    },
    {
      name: 'marker text inside raw string is not treated as orphan marker',
      source: `
fn ok() {
  let _doc = r#"
// pg-lock-order: delete-only FOR UPDATE
"#;
}
`,
      expectedCount: 0,
    },
    {
      name: 'single marker cannot guard two queries in one expression',
      source: `
fn bad() {
  // pg-lock-order: delete-only FOR UPDATE
  let _pair = (
    sqlx::query("SELECT id FROM workspaces WHERE id = $1 FOR UPDATE"),
    sqlx::query("SELECT id FROM workspaces WHERE id = $2 FOR UPDATE"),
  );
}
`,
      expectedCount: 1,
      expectedMatch: /workspaces FOR UPDATE requires/,
    },
    {
      name: 'single marker cannot guard two statements in one literal',
      source: `
fn bad() {
  // pg-lock-order: delete-only FOR UPDATE
  let _ = sqlx::raw_sql(
    "SELECT id FROM workspaces WHERE id = $1 FOR UPDATE; SELECT id FROM workspaces WHERE id = $2 FOR UPDATE",
  );
}
`,
      expectedCount: 1,
      expectedMatch: /workspaces FOR UPDATE requires/,
    },
    {
      name: 'orphan marker fails',
      source: `
fn bad() {
  // pg-lock-order: delete-only FOR UPDATE
  let _ = sqlx::query(
    "SELECT id FROM workspaces WHERE id = $1 FOR NO KEY UPDATE",
  );
}
`,
      expectedCount: 1,
      expectedMatch:
        /unused "\/\/ pg-lock-order: delete-only FOR UPDATE" marker/,
    },
    {
      name: 'cfg(test) block is ignored',
      source: `
#[cfg(test)]
mod tests {
  fn t() {
    let _ = sqlx::query("SELECT id FROM workspaces WHERE id = $1 FOR UPDATE");
  }
}
`,
      expectedCount: 0,
    },
  ];

  for (const tc of cases) {
    const problems = checkPgLockOrderSource(tc.source, 'test.rs');
    assert.equal(
      problems.length,
      tc.expectedCount,
      `checkPgLockOrderSource mismatch for "${tc.name}": ${problems.join('; ')}`
    );
    if (tc.expectedMatch) {
      assert.match(
        problems[0],
        tc.expectedMatch,
        `error text mismatch for "${tc.name}"`
      );
    }
  }
});
