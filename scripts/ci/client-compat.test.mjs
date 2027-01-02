import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { test } from 'node:test';

import {
  checkAdminAllowlistSources,
  checkNormalDependencies,
  checkWireSources,
  checkZeroAiSources,
  checkZeroAiWorkspaceCoverage,
  zeroAiLocaleFile,
} from './client-compat.mjs';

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
    'comment-change-list.gql',
    'comment-create.gql',
    'comment-delete.gql',
    'comment-list.gql',
    'comment-reply-create.gql',
    'comment-reply-delete.gql',
    'comment-reply-update.gql',
    'comment-resolve.gql',
    'comment-update.gql',
    'list-notifications.gql',
    'read-all-notifications.gql',
    'read-notification.gql',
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

void test('the source gate rejects assistant wire paths, events, and GraphQL documents', () => {
  for (const source of [
    '"/api/copilot/chat/session/stream"',
    '"copilot.delegated.tool.requested"',
    '"mutation createCopilotSession($options: CreateChatSessionInput!) {"',
    '"query copilotQuota {"',
    '"query getTranscriptTask($workspaceId: String!) {"',
    '"mutation addWorkspaceArtifact($workspaceId: String!) {"',
    '"query getAllWorkspaceEmbeddingIgnoredDocs($workspaceId: String!) {"',
  ]) {
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.equal(errors.length, 1, source);
  }
  const directory = new URL(
    '../../packages/common/graphql/src/graphql/',
    import.meta.url
  );
  const documents = readdirSync(directory).filter(
    entry => entry.startsWith('copilot-') && entry.endsWith('.gql')
  );
  assert.ok(documents.length > 0, 'assistant GraphQL documents');
  for (const entry of documents) {
    const source = readFileSync(new URL(entry, directory), 'utf8');
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.notEqual(errors.length, 0, entry);
  }
});

void test('the source gate rejects administration wire syntax', () => {
  for (const source of [
    '"/api/setup/create-admin-user"',
    '"query serverSetup { serverConfig { version type initialized } }"',
    '"query appConfig { appConfig appConfigMetadata }"',
    '"mutation updateAppConfig($updates: [UpdateAppConfigInput!]!) {"',
    '"query listUsers($filter: ListUserInput!) {"',
    'users(filter: $filter) { id }',
    'banUser(id: $id) { id disabled }',
    'updateUserFeatures(id: $userId, features: $features)',
    'sendTestEmail(config: $config)',
    'rotateAuthSigningKey(expectedActiveKeyId: $id)',
    '... on UserImportFailedType { email error }',
    'availableUpgrade { version url }',
    'summary { retryWait }',
  ]) {
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.equal(errors.length, 1, source);
  }
  for (const source of [
    'fn create_user(&mut self, user: &NewUser) {}',
    "fn delete_user<'a>(&'a mut self, user_id: &'a str) {}",
    'let users = page.users;',
    'pub available_upgrade: Option<ServerRelease>,',
  ]) {
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.equal(errors.length, 0, source);
  }
  const directory = new URL(
    '../../packages/common/graphql/src/graphql/admin/',
    import.meta.url
  );
  for (const file of [
    'admin-mail-deliveries.gql',
    'admin-server-config.gql',
    'auth-signing-keys.gql',
    'change-password-url.gql',
    'config.gql',
    'create-user.gql',
    'delete-user.gql',
    'disable-user.gql',
    'enable-user.gql',
    'get-user-by-email.gql',
    'import-users.gql',
    'list-users.gql',
    'rotate-auth-signing-key.gql',
    'send-test-email.gql',
    'update-account-features.gql',
    'update-account.gql',
    'update-config.gql',
    'validate-config.gql',
  ]) {
    const source = readFileSync(new URL(file, directory), 'utf8');
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.notEqual(errors.length, 0, file);
  }
});

void test('the administration allowlist gate rejects private setting groups', () => {
  for (const [source, errors] of [
    ['("payment", "enabled", AdminField::Payment),', 1],
    ['let ga = at(config, "telemetry", "ga4.apiSecret");', 1],
    ['struct CaptchaConfig;', 1],
    ['"metrics.enabled"', 1],
    ['"crypto.privateKey"', 1],
    ['let groups = UNKNOWN_CONFIG_GROUPS;', 1],
    ['("mailer", "SMTP.host", AdminField::SmtpHost),', 0],
    ['("storages", "blob.storage", AdminField::ObjectStorage),', 0],
    ['indexer_endpoint: Option<String>,', 0],
  ]) {
    assert.equal(
      checkAdminAllowlistSources([['admin.rs', source]]).length,
      errors,
      source
    );
  }
});

void test('the zero assistant gate rejects assistant terms and allows lookalike words', () => {
  for (const [source, errors] of [
    ['use copilot_client::Session;', 1],
    ['let panel = CopilotPanel::new();', 1],
    ['const LLM_PROVIDER: &str = "x";', 1],
    ['fn llm_request() {}', 1],
    ['struct LlmClient;', 1],
    ['struct LLMProvider;', 1],
    ['let client = LLMClient::new();', 1],
    ['// Supports multiple LLMs', 1],
    ['struct OpenAILLMBackend;', 1],
    ['struct AIChatBlock;', 1],
    ['const AI_CHAT_BLOCK: &str = "x";', 1],
    ['affine-ai = { path = "../ai" }', 1],
    ['use affine_ai::Panel;', 1],
    ['"embed-ai-chat"', 1],
    ['let ai_chat = 1;', 1],
    ['fn open_ai_chat() {}', 1],
    ['fn email_chat() {}', 0],
    ['openAiChat();', 1],
    ['let wall_ms = 1;', 0],
    ['const receiptPollMs = 50;', 0],
    ['SQLITE_OPEN_FULLMUTEX', 0],
    ['nativeShellMountWorkspaces', 0],
    ['"Aggiungi ai preferiti"', 0],
    ['"Allmänt"', 0],
    ['"Allmän information"', 0],
    ['const MAIL_CHAT: u8 = 0;', 0],
    ['"affine-air"', 0],
    ['("--affine-ai-empty-shadow", &[', 1],
  ]) {
    assert.equal(
      checkZeroAiSources([['core.rs', source]]).length,
      errors,
      source
    );
  }
});

void test('the zero assistant gate honors explicit file exemptions without hiding other terms', () => {
  for (const [source, errors] of [
    ['("--affine-ai-empty-shadow", &[', 0],
    ['("--affine-ai-empty-shadow", "copilot")', 1],
  ]) {
    assert.equal(
      checkZeroAiSources([['packages/ui/tokens/tokens.rs', source]]).length,
      errors,
      source
    );
  }
});

void test('the zero assistant gate reads the locale files of text catalogs only', () => {
  for (const [path, read] of [
    ['packages/common/i18n/locales/en.json', true],
    ['packages/common/i18n/locales/zh-HK.json', true],
    ['packages\\common\\i18n\\locales\\ja.json', true],
    ['blocksuite/crates/oracle/style-oracle.json', false],
    ['packages/common/i18n/locales/nested/en.json.bak', false],
  ]) {
    assert.equal(zeroAiLocaleFile.test(path), read, path);
  }
});

void test('the zero assistant gate rejects client workspace members outside zeroAiRoots', () => {
  const manifest =
    '[workspace]\ndefault-members = ["client"]\nmembers = ["client", "new-unscanned-crate"]\n';
  const errors = checkZeroAiWorkspaceCoverage(manifest);
  assert.equal(errors.length, 1);
  assert.match(errors[0], /packages\/frontend\/new-unscanned-crate/);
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

void test('the source gate rejects comment and notification fields, aliases, and includes', () => {
  for (const source of [
    'workspace { threads: comments(docId: $id, pagination: $page) { totalCount } }',
    'workspace { changes: commentChanges(docId: $id, pagination: $page) { totalCount } }',
    'currentUser { notifications(pagination: $page) { totalCount } }',
    'mutation alias { result: readAllNotifications }',
    'mutation alias { result: updateReply(input: $input) }',
    'enum CommentChangeAction { update delete }',
    'edges { node }',
    'node { action }',
    'include_str!("../graphql/comment-list.gql")',
    'include_str!("../graphql/read-all-notifications.gql")',
  ]) {
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.equal(errors.length, 1, source);
  }
  for (const source of [
    'fn list_comment_changes() -> Page<CommentChange> {}',
    'fn read_all_notifications() -> bool {}',
    'for edge in edges { process(edge); }',
    'format!("node {id} references missing child {child}")',
  ]) {
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.equal(errors.length, 0, source);
  }
});

void test('the source gate rejects comment and notification DTOs and operation strings in client', () => {
  for (const path of [
    'packages/frontend/client/src/remote/imported.rs',
    'packages/frontend/client/tests/imported.rs',
  ]) {
    for (const source of [
      'const OP: &str = "listCommentChanges";',
      'const OP: &str = "readAllNotifications";',
      'struct ImportedPage { edges: Vec<ImportedEdge>, page_info: PageInfo }',
      'struct ImportedEdge { cursor: String, node: Comment }',
      'struct MultilineEdge {\n    cursor: String,\n    node: Comment,\n}',
      'struct MultilinePage {\n    pub edges: Vec<ImportedEdge>,\n    pub page_info: PageInfo,\n}',
      '#[serde(rename = "edges")]',
      'let item = data.get("node");',
      'let item = data["edges"][0]["node"];',
      'edges { node { id } }',
    ]) {
      const { errors } = checkWireSources(
        [[path, source + ' // compat(client-0275): old-wire']],
        '### old-wire'
      );
      assert.equal(errors.length, 1, source);
    }
  }
  const domain = [
    [
      'packages/frontend/client/src/links.rs',
      'fn add_edges(edges: Vec<DocRefEdge>) {}',
    ],
    [
      'packages/frontend/client/src/links.rs',
      'struct GraphEdgeList { pub(crate) edges: Vec<DocRefEdge> }',
    ],
    ['packages/frontend/client/src/domain/mod.rs', '    node: FolderNode,'],
    ['blocksuite/crates/doc/src/clone.rs', '    node: ClonedBlock,'],
    [
      'packages/frontend/client/src/domain/mod.rs',
      'fn upsert_folder(node: FolderNode) {}',
    ],
  ];
  assert.deepEqual(checkWireSources(domain, '').errors, []);
});

void test('the graph gate follows transitive normal edges for each platform', () => {
  const members = [
    'ui-i18n',
    'affine-i18n',
    'affine-store',
    'affine-client',
    'affine-desktop',
    'affine-mobile',
    'blocksuite-playground-doc',
    'blocksuite-editor',
    'playground',
    'blocksuite-preview',
    'telemetry',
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

void test('the source gate confines account and workspace settings wire syntax to the adapter', () => {
  for (const [source, expectedErrors] of [
    ['"query getUserSettings { currentUser { id } }"', 1],
    ['"mutation updateUserSettings($input: X) { id }"', 1],
    ['"mutation sendChangePasswordEmail($callbackUrl: String!) { id }"', 1],
    ['"mutation sendVerifyEmail($callbackUrl: String!) { id }"', 1],
    ['"mutation deleteAccount { deleteAccount { success } }"', 1],
    ['"query listBlobs($workspaceId: String!) { id }"', 1],
    ['updateSettings(input: $input)', 1],
    ['uploadAvatar(avatar: $avatar) { id }', 1],
    ['updateWorkspace(input: $input) { id }', 1],
    ['deleteBlob(workspaceId: $workspaceId, key: $key)', 1],
    ['workspace(id: $id) { enableSharing enableUrlPreview }', 1],
    ['settings { receiveMentionEmail }', 1],
    ['quota { usedStorageQuota }', 1],
    ['fn update_user_settings(patch: UserSettingsPatch) {}', 0],
    ['fn upload_avatar(mime: &str, bytes: Vec<u8>) {}', 0],
    ['fn delete_account(scope: &AccountScope) {}', 0],
    [
      'struct WorkspaceSharing { sharing_enabled: bool, url_preview_enabled: bool }',
      0,
    ],
    ['fn list_workspace_blobs() -> Vec<ManagedBlob> {}', 0],
  ]) {
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.equal(errors.length, expectedErrors, source);
  }
});

void test('the source gate confines billing and license wire syntax to the adapter', () => {
  for (const [source, expectedErrors] of [
    ['"query serverCapabilities { serverConfig { type } }"', 1],
    ['"query prices { prices { plan } }"', 1],
    ['"query getAccountBilling($take: Int!, $skip: Int!) { id }"', 1],
    ['"query getWorkspaceBilling($workspaceId: String!) { id }"', 1],
    ['"query getLicense($workspaceId: String!) { id }"', 1],
    ['"mutation createCustomerPortal { createCustomerPortal }"', 1],
    [
      '"mutation createSelfhostCustomerPortal($workspaceId: String!) { createSelfhostWorkspaceCustomerPortal(workspaceId: $workspaceId) }"',
      1,
    ],
    [
      '"mutation activateLicense($workspaceId: String!, $license: String!) { activateLicense(workspaceId: $workspaceId, license: $license) { quantity } }"',
      1,
    ],
    [
      '"mutation installLicense($workspaceId: String!, $license: Upload!) { installLicense(workspaceId: $workspaceId, license: $license) { quantity } }"',
      1,
    ],
    [
      '"mutation deactivateLicense($workspaceId: String!) { deactivateLicense(workspaceId: $workspaceId) }"',
      1,
    ],
    ['invoices(take: $take, skip: $skip) { amount }', 1],
    ['invoiceCount', 1],
    ['nextBillAt', 1],
    ['iapStore', 1],
    ['lastPaymentError', 1],
    ['lifetimeAmount', 1],
    ['yearlyAmount', 1],
    ['installedAt', 1],
    ['validatedAt', 1],
    ['expiredAt', 1],
    ['canceledAt', 1],
    [
      'fn account_billing(&mut self, scope: &AccountScope, skip: u32, take: u32) {}',
      0,
    ],
    [
      'fn workspace_license(&mut self, scope: &AccountScope, workspace_id: &str) {}',
      0,
    ],
    ['struct WorkspaceBilling { is_team: bool }', 0],
    ['struct ServerCapabilities { has_payment: bool }', 0],
  ]) {
    const { errors } = checkWireSources([['core.rs', source]], '');
    assert.equal(errors.length, expectedErrors, source);
  }
});
