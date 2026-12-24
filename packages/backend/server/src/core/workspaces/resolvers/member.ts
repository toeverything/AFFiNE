import { Logger } from '@nestjs/common';
import {
  Args,
  Int,
  Mutation,
  Parent,
  ResolveField,
  Resolver,
} from '@nestjs/graphql';

import {
  CanNotRevokeYourself,
  EventBus,
  MemberNotFoundInSpace,
  OwnerCanNotLeaveWorkspace,
  QueryTooLong,
  SpaceAccessDenied,
} from '../../../base';
import { Models } from '../../../models';
import { CurrentUser } from '../../auth';
import {
  backendRuntimeErrorCode,
  BackendRuntimeProvider,
} from '../../backend-runtime';
import { PermissionAccess, WorkspaceRole } from '../../permission';
import { UserType } from '../../user';
import { WorkspaceService } from '../service';
import { InviteUserType, WorkspaceType } from '../types';

/**
 * Workspace team resolver
 * Public apis rate limit: 10 req/m
 * Other rate limit: 120 req/m
 */
@Resolver(() => WorkspaceType)
export class WorkspaceMemberResolver {
  private readonly logger = new Logger(WorkspaceMemberResolver.name);

  private async syncSeatsAfterRemoval(workspaceId: string) {
    try {
      await this.runtime.syncWorkspaceSeatsAfterRemovalV1(workspaceId);
    } catch (error) {
      this.logger.error(
        `Could not sync seats after removal in workspace ${workspaceId}`,
        error
      );
    }
  }

  constructor(
    private readonly event: EventBus,
    private readonly ac: PermissionAccess,
    private readonly models: Models,
    private readonly workspaceService: WorkspaceService,
    private readonly runtime: BackendRuntimeProvider
  ) {}

  @ResolveField(() => UserType, {
    description: 'Owner of workspace',
    complexity: 2,
  })
  async owner(
    @Parent()
    workspace: WorkspaceType & {
      owner?: Awaited<ReturnType<Models['workspaceUser']['findOwner']>>;
    }
  ) {
    if ('owner' in workspace) {
      if (!workspace.owner) {
        throw new Error('Workspace owner not found');
      }
      return workspace.owner;
    }
    return this.models.workspaceUser.getOwner(workspace.id);
  }

  @ResolveField(() => Int, {
    description: 'member count of workspace',
    complexity: 2,
  })
  memberCount(@Parent() workspace: WorkspaceType) {
    return this.models.workspaceUser.count(workspace.id);
  }

  @ResolveField(() => [InviteUserType], {
    description: 'Members of workspace',
    complexity: 2,
  })
  async members(
    @CurrentUser() user: CurrentUser,
    @Parent() workspace: WorkspaceType,
    @Args('skip', { type: () => Int, nullable: true }) skip?: number,
    @Args('take', { type: () => Int, nullable: true }) take?: number,
    @Args('query', { type: () => String, nullable: true }) query?: string
  ) {
    await this.ac
      .user(user.id)
      .workspace(workspace.id)
      .assert('Workspace.Users.Read');

    if (query) {
      if (query.length > 255) {
        throw new QueryTooLong({ max: 255 });
      }

      const list = await this.models.workspaceUser.search(workspace.id, query, {
        offset: skip ?? 0,
        first: take ?? 8,
      });

      return list.map(({ status, type, user }) => ({
        ...user,
        permission: Number(type),
        role: Number(type),
        inviteId: user?.id ?? '',
        status,
      }));
    } else {
      const [list] = await this.models.workspaceUser.paginate(workspace.id, {
        offset: skip ?? 0,
        first: take ?? 8,
      });

      return list.map(({ status, type, user }) => ({
        ...user,
        permission: Number(type),
        role: Number(type),
        inviteId: user?.id ?? '',
        status,
      }));
    }
  }

  @Mutation(() => Boolean)
  async grantMember(
    @CurrentUser() user: CurrentUser,
    @Args('workspaceId') workspaceId: string,
    @Args('userId') userId: string,
    @Args('permission', { type: () => WorkspaceRole }) newRole: WorkspaceRole
  ) {
    let role: 'member' | 'admin' | 'owner';
    switch (newRole) {
      case WorkspaceRole.External:
        return this.revokeMember(user, workspaceId, userId);
      case WorkspaceRole.Collaborator:
        role = 'member';
        break;
      case WorkspaceRole.Admin:
        role = 'admin';
        break;
      case WorkspaceRole.Owner:
        role = 'owner';
        break;
    }
    try {
      await this.runtime.executeDomainCommandV1({
        command: 'transition_workspace_role',
        actorUserId: user.id,
        workspaceId,
        targetUserId: userId,
        newRole: role,
      });
    } catch (error) {
      if (backendRuntimeErrorCode(error) === 'domain_permission_denied') {
        throw new SpaceAccessDenied({ spaceId: workspaceId });
      }
      throw error;
    }
    this.event.emit('workspace.members.updated', { workspaceId });

    return true;
  }

  @Mutation(() => Boolean)
  async revokeMember(
    @CurrentUser() me: CurrentUser,
    @Args('workspaceId') workspaceId: string,
    @Args('userId') userId: string
  ) {
    let previousState: string;
    try {
      const result = await this.runtime.executeDomainCommandV1({
        command: 'revoke_workspace_member',
        actorUserId: me.id,
        workspaceId,
        targetUserId: userId,
      });
      previousState = String(result.previousState);
    } catch (error) {
      switch (backendRuntimeErrorCode(error)) {
        case 'cannot_revoke_self':
          throw new CanNotRevokeYourself();
        case 'workspace_member_not_found':
          throw new MemberNotFoundInSpace({ spaceId: workspaceId });
        case 'domain_permission_denied':
          throw new SpaceAccessDenied({ spaceId: workspaceId });
      }
      throw error;
    }

    if (previousState === 'active' || previousState === 'pending') {
      await this.syncSeatsAfterRemoval(workspaceId);
    }

    if (previousState === 'waiting_review') {
      await this.workspaceService.sendReviewDeclinedNotification(
        userId,
        workspaceId,
        me.id
      );
    } else if (previousState === 'active') {
      this.event.emit('workspace.members.removed', {
        userId,
        workspaceId,
      });
    }

    this.event.emit('workspace.members.updated', {
      workspaceId,
    });

    return true;
  }

  @Mutation(() => Boolean)
  async leaveWorkspace(
    @CurrentUser() user: CurrentUser,
    @Args('workspaceId') workspaceId: string,
    @Args('sendLeaveMail', {
      nullable: true,
      deprecationReason: 'no used anymore',
    })
    _sendLeaveMail?: boolean,
    @Args('workspaceName', {
      nullable: true,
      deprecationReason: 'no longer used',
    })
    _workspaceName?: string
  ) {
    try {
      await this.runtime.executeDomainCommandV1({
        command: 'leave_workspace',
        actorUserId: user.id,
        workspaceId,
      });
    } catch (error) {
      switch (backendRuntimeErrorCode(error)) {
        case 'workspace_member_not_found':
          throw new MemberNotFoundInSpace({ spaceId: workspaceId });
        case 'workspace_owner_cannot_leave':
          throw new OwnerCanNotLeaveWorkspace();
      }
      throw error;
    }
    await this.syncSeatsAfterRemoval(workspaceId);
    this.event.emit('workspace.members.leave', {
      workspaceId,
      userId: user.id,
    });

    this.event.emit('workspace.members.updated', {
      workspaceId,
    });

    return true;
  }
}
