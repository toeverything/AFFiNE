import { createRequire } from 'node:module';

import { openHomePage } from '@affine-test/kit/utils/load-page';
import {
  clickNewPageButton,
  waitForAllPagesLoad,
  waitForEditorLoad,
} from '@affine-test/kit/utils/page-logic';
import { clickSideBarSettingButton } from '@affine-test/kit/utils/sidebar';
import { Package } from '@affine-tools/utils/workspace';
import { faker } from '@faker-js/faker';
import { hash } from '@node-rs/argon2';
import type { BrowserContext, Cookie, Page } from '@playwright/test';
import { expect } from '@playwright/test';
import { type PrismaClient } from '@prisma/client';
import type { Assertions } from 'ava';
import { z } from 'zod';

export async function getCurrentMailMessageCount() {
  const response = await fetch('http://localhost:8025/api/v2/messages');
  const data = await response.json();
  return data.total;
}

export async function getLatestMailMessage() {
  const response = await fetch('http://localhost:8025/api/v2/messages');
  const data = await response.json();
  return data.items[0];
}

export async function getTokenFromLatestMailMessage<A extends Assertions>(
  test?: A
) {
  const tokenRegex = /token=3D([^"&]+)/;
  const emailContent = await getLatestMailMessage();
  const tokenMatch = emailContent.Content.Body.match(tokenRegex);
  const token = tokenMatch
    ? decodeURIComponent(tokenMatch[1].replaceAll('=\r\n', ''))
    : null;
  test?.truthy(token);
  return token;
}

export async function getLoginCookie(
  context: BrowserContext
): Promise<Cookie | undefined> {
  return (await context.cookies()).find(c => c.name === 'sid');
}

const cloudUserSchema = z.object({
  id: z.string(),
  name: z.string(),
  email: z.string().email(),
  password: z.string(),
});

const server = new Package('@affine/server');
const require = createRequire(server.srcPath.join('index.ts').toFileUrl());

export const runPrisma = async <T>(
  cb: (prisma: PrismaClient) => Promise<T>
): Promise<T> => {
  const { PrismaClient } = require('@prisma/client');
  const client = new PrismaClient({
    datasourceUrl:
      process.env.DATABASE_URL ||
      'postgresql://affine:affine@localhost:5432/affine',
  });
  await client.$connect();
  try {
    return await cb(client);
  } finally {
    await client.$disconnect();
  }
};

export async function addUserToWorkspace(
  workspaceId: string,
  userId: string,
  permission: number
) {
  await runPrisma(async client => {
    const workspace = await client.workspace.findUnique({
      where: {
        id: workspaceId,
      },
    });
    if (workspace == null) {
      throw new Error(`workspace ${workspaceId} not found`);
    }
    await client.workspaceMember.create({
      data: {
        workspaceId: workspace.id,
        userId,
        role:
          permission === 99 ? 'owner' : permission === 10 ? 'admin' : 'member',
        state: 'active',
        source: 'legacy',
      },
    });
  });
}

export async function createRandomUser(): Promise<{
  name: string;
  email: string;
  password: string;
  id: string;
}> {
  const startTime = Date.now();
  const user = {
    name: faker.internet.username(),
    email: faker.internet.email().toLowerCase(),
    password: '123456',
  };
  const result = await runPrisma(async client => {
    await client.user.create({
      data: {
        ...user,
        emailVerifiedAt: new Date(),
        createdAt: new Date(Date.now() - 25 * 60 * 60 * 1000),
        password: await hash(user.password),
        features: {
          create: {
            reason: 'created by test case',
            activated: true,
            name: 'free_plan_v1',
            type: 1,
          },
        },
      },
    });

    return await client.user.findUnique({
      where: {
        email: user.email,
      },
    });
  });
  const endTime = Date.now();
  console.log(`createRandomUser takes: ${endTime - startTime}ms`);
  cloudUserSchema.parse(result);
  return {
    ...result,
    password: user.password,
  } as any;
}

export async function cleanupWorkspace(workspaceId: string): Promise<void> {
  await runPrisma(async client => {
    const ret = await client.snapshot.deleteMany({
      where: { workspaceId, id: { not: workspaceId } },
    });
    console.error(ret);
  });
}

export async function createRandomAIUser(): Promise<{
  name: string;
  email: string;
  password: string;
  id: string;
}> {
  const user = {
    name: faker.internet.username(),
    email: faker.internet.email().toLowerCase(),
    password: '123456',
  };
  const result = await runPrisma(async client => {
    const created = await client.user.create({
      data: {
        ...user,
        emailVerifiedAt: new Date(),
        password: await hash(user.password),
        features: {
          create: [
            {
              reason: 'created by test case',
              activated: true,
              name: 'free_plan_v1',
              type: 1,
            },
            {
              reason: 'created by test case',
              activated: true,
              name: 'unlimited_copilot',
              type: 0,
            },
          ],
        },
      },
    });

    await client.entitlement.create({
      data: {
        targetType: 'user',
        targetId: created.id,
        source: 'cloud_subscription',
        plan: 'ai',
        status: 'active',
        subjectId: `test-ai:${created.id}`,
        metadata: {
          legacySync: false,
          paidFrom: new Date().toISOString(),
        },
      },
    });

    return created;
  });
  cloudUserSchema.parse(result);
  return {
    ...result,
    password: user.password,
  } as any;
}

export async function deleteUser(email: string) {
  await runPrisma(async client => {
    await client.user.delete({
      where: {
        email,
      },
    });
  });
}

export async function loginUser(
  page: Page,
  user: {
    email: string;
    password: string;
  },
  config?: {
    isElectron?: boolean;
    beforeLogin?: () => Promise<void>;
    afterLogin?: () => Promise<void>;
  }
) {
  if (config?.isElectron !== true) {
    await openHomePage(page);
    await waitForEditorLoad(page);
  }

  await page.getByTestId('sidebar-user-avatar').click({
    delay: 200,
  });
  await loginUserDirectly(page, user, config);
}

export async function loginUserDirectly(
  page: Page,
  user: {
    email: string;
    password: string;
  },
  config?: {
    isElectron?: boolean;
    beforeLogin?: () => Promise<void>;
    afterLogin?: () => Promise<void>;
  }
) {
  await page.getByPlaceholder('Enter your email address').fill(user.email);
  await page.getByTestId('continue-login-button').click({
    delay: 200,
  });
  await page.getByTestId('password-input').fill(user.password);
  if (config?.beforeLogin) {
    await config.beforeLogin();
  }
  await page.waitForTimeout(200);
  const signIn = page.getByTestId('sign-in-button');
  await signIn.click();
  await signIn.waitFor({ state: 'detached' });
  await page.waitForTimeout(200);
  if (config?.afterLogin) {
    await config.afterLogin();
  }
}

async function dismissBlockingModal(page: Page) {
  const modal = page.locator('modal-transition-container [data-modal="true"]');
  if (
    !(await modal
      .first()
      .isVisible()
      .catch(() => false))
  ) {
    return;
  }

  const closeButton = page.getByTestId('modal-close-button').last();
  if (await closeButton.isVisible().catch(() => false)) {
    await closeButton.click({ timeout: 5000 });
  } else {
    await page.keyboard.press('Escape');
  }

  await expect(modal.first()).toBeHidden({ timeout: 10000 });
}

type WorkspaceRoute = {
  workspaceId?: string;
  docId?: string;
};

async function getWorkspaceRoute(page: Page): Promise<WorkspaceRoute> {
  return page.evaluate(() => {
    const segments = location.pathname.split('/').filter(Boolean);
    if (segments[0] !== 'workspace') {
      return {};
    }
    return {
      workspaceId: segments[1],
      docId: segments[2],
    };
  });
}

async function waitForNewDocReady(
  page: Page,
  options: {
    workspaceId?: string;
    prevDocId?: string;
    expectedDocId?: string;
  }
) {
  let newDocId: string | undefined;
  await expect
    .poll(
      async () => {
        const readyDocId = await page.evaluate(
          ({ workspaceId, prevDocId, expectedDocId }) => {
            const segments = location.pathname.split('/').filter(Boolean);
            const currentWorkspaceId =
              segments[0] === 'workspace' ? segments[1] : undefined;
            const currentDocId =
              segments[0] === 'workspace' ? segments[2] : undefined;
            const matchesDocId = expectedDocId
              ? currentDocId === expectedDocId
              : Boolean(
                  currentDocId &&
                  currentDocId !== 'all' &&
                  currentDocId !== prevDocId
                );
            if (
              !currentWorkspaceId ||
              (workspaceId && currentWorkspaceId !== workspaceId) ||
              !currentDocId ||
              !matchesDocId
            ) {
              return null;
            }
            const editor = (
              window as typeof window & {
                currentEditor?: {
                  doc?: {
                    id?: string;
                    readonly?: boolean;
                  };
                };
              }
            ).currentEditor;
            if (editor?.doc?.id !== currentDocId || editor.doc.readonly) {
              return null;
            }
            return currentDocId;
          },
          options
        );
        newDocId = readyDocId ?? undefined;
        return Boolean(newDocId);
      },
      { timeout: 30_000 }
    )
    .toBe(true);

  if (!newDocId) {
    throw new Error('New cloud document did not mount');
  }

  await expect(
    page
      .getByTestId(`editor-${newDocId}`)
      .locator('doc-title .inline-editor[data-v-root="true"]')
      .first()
  ).toBeVisible({ timeout: 20_000 });

  return newDocId;
}

export async function enableCloudWorkspace(page: Page) {
  await clickSideBarSettingButton(page);
  await page.getByTestId('workspace-setting:preference').click();
  await page.getByTestId('publish-enable-affine-cloud-button').click();
  await page.getByTestId('confirm-enable-affine-cloud-button').click();
  // wait for upload and delete local workspace
  await page.waitForTimeout(2000);
  await waitForAllPagesLoad(page);
  await dismissBlockingModal(page);
  await clickNewPageButton(page);
  await waitForWorkspaceSynced(page);
}

export async function enableCloudWorkspaceFromShareButton(page: Page) {
  const shareMenuButton = page.getByTestId('local-share-menu-button');
  await expect(shareMenuButton).toBeVisible();

  await shareMenuButton.click();
  await expect(page.getByTestId('local-share-menu')).toBeVisible();

  const { workspaceId: prevWorkspaceId } = await getWorkspaceRoute(page);
  await page.getByTestId('share-menu-enable-affine-cloud-button').click();
  await page.getByTestId('confirm-enable-affine-cloud-button').click();

  await expect
    .poll(
      () =>
        page.evaluate(localWorkspaceId => {
          const segments = location.pathname.split('/').filter(Boolean);
          const workspaceId = segments[0] === 'workspace' ? segments[1] : null;
          const docId = segments[0] === 'workspace' ? segments[2] : null;
          const workspace = (
            window as typeof window & {
              currentWorkspace?: { id: string; flavour: string };
            }
          ).currentWorkspace;
          return Boolean(
            workspaceId &&
            workspaceId !== localWorkspaceId &&
            docId &&
            docId !== 'all' &&
            workspace?.id === workspaceId &&
            workspace.flavour !== 'local'
          );
        }, prevWorkspaceId),
      { timeout: 30_000 }
    )
    .toBe(true);

  await waitForEditorLoad(page);
  await dismissBlockingModal(page);

  const { workspaceId: cloudWorkspaceId, docId: prevDocId } =
    await getWorkspaceRoute(page);
  if (prevDocId) {
    await expect(page.getByTestId(`editor-${prevDocId}`)).toBeVisible({
      timeout: 20_000,
    });
  }

  await clickNewPageButton(page);
  const newDocId = await waitForNewDocReady(page, {
    workspaceId: cloudWorkspaceId,
    prevDocId,
  });
  await waitForWorkspaceSynced(page, newDocId);
  await waitForNewDocReady(page, {
    workspaceId: cloudWorkspaceId,
    expectedDocId: newDocId,
  });
}

async function waitForWorkspaceSynced(page: Page, docId?: string) {
  await page.evaluate(async targetDocId => {
    const workspaceId = location.pathname.split('/')[2];
    const workspace = (
      window as typeof window & {
        currentWorkspace?: {
          engine: {
            doc: {
              waitForSynced(docId: string, abort: AbortSignal): Promise<void>;
            };
          };
        };
      }
    ).currentWorkspace;
    if (!workspaceId || !workspace) {
      throw new Error('Cloud workspace is unavailable');
    }
    const abort = AbortSignal.timeout(60_000);
    const docIds = [workspaceId, 'db$docProperties'];
    if (targetDocId) {
      docIds.push(targetDocId);
    }
    await Promise.all(
      docIds.map(id => workspace.engine.doc.waitForSynced(id, abort))
    );
  }, docId);
}

export async function enableShare(page: Page) {
  await page.getByTestId('cloud-share-menu-button').click();
  await page.getByTestId('share-link-menu-trigger').click();
  // click() waits for the menu item to be visible, stable and enabled.
  await page.getByTestId('share-link-menu-enable-share').click();
  await expect(page.getByTestId('share-link-menu-trigger')).toHaveText(
    'Read only',
    { timeout: 30_000 }
  );
}
