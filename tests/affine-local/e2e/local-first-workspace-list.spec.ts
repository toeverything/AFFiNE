import { test } from '@affine-test/kit/playwright';
import { openHomePage } from '@affine-test/kit/utils/load-page';
import { waitForEditorLoad } from '@affine-test/kit/utils/page-logic';
import { clickSideBarAllPageButton } from '@affine-test/kit/utils/sidebar';
import {
  createLocalWorkspace,
  openWorkspaceListModal,
} from '@affine-test/kit/utils/workspace';
import { expect } from '@playwright/test';

test('just one item in the workspace list at first', async ({
  page,
  workspace,
}) => {
  await openHomePage(page);
  await waitForEditorLoad(page);
  const workspaceName = page.getByTestId('workspace-name');
  await workspaceName.click();
  await expect(page.getByTestId('workspace-card')).toHaveCount(1);
  const currentWorkspace = await workspace.current();

  expect(currentWorkspace.meta.flavour).toContain('local');
});

test('create one workspace in the workspace list', async ({
  page,
  workspace,
}) => {
  await openHomePage(page);
  await waitForEditorLoad(page);
  await createLocalWorkspace({ name: 'New Workspace' }, page);
  await openWorkspaceListModal(page);
  await expect(page.getByTestId('workspace-card')).toHaveCount(2);

  await page.keyboard.press('Escape');
  await clickSideBarAllPageButton(page);

  // The chart example is added after the two onboarding docs are imported.
  const expectedTitles = [
    'Getting Started',
    'How to use folder and Tags',
    'Explore charts',
  ];
  const docs = page.getByTestId('doc-list-item');
  async function expectStarterDocs() {
    await expect(docs).toHaveCount(expectedTitles.length);
    for (const title of expectedTitles) {
      await expect(docs.getByText(title, { exact: true })).toBeVisible();
    }
  }

  await expectStarterDocs();
  await page.reload();
  await expectStarterDocs();
  const currentWorkspace = await workspace.current();

  expect(currentWorkspace.meta.flavour).toContain('local');
});

test.skip('create multi workspace in the workspace list', async ({
  page,
  workspace,
}) => {
  await openHomePage(page);
  await waitForEditorLoad(page);
  await createLocalWorkspace({ name: 'New Workspace 2' }, page);
  await createLocalWorkspace({ name: 'New Workspace 3' }, page);

  // show workspace list
  const workspaceName = page.getByTestId('workspace-name');
  await workspaceName.click();

  await page.waitForTimeout(1000);

  {
    // check workspace list length
    const workspaceCards = page.getByTestId('workspace-card');
    await expect(workspaceCards).toHaveCount(3);
  }

  await page.reload();
  await openWorkspaceListModal(page);
  await page.getByTestId('workspace-card').nth(1).click();
  await page.waitForTimeout(500);

  const currentWorkspace = await workspace.current();

  expect(currentWorkspace.meta.flavour).toContain('local');

  await openWorkspaceListModal(page);
  await page.waitForTimeout(1000);
  const sourceElement = page.getByTestId('workspace-card').nth(2);
  const targetElement = page.getByTestId('workspace-card').nth(1);

  const sourceBox = await sourceElement.boundingBox();
  const targetBox = await targetElement.boundingBox();

  if (!sourceBox || !targetBox) {
    throw new Error('sourceBox or targetBox is null');
  }

  await page.mouse.move(
    sourceBox.x + sourceBox.width / 2,
    sourceBox.y + sourceBox.height / 2,
    {
      steps: 5,
    }
  );
  await page.mouse.down();
  await page.mouse.move(
    targetBox.x + targetBox.width / 2,
    targetBox.y + targetBox.height / 2,
    {
      steps: 5,
    }
  );
  await page.mouse.up();

  // check workspace list order
  await page.waitForFunction(
    () => {
      const cards = document.querySelectorAll('[data-testid="workspace-card"]');
      return (
        cards[1].textContent?.includes('New Workspace 3') &&
        cards[2].textContent?.includes('New Workspace 2')
      );
    },
    [],
    { timeout: 5000 }
  );

  await page.reload();
  await openWorkspaceListModal(page);

  await page.waitForTimeout(1000);
  // check workspace list length
  {
    const workspaceCards = page.getByTestId('workspace-card');
    await expect(workspaceCards).toHaveCount(3);
  }

  await page.getByTestId('draggable-item').nth(2).click();
  await page.evaluate(async () => {
    await new Promise(resolve => {
      window.addEventListener('affine:workspace:change', resolve, {
        once: true,
      });
    });
  });

  const nextWorkspace = await workspace.current();

  expect(currentWorkspace.meta.id).toBe(nextWorkspace.meta.id);
});
