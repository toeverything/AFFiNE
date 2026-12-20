import {
  Args,
  Context,
  Mutation,
  Parent,
  Query,
  ResolveField,
  Resolver,
} from '@nestjs/graphql';
import { WorkspaceMemberStatus } from '@prisma/client';
import { nanoid } from 'nanoid';

import {
  ActionForbidden,
  AlreadyInSpace,
  Cache,
  Config,
  EventBus,
  getRequestTrackerId,
  InvalidInvitation,
  InvitationAccountMismatch,
  isValidCacheTtl,
  mapAnyError,
  MemberNotFoundInSpace,
  NoMoreSeat,
  Throttle,
  TooManyRequest,
  URLHelper,
  UserNotFound,
} from '../../../base';
import type { GraphqlContext } from '../../../base/graphql';
import { Models, type WorkspaceUserCompat } from '../../../models';
import { CurrentUser } from '../../auth';
import {
  backendRuntimeErrorCode,
  BackendRuntimeProvider,
} from '../../backend-runtime';
import { containsUrlOrDomain } from '../../content-policy';
import { PermissionAccess } from '../../permission';
import { UserType } from '../../user';
import { validators } from '../../utils/validators';
import { getAbuseRequestSource, InviteQuotaAssertService } from '../abuse';
import { WorkspaceService } from '../service';
import {
  InvitationType,
  InviteLink,
  InviteResult,
  WorkspaceInviteLinkExpireTime,
  WorkspaceType,
} from '../types';

type InviteCandidate = {
  index: number;
  email: string;
  normalizedEmail: string;
  domain: string;
};

function emailDomain(email: string) {
  const parts = email.split('@');
  return parts.length === 2 ? parts[1] : '';
}

function aggregateTargetDomains(
  candidates: InviteCandidate[],
  reserved = candidates
) {
  const domains = new Map(reserved.map(({ domain }) => [domain, 0]));
  for (const candidate of candidates) {
    domains.set(candidate.domain, (domains.get(candidate.domain) ?? 0) + 1);
  }
  return Array.from(domains, ([domain, count]) => ({ domain, count }));
}

function seatUpdateError(error: unknown, workspaceId: string) {
  switch (backendRuntimeErrorCode(error)) {
    case 'seat_limit':
      return new NoMoreSeat({ spaceId: workspaceId });
    case 'seat_payment_pending':
      return new ActionForbidden(
        'Complete the payment in billing, then try again.'
      );
    case 'license_seats_not_confirmed':
      return new ActionForbidden(
        'Wait for the updated license, then try again.'
      );
    default:
      return error;
  }
}

@Resolver(() => WorkspaceType)
export class WorkspaceInvitationResolver {
  constructor(
    private readonly cache: Cache,
    private readonly event: EventBus,
    private readonly url: URLHelper,
    private readonly ac: PermissionAccess,
    private readonly models: Models,
    private readonly workspaceService: WorkspaceService,
    private readonly config: Config,
    private readonly inviteQuota: InviteQuotaAssertService,
    private readonly runtime: BackendRuntimeProvider
  ) {}

  private async assertWorkspaceNameCanInvite(workspaceId: string) {
    const workspace = await this.workspaceService.getWorkspaceInfo(workspaceId);
    if (containsUrlOrDomain(workspace.name)) {
      throw new ActionForbidden(
        'Workspace names containing links or domains cannot be used to invite members.'
      );
    }
  }

  @Mutation(() => [InviteResult])
  async inviteMembers(
    @CurrentUser() me: CurrentUser,
    @Context() context: GraphqlContext,
    @Args('workspaceId') workspaceId: string,
    @Args({ name: 'emails', type: () => [String] }) emails: string[]
  ): Promise<InviteResult[]> {
    await this.ac
      .user(me.id)
      .workspace(workspaceId)
      .assert('Workspace.Users.Manage');
    await this.assertWorkspaceNameCanInvite(workspaceId);

    if (emails.length > 512) {
      throw new TooManyRequest();
    }

    const results: InviteResult[] = emails.map(email => ({ email }));
    const candidates: InviteCandidate[] = [];
    const seen = new Set<string>();
    for (const [index, email] of emails.entries()) {
      try {
        const normalizedEmail = email.trim().toLowerCase();
        validators.assertValidEmail(normalizedEmail);
        if (seen.has(normalizedEmail)) {
          throw new ActionForbidden('Duplicate invite email.');
        }
        seen.add(normalizedEmail);

        const target = await this.models.user.getUserByEmail(normalizedEmail);
        if (target) {
          const originRecord = await this.models.workspaceUser.get(
            workspaceId,
            target.id
          );
          if (originRecord) {
            throw new AlreadyInSpace({ spaceId: workspaceId });
          }
        }

        candidates.push({
          index,
          email,
          normalizedEmail,
          domain: emailDomain(normalizedEmail),
        });
      } catch (error) {
        results[index] = {
          email,
          error: mapAnyError(error),
        };
      }
    }

    if (candidates.length === 0) {
      return results;
    }

    const admission = await this.inviteQuota.assertWorkspaceInviteQuota({
      actorUserId: me.id,
      workspaceId,
      requestId: getRequestTrackerId(context.req),
      targetCount: candidates.length,
      targetDomains: aggregateTargetDomains(candidates),
      source: getAbuseRequestSource(context.req, this.config),
    });
    const successfulCandidates: InviteCandidate[] = [];
    let reservationSettled = false;

    try {
      const seatDecision = await this.runtime.reserveWorkspaceSeatsV1({
        workspaceId,
        actorUserId: me.id,
        targets: candidates.map(candidate => ({
          email: candidate.normalizedEmail,
        })),
      });
      if (!seatDecision.allowed) {
        throw new NoMoreSeat({ spaceId: workspaceId });
      }
      const reservations = new Map(
        seatDecision.reservations.map(reservation => [
          reservation.email,
          reservation,
        ])
      );
      for (const candidate of candidates) {
        const reservation = reservations.get(candidate.normalizedEmail);
        if (!reservation) {
          results[candidate.index] = {
            email: candidate.email,
            error: mapAnyError(new AlreadyInSpace({ spaceId: workspaceId })),
          };
          continue;
        }
        results[candidate.index] = {
          email: candidate.email,
          inviteId: reservation.invitationId,
        };
        successfulCandidates.push(candidate);
        this.event.emit('workspace.members.invite', {
          inviteId: reservation.invitationId,
          inviterId: me.id,
        });
      }

      if (successfulCandidates.length > 0) {
        await this.inviteQuota.commitWorkspaceInviteQuota(
          admission.reservationId,
          {
            targetCount: successfulCandidates.length,
            targetDomains: aggregateTargetDomains(
              successfulCandidates,
              candidates
            ),
          }
        );
      } else {
        await this.inviteQuota.releaseWorkspaceInviteQuota(
          admission.reservationId
        );
      }
      reservationSettled = true;
    } catch (error) {
      throw seatUpdateError(error, workspaceId);
    } finally {
      if (!reservationSettled) {
        await this.inviteQuota.releaseWorkspaceInviteQuota(
          admission.reservationId
        );
      }
    }

    this.event.emit('workspace.members.updated', {
      workspaceId,
    });

    return results;
  }

  @ResolveField(() => InviteLink, {
    description: 'invite link for workspace',
    nullable: true,
  })
  async inviteLink(
    @Parent() workspace: WorkspaceType,
    @CurrentUser() user: CurrentUser
  ) {
    await this.ac
      .user(user.id)
      .workspace(workspace.id)
      .assert('Workspace.Users.Manage');

    const cacheId = `workspace:inviteLink:${workspace.id}`;
    const id = await this.cache.get<{ inviteId: string }>(cacheId);
    if (id) {
      const expireTime = await this.cache.ttl(cacheId);
      if (isValidCacheTtl(expireTime)) {
        return {
          link: this.url.link(`/invite/${id.inviteId}`),
          expireTime: new Date(Date.now() + expireTime * 1000), // Convert seconds to milliseconds
        };
      }
    }
    return null;
  }

  @Mutation(() => InviteLink)
  async createInviteLink(
    @CurrentUser() user: CurrentUser,
    @Args('workspaceId') workspaceId: string,
    @Args('expireTime', { type: () => WorkspaceInviteLinkExpireTime })
    expireTime: WorkspaceInviteLinkExpireTime
  ): Promise<InviteLink> {
    await this.ac
      .user(user.id)
      .workspace(workspaceId)
      .assert('Workspace.Users.Manage');
    await this.inviteQuota.assertWorkspaceInviteLinkAllowed({
      actorUserId: user.id,
      workspaceId,
    });
    await this.assertWorkspaceNameCanInvite(workspaceId);

    const cacheWorkspaceId = `workspace:inviteLink:${workspaceId}`;
    const invite = await this.cache.get<{ inviteId: string }>(cacheWorkspaceId);
    if (typeof invite?.inviteId === 'string') {
      const expireTime = await this.cache.ttl(cacheWorkspaceId);
      if (isValidCacheTtl(expireTime)) {
        return {
          link: this.url.link(`/invite/${invite.inviteId}`),
          expireTime: new Date(Date.now() + expireTime * 1000), // Convert seconds to milliseconds
        };
      }
    }

    const inviteId = nanoid();
    const cacheInviteId = `workspace:inviteLinkId:${inviteId}`;
    await this.cache.set(cacheWorkspaceId, { inviteId }, { ttl: expireTime });
    await this.cache.set(
      cacheInviteId,
      { workspaceId, inviterUserId: user.id },
      { ttl: expireTime }
    );
    this.event.emit('workspace.invite_link.created', { workspaceId });
    return {
      link: this.url.link(`/invite/${inviteId}`),
      expireTime: new Date(Date.now() + expireTime),
    };
  }

  @Mutation(() => Boolean)
  async revokeInviteLink(
    @CurrentUser() user: CurrentUser,
    @Args('workspaceId') workspaceId: string
  ) {
    await this.ac
      .user(user.id)
      .workspace(workspaceId)
      .assert('Workspace.Users.Manage');

    const cacheId = `workspace:inviteLink:${workspaceId}`;
    const invite = await this.cache.get<{ inviteId: string }>(cacheId);
    const deleted = await this.cache.delete(cacheId);
    if (invite?.inviteId) {
      await this.cache.delete(`workspace:inviteLinkId:${invite.inviteId}`);
    }
    this.event.emit('workspace.invite_link.revoked', { workspaceId });
    return deleted;
  }

  @Mutation(() => Boolean)
  async approveMember(
    @CurrentUser() me: CurrentUser,
    @Args('workspaceId') workspaceId: string,
    @Args('userId') userId: string
  ) {
    await this.ac
      .user(me.id)
      .workspace(workspaceId)
      .assert('Workspace.Users.Manage');

    const role = await this.models.workspaceUser.get(workspaceId, userId);

    if (role) {
      if (role.status === WorkspaceMemberStatus.UnderReview) {
        try {
          await this.runtime.activateWorkspaceSeatV1({
            workspaceId,
            actorUserId: me.id,
            targetUserId: userId,
            requireManagePermission: true,
          });
        } catch (error) {
          throw seatUpdateError(error, workspaceId);
        }

        this.event.emit('workspace.members.updated', {
          workspaceId,
        });

        await this.workspaceService.sendReviewApprovedNotification(
          role.id,
          me.id
        );
      }
      return true;
    } else {
      throw new MemberNotFoundInSpace({ spaceId: workspaceId });
    }
  }

  @Throttle('strict')
  @Query(() => InvitationType, {
    description: 'get workspace invitation info',
  })
  async getInviteInfo(
    @CurrentUser() user: UserType,
    @Args('inviteId') inviteId: string
  ): Promise<InvitationType> {
    const { workspaceId, inviteeUserId, isLink } =
      await this.workspaceService.getInviteInfo(inviteId);

    if (!isLink && user.id !== inviteeUserId) {
      throw new InvitationAccountMismatch();
    }

    const workspace = await this.workspaceService.getWorkspaceInfo(workspaceId);
    const owner = await this.models.workspaceUser.getOwner(workspaceId);

    const inviteeId = inviteeUserId || user.id;
    const invitee = await this.models.user.getWorkspaceUser(inviteeId);
    if (!invitee) throw new UserNotFound();

    let status: WorkspaceMemberStatus | undefined;
    if (isLink) {
      const invitation = await this.models.workspaceUser.get(
        workspaceId,
        inviteeId
      );
      status = invitation?.status;
    } else {
      const invitation = await this.models.workspaceUser.getById(inviteId);
      status = invitation?.status;
    }

    return { workspace, user: owner, invitee, status };
  }

  @Mutation(() => Boolean)
  async acceptInviteById(
    @CurrentUser() user: CurrentUser,
    @Args('inviteId') inviteId: string,
    @Args('workspaceId', { deprecationReason: 'never used', nullable: true })
    _workspaceId: string,
    @Args('sendAcceptMail', {
      nullable: true,
      deprecationReason: 'never used',
    })
    _sendAcceptMail: boolean
  ) {
    const role = await this.models.workspaceUser.getById(inviteId);
    if (role) {
      if (user.id !== role.userId) {
        throw new InvitationAccountMismatch();
      }
      await this.acceptInvitationByEmail(role);
      return true;
    }

    const invitation = await this.cache.get<{
      workspaceId: string;
      inviterUserId: string;
    }>(`workspace:inviteLinkId:${inviteId}`);
    if (!invitation) {
      throw new InvalidInvitation();
    }

    const { workspaceId, inviterUserId } = invitation;
    const existing = await this.models.workspaceUser.get(workspaceId, user.id);
    if (!existing) {
      await this.acceptInvitationByLink(user, workspaceId, inviterUserId);
    } else if (existing.status === WorkspaceMemberStatus.Pending) {
      await this.acceptInvitationByEmail(existing);
    } else {
      throw new AlreadyInSpace({ spaceId: workspaceId });
    }
    return true;
  }

  private async acceptInvitationByEmail(role: WorkspaceUserCompat) {
    await this.runtime.activateWorkspaceSeatV1({
      workspaceId: role.workspaceId,
      actorUserId: role.userId,
      targetUserId: role.userId,
      requireManagePermission: false,
    });

    this.event.emit('workspace.members.updated', {
      workspaceId: role.workspaceId,
    });

    await this.workspaceService.sendInvitationAcceptedNotification(
      role.inviterId ??
        (await this.models.workspaceUser.getOwner(role.workspaceId)).id,
      role.id
    );
  }

  private async acceptInvitationByLink(
    user: CurrentUser,
    workspaceId: string,
    inviterId: string
  ) {
    let inviter = await this.models.user.getPublicUser(inviterId);
    if (!inviter) {
      inviter = await this.models.workspaceUser.getOwner(workspaceId);
    }

    const reserved = await this.runtime.reserveWorkspaceReviewSeatV1({
      workspaceId,
      targetUserId: user.id,
      inviterUserId: inviter.id,
    });
    if (!reserved) throw new NoMoreSeat({ spaceId: workspaceId });
    const role = await this.models.workspaceUser.get(workspaceId, user.id);
    if (!role) {
      throw new MemberNotFoundInSpace({ spaceId: workspaceId });
    }

    await this.workspaceService.sendReviewRequestNotification(role.id);
    this.event.emit('workspace.members.updated', { workspaceId });
  }
}
