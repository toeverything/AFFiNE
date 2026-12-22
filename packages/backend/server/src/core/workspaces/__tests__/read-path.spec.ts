import test from 'ava';
import { type GraphQLResolveInfo, Kind, parse } from 'graphql';
import Sinon from 'sinon';

import { ActionForbidden } from '../../../base';
import { DEFAULT_WORKSPACE_NAME } from '../../../models';
import { WorkspaceRole } from '../../permission';
import { WorkspaceInvitationResolver } from '../resolvers/invitation';
import { WorkspaceMemberResolver } from '../resolvers/member';
import { WorkspaceResolver } from '../resolvers/workspace';
import { WorkspaceService } from '../service';
import { WorkspaceInviteLinkExpireTime, type WorkspaceType } from '../types';

const none = undefined as never;
const user = { id: 'u-1' } as never;

function resolveInfo(query: string): GraphQLResolveInfo {
  const { definitions } = parse(query);
  const operation = definitions.find(
    node => node.kind === Kind.OPERATION_DEFINITION
  )!;
  return {
    fieldNodes: operation.selectionSet.selections,
    fragments: Object.fromEntries(
      definitions.flatMap(node =>
        node.kind === Kind.FRAGMENT_DEFINITION ? [[node.name.value, node]] : []
      )
    ),
  } as unknown as GraphQLResolveInfo;
}

test('workspace fields batch selected values and fall back for single items', async t => {
  const ids = ['ws-1', 'ws-2'];
  const workspaces = ids.map(
    id => ({ id, public: false, createdAt: new Date() }) as WorkspaceType
  );
  const owner = { id: 'u-1', name: 'Owner', email: 'owner@example.com' };
  const doc = {
    exists: Sinon.stub().resolves(true),
    existsRootDocs: Sinon.stub().resolves(new Set([ids[0]])),
  };
  const workspaceUser = {
    getUserActiveRoles: async () =>
      ids.map(workspaceId => ({ workspaceId, type: WorkspaceRole.Owner })),
    getOwner: Sinon.stub().resolves(owner),
    findOwners: Sinon.stub().resolves(new Map([[ids[0], owner]])),
  };
  const models = {
    doc,
    workspaceUser,
    workspace: { findMany: async () => workspaces },
  } as never;
  const logger = { setContext() {} } as never;
  const resolver = new WorkspaceResolver(
    none,
    none,
    models,
    none,
    none,
    logger
  );
  const members = new WorkspaceMemberResolver(none, none, models, none, none);

  const read = (query: string) => resolver.workspaces(user, resolveInfo(query));
  t.is((await read('query { workspaces { id } }')).length, 2);
  t.true(doc.existsRootDocs.notCalled && workspaceUser.findOwners.notCalled);
  const parents = await read(`
    fragment Fields on WorkspaceType { initialized owner { id } }
    query { workspaces { id ...Fields } }
  `);
  const [first, second] = parents.map(parent => ({ ...parent, members: [] }));
  t.true(doc.existsRootDocs.calledOnceWithExactly(ids));
  t.true(workspaceUser.findOwners.calledOnceWithExactly(ids));
  t.true(await resolver.initialized(first));
  t.false(await resolver.initialized(second));
  t.deepEqual(await members.owner(first), owner);
  await t.throwsAsync(() => members.owner(second), {
    message: 'Workspace owner not found',
  });
  t.true(doc.exists.notCalled && workspaceUser.getOwner.notCalled);

  t.true(await resolver.initialized(workspaces[0]));
  t.deepEqual(await members.owner(workspaces[0]), owner);
  t.true(doc.exists.calledOnceWithExactly(ids[0], ids[0]));
  t.true(workspaceUser.getOwner.calledOnceWithExactly(ids[0]));
});

test('workspace name and invite checks avoid owner and avatar reads', async t => {
  const owner = Sinon.stub().rejects();
  const avatar = Sinon.stub().rejects();
  const content = Sinon.stub().resolves({
    name: 'Normal Workspace',
    avatarKey: 'avatar-key',
  });
  const models = { workspaceUser: { getOwner: owner } } as never;
  const docs = { getWorkspaceContent: content } as never;
  const runtime = { readWorkspaceAvatarV1: avatar } as never;
  const service = new WorkspaceService(
    none,
    models,
    none,
    docs,
    none,
    none,
    none,
    none,
    runtime,
    none
  );
  t.is(await service.getWorkspaceName('ws-1'), 'Normal Workspace');
  content.resolves(null);
  t.is(await service.getWorkspaceName('ws-1'), DEFAULT_WORKSPACE_NAME);

  const info = Sinon.stub(service, 'getWorkspaceInfo').rejects();
  const permission = {
    user: () => ({ workspace: () => ({ assert: async () => {} }) }),
  } as never;
  const quota = { assertWorkspaceInviteLinkAllowed: async () => {} } as never;
  const resolver = new WorkspaceInvitationResolver(
    none,
    none,
    none,
    permission,
    none,
    service,
    none,
    quota,
    none
  );
  const invite = (addresses: string[]) =>
    resolver.inviteMembers(user, { req: {} } as never, 'ws-1', addresses);
  content.resolves({ name: 'https://spam.example.com' });
  const forbidden = { instanceOf: ActionForbidden };
  const expiry = WorkspaceInviteLinkExpireTime.OneDay;
  await t.throwsAsync(() => invite(['a@example.com']), forbidden);
  await t.throwsAsync(
    () => resolver.createInviteLink(user, 'ws-1', expiry),
    forbidden
  );
  content.resolves({ name: 'Clean Name' });
  t.deepEqual(await invite([]), []);
  t.is(content.callCount, 5);
  t.true(owner.notCalled && avatar.notCalled && info.notCalled);
});
