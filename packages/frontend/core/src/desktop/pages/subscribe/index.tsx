import { Button, Loading } from '@affine/component';
import { UrlService } from '@affine/core/modules/url';
import { UserFriendlyError } from '@affine/error';
import { SubscriptionPlan, SubscriptionRecurring } from '@affine/graphql';
import { useI18n } from '@affine/i18n';
import { track } from '@affine/track';
import { effect, fromPromise, useServices } from '@toeverything/infra';
import { nanoid } from 'nanoid';
import { useEffect, useMemo, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import { switchMap } from 'rxjs';

import { generateSubscriptionCallbackLink } from '../../../components/hooks/affine/use-subscription-notify';
import {
  RouteLogic,
  useNavigateHelper,
} from '../../../components/hooks/use-navigate-helper';
import { AuthService, SubscriptionService } from '../../../modules/cloud';
import { container } from './subscribe.css';

interface ProductTriple {
  plan: SubscriptionPlan;
  recurring: SubscriptionRecurring;
  variant: null;
}

const products = {
  ai: 'ai_yearly',
  pro: 'pro_yearly',
  'monthly-pro': 'pro_monthly',
  believer: 'pro_lifetime',
  team: 'team_yearly',
  'monthly-team': 'team_monthly',
  'yearly-selfhost-team': 'selfhost-team_yearly',
  'monthly-selfhost-team': 'selfhost-team_monthly',
};

const allowedPlan = {
  ai: SubscriptionPlan.AI,
  pro: SubscriptionPlan.Pro,
  team: SubscriptionPlan.Team,
  'selfhost-team': SubscriptionPlan.SelfHostedTeam,
};
const allowedRecurring = {
  monthly: SubscriptionRecurring.Monthly,
  yearly: SubscriptionRecurring.Yearly,
  lifetime: SubscriptionRecurring.Lifetime,
};

function getProductTriple(searchParams: URLSearchParams): ProductTriple {
  const triple: ProductTriple = {
    plan: SubscriptionPlan.Pro,
    recurring: SubscriptionRecurring.Yearly,
    variant: null,
  };

  const productName = searchParams.get('product') as
    | keyof typeof products
    | null;
  let plan = searchParams.get('plan') as keyof typeof allowedPlan | null;
  let recurring = searchParams.get('recurring') as
    | keyof typeof allowedRecurring
    | null;

  if (productName && products[productName]) {
    // @ts-expect-error safe
    [plan, recurring] = products[productName].split('_');
  }

  if (plan) {
    triple.plan = allowedPlan[plan];
  }

  if (recurring) {
    triple.recurring = allowedRecurring[recurring];
  }

  return triple;
}

export const Component = () => {
  const { authService, subscriptionService, urlService } = useServices({
    AuthService,
    SubscriptionService,
    UrlService,
  });
  const t = useI18n();
  const [searchParams] = useSearchParams();
  const [startSelfhostCheckout, setStartSelfhostCheckout] = useState(false);
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  const [retryCount, setRetryCount] = useState(0);
  const { jumpToSignIn, jumpToIndex } = useNavigateHelper();
  const idempotencyKey = useMemo(() => nanoid(), []);

  const { plan, recurring, variant } = getProductTriple(searchParams);
  const coupon = searchParams.get('coupon');
  const isSelfhostTeam = plan === SubscriptionPlan.SelfHostedTeam;

  useEffect(() => {
    if (isSelfhostTeam && !startSelfhostCheckout) {
      return;
    }
    const call = effect(
      switchMap(() => {
        return fromPromise(async signal => {
          // TODO(@eyhn): i18n
          setMessage(
            `Checking account status...${retryCount > 0 ? ` (retry ${retryCount})` : ''}`
          );
          setError('');
          await authService.session.waitForRevalidation(signal);
          const loggedIn =
            authService.session.status$.value === 'authenticated';

          if (!loggedIn) {
            setMessage('Redirecting to sign in...');
            jumpToSignIn(
              location.pathname + location.search,
              RouteLogic.REPLACE
            );
            return;
          }
          setMessage('Checkout...');

          try {
            const account = authService.session.account$.value;
            // should never reach
            if (!account) throw new Error('No account');

            track.subscriptionLanding.$.$.checkout({
              control: 'pricing',
              plan,
              recurring,
            });

            const checkout = await subscriptionService.createCheckoutSession({
              idempotencyKey,
              plan,
              recurring,
              variant,
              coupon,
              successCallbackLink: generateSubscriptionCallbackLink(
                account,
                plan,
                recurring
              ),
            });
            setMessage('Redirecting...');
            urlService.openExternal(checkout);
          } catch (err) {
            const e = UserFriendlyError.fromAny(err);
            setMessage(e.message);
          }
        });
      })
    );

    call();

    return () => {
      call.unsubscribe();
    };
  }, [
    authService,
    subscriptionService,
    jumpToSignIn,
    idempotencyKey,
    isSelfhostTeam,
    startSelfhostCheckout,
    plan,
    jumpToIndex,
    recurring,
    retryCount,
    variant,
    coupon,
    urlService,
  ]);

  return (
    <div className={container}>
      {isSelfhostTeam ? (
        <a
          href="https://affine.pro/self-hosted-terms"
          target="_blank"
          rel="noreferrer"
        >
          {t['com.affine.payment.self-hosted-commercial-terms']()}
        </a>
      ) : null}
      {isSelfhostTeam && !startSelfhostCheckout ? (
        <Button
          variant="primary"
          onClick={() => setStartSelfhostCheckout(true)}
        >
          {t['Continue']()}
        </Button>
      ) : !error ? (
        <>
          {message}
          <br />
          <Loading size={20} />
        </>
      ) : (
        <>
          {error}
          <br />
          <Button variant="primary" onClick={() => setRetryCount(i => i + 1)}>
            Retry
          </Button>
        </>
      )}
    </div>
  );
};
