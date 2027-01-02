/**
 * @vitest-environment happy-dom
 */

import { UserFriendlyError } from '@affine/error';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import type { PropsWithChildren, ReactNode } from 'react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, test, vi } from 'vitest';

import { ConfirmVerifiedEmail } from './email-verified-email';

const { graphqlService, navigateHelper } = vi.hoisted(() => ({
  graphqlService: { gql: vi.fn() },
  navigateHelper: { jumpToExpired: vi.fn() },
}));
const { gql } = graphqlService;

vi.mock('@affine/core/modules/cloud', () => ({ GraphQLService: 'graphql' }));
vi.mock('@toeverything/infra', () => ({ useService: () => graphqlService }));
vi.mock('@affine/core/components/hooks/use-navigate-helper', () => ({
  useNavigateHelper: () => navigateHelper,
}));
vi.mock('@affine/component', () => ({
  Button: ({ children }: PropsWithChildren) => <button>{children}</button>,
}));
vi.mock('@affine/component/auth-components', () => ({
  AuthPageContainer: ({
    title,
    subtitle,
  }: {
    title: ReactNode;
    subtitle: ReactNode;
  }) => (
    <>
      <h1>{title}</h1>
      <p>{subtitle}</p>
    </>
  ),
}));
vi.mock('../../components/app-container', () => ({
  AppContainer: () => <div>loading</div>,
}));
vi.mock('@affine/i18n', () => {
  const t = new Proxy({}, { get: (_, key) => () => key });
  return { useI18n: () => t };
});

const successTitle = 'com.affine.auth.change.email.page.success.title';

const renderPage = () =>
  render(
    <MemoryRouter initialEntries={['/auth/verify-email?token=abc']}>
      <ConfirmVerifiedEmail onOpenAffine={() => {}} />
    </MemoryRouter>
  );

const serverError = (name: 'INVALID_EMAIL_TOKEN' | 'AUTHENTICATION_REQUIRED') =>
  new UserFriendlyError({
    status: 400,
    code: name,
    type: name,
    name,
    message: name,
  });

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

test('shows the success page once the email is verified, and not before', async () => {
  let resolve!: (value: unknown) => void;
  gql.mockReturnValue(new Promise(r => (resolve = r)));
  renderPage();

  screen.getByText('loading');
  expect(screen.queryByText(successTitle)).toBeNull();

  resolve({ verifyEmail: true });
  await screen.findByText(successTitle);
  expect(screen.queryByText('loading')).toBeNull();
  expect(gql).toHaveBeenCalledTimes(1);
  expect(gql.mock.calls[0][0].variables).toEqual({ token: 'abc' });
});

test('sends an expired link to the expired page without showing success', async () => {
  gql.mockRejectedValue(serverError('INVALID_EMAIL_TOKEN'));
  renderPage();

  await waitFor(() =>
    expect(navigateHelper.jumpToExpired).toHaveBeenCalledTimes(1)
  );
  expect(screen.queryByText(successTitle)).toBeNull();
});

test('shows the error when verification fails for another reason', async () => {
  vi.spyOn(console, 'error').mockImplementation(() => {});
  gql.mockRejectedValue(serverError('AUTHENTICATION_REQUIRED'));
  renderPage();

  await screen.findByText('error.AUTHENTICATION_REQUIRED');
  expect(screen.queryByText('loading')).toBeNull();
  expect(screen.queryByText(successTitle)).toBeNull();
});
