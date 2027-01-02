import { readdirSync, readFileSync } from 'node:fs';
import { join, normalize, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const marker =
  /\/\/ compat\(client-0275\): ([a-z0-9]+(?:-[a-z0-9]+)*)(?:\s*--\s*\S.*)?$/;
const forbiddenWire = [
  /"space:|\b\w*(?:SocketIo|EngineIo)\w*\b|"\/graphql|"affine_session"|"x-affine-version"|"\/api\/(?:auth|oauth)\/|"affine_csrf_token"|"x-affine-(?:client-kind|refresh-attempt)"/,
  /"\/api\/workspaces\/|"publish-mode"/,
  /\b(?:mutation|query)\s+(?:getInviteInfo|getInviteLink|getWorkspaceInviteLink|createInviteLink|revokeInviteLink|acceptInviteByInviteId|acceptInviteById|inviteByEmails|inviteMembers)\b/,
  /\b(?:mutation|query)\s+(?:approveWorkspaceTeamMember|grantWorkspaceTeamMember|revokeMemberPermission|approveMember|grantMember|revokeMember|leaveWorkspace|getMemberCountByWorkspaceId|getWorkspaceRolePermissions|getWorkspaceMembers)\b/,
  /\b(?:mutation|query)\s+(?:getWorkspacePageById|getWorkspacePublicPages|getDocRolePermissions|publishPage|publishDoc|revokePublicPage|revokePublicDoc|listHistory|listHistories|recoverDoc)\b/,
  /\b(?:acceptInviteById|approveMember|createInviteLink|getInviteInfo|getInviteLink|grantMember|inviteMembers|leaveWorkspace|publishDoc|recoverDoc|revokeInviteLink|revokeMember|revokePublicDoc|workspaceRolePermissions)\s*\(/,
  /\b(?:inviteLink|publicDocs)\s*\{/,
  /\b(?:histories|members)\s*\(\s*(?:before|guid|query|skip|take)\s*:\s*[$"\d-]/,
  /\b(?:listComments|listCommentChanges|createComment|updateComment|deleteComment|resolveComment|createReply|updateReply|deleteReply|listNotifications|readNotification|readAllNotifications|CommentChangeAction)\b/,
  /\b(?:comments|commentChanges|notifications)\s*\(\s*(?:docId|pagination)\s*:/,
  /\b(?:edges\s*\{\s*(?:cursor|node)|node\s*\{\s+(?:id|action|content))\b/,
  /include_str!\(\s*"[^"]*\/(?:comment-[^/"]+|(?:list|read(?:-all)?)-notifications?)\.gql"/,
  /\b(?:mutation|query)\s+(?:getUserSettings|updateUserSettings|getAccountSecurity|updateUserProfile|uploadAvatar|removeAvatar|send(?:ChangePassword|SetPassword|Change|Verify)Email|deleteAccount|getWorkspaceQuota|getWorkspaceSharing|updateWorkspaceSharing|listBlobs|deleteBlob)\b/,
  /\b(?:updateSettings|updateProfile|uploadAvatar|updateWorkspace|deleteBlob)\s*\(\s*(?:input|avatar|workspaceId)\s*:/,
  /\b(?:receive(?:Comment|Invitation|Mention)Email|enable(?:Sharing|UrlPreview)|usedStorageQuota|overcapacityMemberCount)\b/,
  /\b(?:mutation|query)\s+(?:serverCapabilities|prices|getAccountBilling|createCustomerPortal|getWorkspaceBilling|getLicense|activateLicense|installLicense|deactivateLicense|createSelfhostCustomerPortal|subscription|invoices|workspaceInvoices|getWorkspaceSubscription)\b/,
  /\b(?:createCustomerPortal|createSelfhostWorkspaceCustomerPortal|activateLicense|installLicense|deactivateLicense)\b|\binvoices\s*\(\s*(?:take|skip)\s*:/,
  /\b(?:nextBillAt|invoiceCount|iapStore|lastPaymentError|lifetimeAmount|yearlyAmount|installedAt|validatedAt|expiredAt|canceledAt)\b/,
  /"\/api\/copilot\/|\bcopilot\.delegated\./,
  /\b(?:mutation|query|subscription)\s+(?:copilot\w*|\w*Copilot\w*|\w*TranscriptTask|\w*WorkspaceArtifacts?|\w*WorkspaceEmbedding\w*)\b/,
  /"\/api\/setup\/|\b(?:mutation|query)\s+(?:serverSetup|adminServerConfig|getCurrentUserFeatures|appConfig|validateConfig|updateAppConfig|listUsers|getUserByEmail|createUser|updateAccount|updateAccountFeatures|disableUser|enableUser|deleteUser|ImportUsers|createChangePasswordUrl|sendTestEmail|authSigningKeys|rotateAuthSigningKey|deleteAuthSigningKey|adminMailDeliveries)\b/,
  /\b(?:users|usersCount|userByEmail|createUser|updateUser|banUser|enableUser|deleteUser|importUsers|updateUserFeatures|createChangePasswordUrl|validateAppConfig|updateAppConfig|sendTestEmail|rotateAuthSigningKey|deleteAuthSigningKey|adminMailDeliveries)\s*\(\s*(?:filter|email|input|id|updates|config|expectedActiveKeyId|userId|callbackUrl|features)\s*:/,
  /\b(?:appConfigMetadata|availableUpgrade|availableUserFeatures|UserImportFailedType|retryWait)\b/,
];

const clientWireFields = [
  /#\[serde\([^)]*rename\s*=\s*"(?:edges|node)"|\.(?:get|index)\(\s*"(?:edges|node)"\s*\)|\[\s*"(?:edges|node)"\s*\]/,
];
const clientRelayStructRe = /\bstruct\s+\w+[^{};]*\{([^{}]*)\}/g;

function stripRustComments(source) {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, match => match.replace(/[^\n]/g, ' '))
    .replace(/\/\/[^\n]*/g, match => ' '.repeat(match.length));
}

const guardedRoots = [
  'packages/common/i18n/src',
  'packages/common/store/src',
  'packages/common/telemetry/src',
  'packages/frontend/client',
  'packages/frontend/desktop/src',
  'packages/frontend/hosts/desktop/src',
  'packages/frontend/mobile/src',
  'packages/ui/i18n/src',
  'blocksuite/crates',
];

// The public client has no assistant features. App roots outside this repository add them
// through the host `entry` features, so these words never occur in the client workspace trees.
const forbiddenAiTerms = [
  /copilot/i,
  /(?<![A-Za-z])llms?(?![a-z])|(?<![A-Z])LLM|AILLM|Llms?(?![a-z])/,
  /(?<![A-Za-z0-9])ai[-_]?chat(?![a-z])|(?<![A-Z])AI[-_]?CHAT(?![A-Z])|(?<![A-Z])AIChat|AiChat|(?<![a-z])aiChat/,
  /(?<![A-Za-z0-9])affine[-_]ai(?![A-Za-z0-9])/,
];
const zeroAiRoots = [
  'packages/common/i18n',
  'packages/common/store',
  'packages/common/telemetry',
  'packages/frontend/block-search',
  'packages/frontend/client',
  'packages/frontend/compat-v027',
  'packages/frontend/legacy-import',
  'packages/frontend/desktop',
  'packages/frontend/mobile',
  'packages/frontend/native-audio',
  'packages/frontend/hosts',
  'packages/ui',
  'blocksuite/crates',
];
// Text that a file may keep, each with the reason. The gate removes it before it checks
// the line, so every other occurrence in the file still fails.
const zeroAiExemptions = [
  {
    path: 'packages/ui/i18n/scripts/generate-i18n.mjs',
    pattern: /^const AI_TEXT_RE = .*$/g,
    reason:
      'the catalog generator rejects locale texts that name an assistant, so its pattern names the terms',
  },
  {
    path: 'packages/ui/tokens/tokens.rs',
    pattern: /"--affine-ai-[a-z-]+"/g,
    reason:
      'extract-tokens.mjs writes the shadow tokens of @toeverything/theme with their CSS names',
  },
];
const zeroAiFiles = [
  'packages/frontend/Cargo.toml',
  'packages/frontend/Cargo.lock',
];
const zeroAiExtensions = [
  '.rs',
  '.toml',
  '.kt',
  '.swift',
  '.h',
  '.js',
  '.mjs',
  '.html',
  '.xml',
  '.plist',
  '.sh',
];
// Text catalogs are JSON. Only the locale files of a catalog are read, so the JSON fixtures
// of other tools (for example `blocksuite/crates/oracle/*.json`) stay out of this gate.
export const zeroAiLocaleFile = /(?:^|[\\/])locales[\\/][^\\/]+\.json$/;

function* sourceFiles(root, extensions) {
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    const path = join(root, entry.name);
    if (
      entry.isDirectory() &&
      !['target', 'node_modules', '.git', 'dist'].includes(entry.name)
    ) {
      yield* sourceFiles(path, extensions);
    } else if (
      entry.isFile() &&
      extensions.some(extension => entry.name.endsWith(extension))
    ) {
      yield path;
    }
  }
}

export function checkZeroAiSources(sources) {
  const errors = [];
  for (const [path, source] of sources) {
    const exemptions = zeroAiExemptions.filter(
      exemption => exemption.path === path.replaceAll('\\', '/')
    );
    source.split('\n').forEach((line, index) => {
      const checked = exemptions.reduce(
        (text, { pattern }) => text.replace(pattern, ''),
        line
      );
      const term = forbiddenAiTerms
        .map(pattern => pattern.exec(checked)?.[0])
        .find(Boolean);
      if (term) {
        errors.push(
          `${path}:${index + 1}: assistant term ${term} is forbidden in the public client`
        );
      }
    });
  }
  return errors;
}

export function checkZeroAiWorkspaceCoverage(
  manifestSource,
  roots = zeroAiRoots
) {
  const match = /^members\s*=\s*\[([\s\S]*?)\]/m.exec(manifestSource);
  if (!match) {
    return ['packages/frontend/Cargo.toml: missing workspace members list'];
  }
  const errors = [];
  for (const [, member] of match[1].matchAll(/"([^"]+)"/g)) {
    const resolved = normalize(join('packages/frontend', member)).replaceAll(
      '\\',
      '/'
    );
    const covered = roots.some(
      root => resolved === root || resolved.startsWith(`${root}/`)
    );
    if (!covered) {
      errors.push(
        `packages/frontend/Cargo.toml: workspace member ${resolved} is not under zeroAiRoots`
      );
    }
  }
  return errors;
}

// The administration ports and their adapter carry a typed allowlist of server settings. The
// setting groups of private editions never occur in them, so no change can expose such a group.
const adminRoots = [
  'packages/frontend/client/src/admin',
  'packages/frontend/compat-v027/src/admin',
];
const forbiddenAdminTerms =
  /payment|telemetry|captcha|metrics|websocket|crypto|throttle|calendar|UNKNOWN_CONFIG_GROUPS/i;

export function checkAdminAllowlistSources(sources) {
  const errors = [];
  for (const [path, source] of sources) {
    source.split('\n').forEach((line, index) => {
      const term = forbiddenAdminTerms.exec(line)?.[0];
      if (term) {
        errors.push(
          `${path}:${index + 1}: setting group ${term} is outside the public administration allowlist`
        );
      }
    });
  }
  return errors;
}

export function checkAdminAllowlist(root) {
  return checkAdminAllowlistSources(
    adminRoots.flatMap(dir =>
      [...sourceFiles(join(root, dir), ['.rs'])].map(path => [
        relative(root, path),
        readFileSync(path, 'utf8'),
      ])
    )
  );
}

export function checkZeroAiBoundary(root) {
  const coverageErrors = checkZeroAiWorkspaceCoverage(
    readFileSync(join(root, 'packages/frontend/Cargo.toml'), 'utf8')
  );
  const paths = [
    ...zeroAiRoots.flatMap(dir => [
      ...sourceFiles(join(root, dir), zeroAiExtensions),
      ...[...sourceFiles(join(root, dir), ['.json'])].filter(path =>
        zeroAiLocaleFile.test(path)
      ),
    ]),
    ...zeroAiFiles.map(file => join(root, file)),
  ];
  return [
    ...coverageErrors,
    ...checkAdminAllowlist(root),
    ...checkZeroAiSources(
      paths.map(path => [relative(root, path), readFileSync(path, 'utf8')])
    ),
  ];
}

export function checkWireSources(sources, backlog) {
  const errors = [];
  const markers = new Map();
  const headings = backlog == null ? null : new Set();
  if (headings) {
    for (const match of backlog.matchAll(/^### (.+)\s*$/gm)) {
      headings.add(match[1].trim());
    }
  }
  for (const [path, source] of sources) {
    const isClient = path
      .replaceAll('\\', '/')
      .startsWith('packages/frontend/client/');
    source.split('\n').forEach((line, index) => {
      const location = `${path}:${index + 1}`;
      const slug = marker.exec(line)?.[1];
      if (slug && markers.has(slug)) {
        errors.push(
          `${location}: marker ${slug} already occurs at ${markers.get(slug)}`
        );
      } else if (slug) {
        markers.set(slug, location);
      }
      const matchesWire = forbiddenWire.some(pattern => pattern.test(line));
      if (
        isClient &&
        (matchesWire || clientWireFields.some(pattern => pattern.test(line)))
      ) {
        errors.push(
          `${location}: legacy wire syntax is forbidden in client core`
        );
      } else if (!slug && matchesWire) {
        errors.push(
          `${location}: legacy wire syntax requires a compatibility marker`
        );
      }
    });
    if (isClient) {
      const stripped = stripRustComments(source);
      for (const match of stripped.matchAll(clientRelayStructRe)) {
        const body = match[1];
        const isRelayEdge =
          /\bcursor\s*:/.test(body) && /\bnode\s*:/.test(body);
        const isRelayPage =
          /\bedges\s*:/.test(body) && /\bpage_info\s*:/.test(body);
        if (isRelayEdge || isRelayPage) {
          const lineNo = stripped.slice(0, match.index).split('\n').length;
          errors.push(
            `${path}:${lineNo}: legacy wire syntax is forbidden in client core`
          );
        }
      }
    }
  }
  if (headings) {
    for (const [slug, location] of markers) {
      if (!headings.has(slug)) {
        errors.push(`${location}: no ablation backlog entry for ${slug}`);
      }
    }
  }
  return { errors, markers };
}

export function checkClientWireBoundary(root, backlog) {
  const sources = guardedRoots.flatMap(dir =>
    [...sourceFiles(join(root, dir), ['.rs'])].map(path => [
      relative(root, path),
      readFileSync(path, 'utf8'),
    ])
  );
  return checkWireSources(sources, backlog);
}

const corePackages = [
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
];
const forbiddenWasm = new Set([
  'reqwest',
  'hyper',
  'rustls',
  'tokio',
  'graphql_client',
  'tokio-tungstenite',
  'openssl',
  'native-tls',
]);

export function checkNormalDependencies(metadata, wasm) {
  const packages = new Map(metadata.packages.map(pkg => [pkg.id, pkg.name]));
  const nodes = new Map(
    metadata.resolve.nodes.map(node => [node.id, node.deps])
  );
  const members = new Map(
    metadata.workspace_members.map(id => [packages.get(id), id])
  );
  const errors = [];

  function visit(from, forbidden) {
    const visited = new Set();
    const pending = [from];
    while (pending.length) {
      const id = pending.pop();
      if (visited.has(id)) continue;
      visited.add(id);
      const name = packages.get(id);
      if (forbidden.has(name)) {
        errors.push(
          `${packages.get(from)} can reach ${name} through normal dependencies`
        );
      }
      for (const dep of nodes.get(id) ?? []) {
        if (dep.dep_kinds.some(edge => edge.kind === null))
          pending.push(dep.pkg);
      }
    }
  }

  for (const name of corePackages) {
    if (!members.has(name)) {
      errors.push(`missing core workspace package ${name}`);
      continue;
    }
    visit(members.get(name), new Set(['affine-compat-v027']));
  }
  if (wasm) {
    for (const id of members.values()) visit(id, forbiddenWasm);
  }
  return errors;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [path, target] = process.argv.slice(2);
  const errors =
    path === '--zero-ai'
      ? checkZeroAiBoundary(fileURLToPath(new URL('../..', import.meta.url)))
      : checkNormalDependencies(
          JSON.parse(readFileSync(path, 'utf8')),
          target === 'wasm32-unknown-unknown'
        );
  for (const error of errors) console.error(error);
  if (errors.length) process.exitCode = 1;
}
