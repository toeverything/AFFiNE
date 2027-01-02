import { Button } from '@affine/component';
import { AuthPageContainer } from '@affine/component/auth-components';
import { useNavigateHelper } from '@affine/core/components/hooks/use-navigate-helper';
import { GraphQLService } from '@affine/core/modules/cloud';
import { UserFriendlyError } from '@affine/error';
import { verifyEmailMutation } from '@affine/graphql';
import { useI18n } from '@affine/i18n';
import { useService } from '@toeverything/infra';
import { type FC, useEffect, useState } from 'react';
import { useSearchParams } from 'react-router-dom';

import { AppContainer } from '../../components/app-container';

export const ConfirmVerifiedEmail: FC<{
  onOpenAffine: () => void;
}> = ({ onOpenAffine }) => {
  const t = useI18n();
  const graphqlService = useService(GraphQLService);
  const [isLoading, setIsLoading] = useState(true);
  const [error, setError] = useState<UserFriendlyError | null>(null);
  const [searchParams] = useSearchParams();
  const navigateHelper = useNavigateHelper();

  useEffect(() => {
    graphqlService
      .gql({
        query: verifyEmailMutation,
        variables: {
          token: searchParams.get('token') ?? '',
        },
      })
      .then(() => setIsLoading(false))
      .catch(err => {
        const userFriendlyError = UserFriendlyError.fromAny(err);
        if (userFriendlyError.is('INVALID_EMAIL_TOKEN')) {
          return navigateHelper.jumpToExpired();
        }
        console.error(err);
        setError(userFriendlyError);
        setIsLoading(false);
        return;
      })
      .catch(console.error);
  }, [graphqlService, navigateHelper, searchParams]);

  if (isLoading) {
    return <AppContainer fallback />;
  }

  return (
    <AuthPageContainer
      title={
        error
          ? t['com.affine.error.unexpected-error.title']()
          : t['com.affine.auth.change.email.page.success.title']()
      }
      subtitle={
        error
          ? t[`error.${error.name}`](error.data)
          : t['com.affine.auth.change.email.page.success.subtitle']()
      }
    >
      <Button variant="primary" size="large" onClick={onOpenAffine}>
        {t['com.affine.auth.open.affine']()}
      </Button>
    </AuthPageContainer>
  );
};
