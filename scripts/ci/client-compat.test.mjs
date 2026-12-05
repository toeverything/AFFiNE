import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { checkNormalDependencies, checkWireSources } from './client-compat.mjs';

void test('the source gate rejects protocol syntax and untracked or duplicate markers', () => {
  for (const source of [
    '"space:load-doc"',
    'SocketIoPacket',
    'EngineIoOutput',
    '"/graphql"',
    '"affine_session"',
    '"x-affine-version"',
    '"/api/auth/sign-in"',
    '"/api/oauth/start"',
    '"affine_csrf_token"',
    '"x-affine-client-kind"',
    '"x-affine-refresh-attempt"',
  ]) {
    for (const [suffix, docs, errors] of [
      ['', '', 1],
      [' // compat(client-0275): old-wire', '', 1],
      [' // compat(client-0275): old-wire', '### old-wire', 0],
    ]) {
      const result = checkWireSources([['core.rs', source + suffix]], docs);
      assert.equal(result.errors.length, errors, source + suffix);
    }
  }
  const source = '"space:x" // compat(client-0275): duplicate';
  assert.equal(
    checkWireSources([['core.rs', `${source}\n${source}`]], '### duplicate')
      .errors.length,
    1
  );
});

void test('the source gate rejects upstream collaboration GraphQL documents', () => {
  const directory = new URL(
    '../../packages/common/graphql/src/graphql/',
    import.meta.url
  );
  for (const file of [
    'doc-role-permissions.gql',
    'get-invite-info.gql',
    'get-member-count-by-workspace-id.gql',
    'get-workspace-page-by-id.gql',
    'get-workspace-public-pages.gql',
    'histories.gql',
    'leave-workspace.gql',
    'public-page.gql',
    'recover-doc.gql',
    'revoke-member-permission.gql',
    'revoke-public-page.gql',
    'workspace-intive-by-emails.gql',
    'workspace-invite-accept-by-invite-id.gql',
    'workspace-invite-link.gql',
    'workspace-invite-revoke-link.gql',
    'workspace-role-permissions.gql',
    'workspace-team-approve.gql',
    'workspace-team-grant.gql',
  ]) {
    const source = readFileSync(new URL(file, directory), 'utf8');
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.notEqual(errors.length, 0, file);
  }
});

void test('the source gate confines collaboration wire syntax to the adapter', () => {
  const operations = [
    'recoverDoc',
    'publishDoc',
    'revokePublicDoc',
    'inviteMembers',
    'grantMember',
    'revokeMember',
    'createInviteLink',
    'revokeInviteLink',
  ];
  const namedOperations = [
    ...operations,
    'approveMember',
    'leaveWorkspace',
    'listHistories',
  ];

  for (const [source, expectedErrors] of [
    ...['public-docs/a', 'histories/b', 'root-doc', 'blobs/key'].map(tail => [
      `"/api/workspaces/ws/${tail}"`,
      1,
    ]),
    ['"publish-mode"', 1],
    ...namedOperations.flatMap(operation => [
      [`"mutation ${operation} { id }"`, 1],
      [`"query \t${operation} { id }"`, 1],
    ]),
    ...operations.map(operation => [`"${operation} ($id)"`, 1]),
    ['getInviteInfo(inviteId: $inviteId) {', 1],
    ['acceptInviteById(workspaceId: $workspaceId, inviteId: $inviteId)', 1],
    ['approveMember(workspaceId: $workspaceId, userId: $userId)', 1],
    ['leaveWorkspace(workspaceId: $workspaceId)', 1],
    ['histories(guid: $pageDocId, take: $take, before: $before) {', 1],
    ['members(skip: $skip, take: $take, query: $query) {', 1],
    ['inviteLink { link expireTime }', 1],
    ['publicDocs { id mode }', 1],
    ['"/workspace/ws/doc"', 0],
    ['"/api/workspaces-v2/ws/histories/id"', 0],
    ['"publish-modes"', 0],
    ['"query publishDocPreview { id }"', 0],
    ['"republishDoc($id)"', 0],
    ['fn publish_doc(mode: PublicDocViewMode) {}', 0],
    ['fn approve_member(user_id: &MemberUserId) {}', 0],
    ['fn archive_before_recover(entry: &DocHistoryEntry) {}', 0],
    ['fn list_doc_histories(before_ms: Option<i64>) {}', 0],
    ['fn get_invite_link() -> Option<InviteLinkInfo> {}', 0],
    ['fn members(&self) -> Vec<WorkspaceMember> {}', 0],
    ['fn histories(before: Option<i64>) -> DocHistoryPage {}', 0],
    ['struct InvitePreview { status: Option<MemberInviteStatus> }', 0],
  ]) {
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.equal(errors.length, expectedErrors, source);
  }
});

void test('the graph gate follows transitive normal edges for each platform', () => {
  const members = [
    'affine-store',
    'affine-client',
    'affine-desktop',
    'affine-mobile',
    'blocksuite-playground-doc',
    'blocksuite-editor',
    'playground',
    'blocksuite-preview',
    'affine-compat-v027',
  ];
  for (const [name, kind, wasm, errors] of [
    ['affine-compat-v027', null, false, 1],
    ['affine-compat-v027', null, true, 1],
    ['affine-compat-v027', 'dev', false, 0],
    ['affine-compat-v027', 'build', true, 0],
    ['tokio', null, false, 0],
    ['tokio', null, true, 1],
    ['reqwest', null, true, 1],
    ['hyper', null, true, 1],
    ['rustls', null, true, 1],
    ...['graphql_client', 'tokio-tungstenite', 'openssl', 'native-tls'].map(
      name => [name, null, true, 1]
    ),
  ]) {
    const edge = (pkg, kind) => ({ pkg, dep_kinds: [{ kind }] });
    const packages = [...new Set([...members, 'indirect', name])].map(id => ({
      id,
      name: id,
    }));
    const nodes = packages.map(({ id }) => ({
      id,
      deps:
        id === 'affine-store'
          ? [edge('indirect', null)]
          : id === 'indirect'
            ? [edge(name, kind)]
            : [],
    }));
    const actual = checkNormalDependencies(
      { packages, workspace_members: members, resolve: { nodes } },
      wasm
    );
    assert.equal(actual.length, errors, [name, kind, wasm].join(','));
  }
});
