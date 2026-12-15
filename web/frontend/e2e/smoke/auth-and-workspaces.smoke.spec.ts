import { expect, test } from '@playwright/test';

test('auth boot and workspace list smoke path stays alive', async ({ page }) => {
  const pageErrors: string[] = [];
  page.on('pageerror', (error) => pageErrors.push(error.message));

  await page.route('**/api/v1/auth/refresh', async (route) => {
    await route.fulfill({
      status: 401,
      contentType: 'application/json',
      body: JSON.stringify({
        error: {
          code: 'unauthorized',
          message: 'Unauthorized',
        },
      }),
    });
  });

  await page.route('**/api/v1/auth/sign-in', async (route) => {
    const email = route.request().postDataJSON().email as string;
    const second = email === 'bob@local.test';
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        data: {
          accessToken: 'browser-smoke-token',
          sessionId: 'session-1',
          deviceId: 'device-1',
          user: {
            id: second ? 'user-2' : 'user-1',
            email,
            displayName: second ? '   ' : 'Smoke User',
          },
        },
      }),
    });
  });


  await page.route('**/api/v1/me/appearance', async (route) => {
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        data: {
          userId: 'user-1',
          isCustomized: false,
          appTheme: 'system',
          density: 'comfortable',
          reduceMotion: false,
          checklistItemSubmitMode: 'ctrl_enter',
          cardDetailsMode: 'drawer',
          createdAt: '2026-04-14T10:00:00Z',
          updatedAt: '2026-04-14T10:00:00Z',
        },
      }),
    });
  });

  await page.route('**/api/v1/workspaces', async (route) => {
    const request = route.request();
    if (request.method() !== 'GET') {
      await route.abort();
      return;
    }

    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        data: {
          items: [
            {
              id: 'workspace-1',
              name: 'Browser Smoke Workspace',
              slug: null,
              description: 'Short mocked workspace list for browser smoke.',
              visibility: 'private',
              ownerUserId: 'user-1',
              memberCount: 1,
              isArchived: false,
              createdAt: '2026-04-14T10:00:00Z',
              updatedAt: '2026-04-14T10:10:00Z',
              archivedAt: null,
            },
          ],
          pageInfo: {
            nextCursor: null,
            prevCursor: null,
            hasNextPage: false,
            hasPrevPage: false,
          },
        },
      }),
    });
  });

  await page.goto('/auth');

  await page.getByLabel('Email').fill('smoke-user@local.test');
  await page.getByLabel('Пароль').fill('password123');
  await page.locator('form').getByRole('button', { name: 'Войти' }).click();

  await expect(page.getByRole('heading', { name: 'Рабочие пространства' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Browser Smoke Workspace' })).toBeVisible();
  // Actual account menu, including compact widths and all theme tokens.
  const menu = page.locator('.account-menu');
  const summary = page.locator('.account-menu__summary');
  const avatar = page.locator('.account-menu__avatar');
  const popover = page.locator('.account-menu__popover');
  await expect(avatar).toHaveText('S');
  await expect(summary).toHaveAttribute('aria-label', 'Аккаунт: Smoke User');
  for (const width of [1280, 769, 320]) {
    await page.setViewportSize({ width, height: 900 });
    for (const theme of ['graphite', 'lemon', 'azure', 'silver']) {
      await page.evaluate((id) => { document.documentElement.dataset.uiTheme = id; }, theme);
      await expect(avatar).toHaveCSS('border-radius', '50%');
      const box = await avatar.boundingBox();
      expect(box?.width).toBe(28);
      expect(box?.height).toBe(28);
      const colors = await avatar.evaluate((element) => {
        const style = getComputedStyle(element);
        const probe = document.createElement('span');
        probe.style.backgroundColor = 'var(--accent-strong)';
        probe.style.color = 'var(--on-accent)';
        element.append(probe);
        const expected = getComputedStyle(probe);
        const result = [style.backgroundColor, style.color, expected.backgroundColor, expected.color];
        probe.remove();
        return result;
      });
      expect(colors.slice(0, 2)).toEqual(colors.slice(2));
      await summary.focus();
      await summary.press('Enter');
      await expect(menu).toHaveAttribute('open', '');
      await expect(page.getByRole('button', { name: 'Выйти на этом устройстве' })).toBeVisible();
      await expect(page.getByRole('button', { name: 'Выйти везде' })).toBeVisible();
      const popup = await popover.boundingBox();
      expect(popup).not.toBeNull();
      expect(popup!.x).toBeGreaterThanOrEqual(0);
      expect(popup!.x + popup!.width).toBeLessThanOrEqual(width + 1);
      await summary.press('Enter');
      await expect(menu).not.toHaveAttribute('open', '');
    }
  }
  const signOuts: string[] = [];
  await page.route('**/api/v1/auth/sign-out*', async (route) => {
    signOuts.push(new URL(route.request().url()).pathname);
    await route.fulfill({ json: { data: { signedOut: true, mode: 'test' } } });
  });
  await summary.click();
  await page.getByRole('button', { name: 'Выйти на этом устройстве' }).click();
  await expect(page.getByTestId('auth-page')).toBeVisible();
  await page.getByLabel('Email').fill('bob@local.test');
  await page.getByLabel('Пароль').fill('password123');
  await page.locator('form').getByRole('button', { name: 'Войти' }).click();
  await expect(avatar).toHaveText('B');
  await expect(summary).toHaveAttribute('aria-label', 'Аккаунт: bob@local.test');
  await summary.click();
  await page.getByRole('button', { name: 'Выйти везде' }).click();
  await expect(page.getByTestId('auth-page')).toBeVisible();
  expect(signOuts).toEqual(['/api/v1/auth/sign-out', '/api/v1/auth/sign-out-all']);
  await expect.poll(() => pageErrors).toEqual([]);
});
