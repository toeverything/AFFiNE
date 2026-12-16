import { Injectable } from '@nestjs/common';

import { OnEvent } from '../../base';
import { BackendRuntimeProvider } from '../../core/backend-runtime';
import { WorkspaceService } from '../../core/workspaces';

@Injectable()
export class PaymentEventHandlers {
  constructor(
    private readonly workspace: WorkspaceService,
    private readonly runtime: BackendRuntimeProvider
  ) {}

  @OnEvent('user.preDelete')
  async prepareSubscriptionCancellation({ id }: Events['user.preDelete']) {
    if (!this.runtime.stripeEnabled()) {
      return;
    }
    await this.runtime.executePaymentCommandV1({
      action: 'prepare_user_deletion',
      userId: id,
    });
  }

  @OnEvent('workspace.subscription.activated')
  async onWorkspaceSubscriptionUpdated({
    workspaceId,
    plan,
  }: Events['workspace.subscription.activated']) {
    switch (plan) {
      case 'team': {
        const isTeam = await this.workspace.isTeamWorkspace(workspaceId);
        if (!isTeam) {
          // this event will triggered when subscription is activated or changed
          // we only send emails when the team workspace is activated
          await this.workspace.sendTeamWorkspaceUpgradedEmail(workspaceId);
        }
        break;
      }
      default:
        break;
    }
  }
}
