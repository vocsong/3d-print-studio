import { API, expect, owner, test } from './support/studio';
import { nav, navigate, visualEvidence } from './support/ui';

test('owner setup, invalid and valid login, keyboard access and responsive navigation', async ({ page, studio, isMobile }, info) => {
  expect((await page.request.get(`${studio.origin}${API}/projects`)).status()).toBe(401);
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Set up your studio' })).toBeVisible();
  const username = page.getByLabel('Username');
  const password = page.getByLabel('Password');
  await username.fill(owner.username);
  await password.fill(owner.password);
  await page.getByRole('button', { name: 'Create owner account' }).click();
  const library = page.getByRole('heading', { name: 'Model library' });
  await expect(library).toBeVisible();
  await nav(page);
  await page.getByRole('button', { name: /^Sign out/ }).click();

  const signIn = page.getByRole('button', { name: 'Sign in', exact: true });
  await expect(page.getByRole('heading', { name: 'Back to the workshop' })).toBeVisible();
  await visualEvidence(page, info, 'sign-in', [
    { name: 'Username', locator: username, interactive: true },
    { name: 'Password', locator: password, interactive: true },
    { name: 'Sign in', locator: signIn, interactive: true },
  ]);
  await username.fill(owner.username);
  await password.fill(owner.password);
  await signIn.click();
  await expect(library).toBeVisible();
  expect((await page.request.get(`${studio.origin}${API}/projects`)).status()).toBe(200);

  // Capture a real keyboard traversal from a clean document, rather than calling .focus().
  await page.reload();
  await expect(library).toBeVisible();
  const skip = page.getByRole('link', { name: 'Skip to content' });
  await page.keyboard.press('Tab');
  await expect(skip).toBeFocused();
  await expect(skip).toBeInViewport();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('main')).toBeFocused();

  const menu = page.getByRole('button', { name: 'Open navigation' });
  if (isMobile) {
    await expect(menu).toHaveAttribute('aria-expanded', 'false');
    const links = await nav(page);
    const close = page.getByRole('button', { name: 'Close navigation' });
    await expect(close).toHaveAttribute('aria-expanded', 'true');
    await visualEvidence(page, info, 'mobile-navigation', [
      { name: 'Close navigation', locator: close, interactive: true },
      { name: 'Discover link', locator: links.getByRole('link', { name: 'Discover' }), interactive: true },
    ]);
  }
  await navigate(page, 'Discover');
  await expect(page.getByRole('heading', { name: 'Find your next print' })).toBeVisible();
  if (isMobile) await expect(menu).toHaveAttribute('aria-expanded', 'false');
  await navigate(page, 'Library');
  await expect(library).toBeVisible();
  await visualEvidence(page, info, 'library', [
    { name: 'Import model', locator: page.getByRole('button', { name: 'Import model', exact: true }), interactive: true },
    { name: 'Search library', locator: page.getByRole('searchbox', { name: 'Search library' }), interactive: true },
    ...(isMobile ? [{ name: 'Open navigation', locator: menu, interactive: true }] : []),
  ]);

  // Check invalid credentials last: the API throttles retries after a failed login.
  await nav(page);
  await page.getByRole('button', { name: /^Sign out/ }).click();
  await expect(signIn).toBeVisible();
  await username.fill(owner.username);
  await password.fill('wrong-synthetic-password');
  await signIn.click();
  await expect(page.getByRole('alert')).toContainText('INVALID_CREDENTIALS');
  expect((await page.request.get(`${studio.origin}${API}/projects`)).status()).toBe(401);
});
