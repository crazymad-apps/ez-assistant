import { test, expect, type Page } from '@playwright/test';
import { compatibilityHeaders } from '@ez-assistant/protocol';

test.use({ channel: 'chromium' });

async function command(type: string, payload: object) {
  const host = JSON.parse(process.env.EZ_ASSISTANT_E2E_BOOTSTRAP!);
  const response = await fetch(host.base_url + '/commands', {
    method: 'POST',
    headers: {
      ...compatibilityHeaders(),
      Authorization: 'Bearer ' + host.access_token,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify({
      request_id: crypto.randomUUID(),
      command: { scope: 'runtime', payload: { type, payload } },
    }),
  });
  expect(response.ok).toBeTruthy();
  return (await response.json()).result.payload.payload;
}

async function login(page: Page) {
  const fixture = JSON.parse(process.env.EZ_ASSISTANT_E2E_BOOTSTRAP!);
  const result = await fetch(fixture.base_url + '/auth/login', {
    method: 'POST',
    headers: {
      ...compatibilityHeaders(),
      Authorization: 'Bearer ' + fixture.access_token,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify({ method: 'desktop' }),
  });
  expect(result.ok).toBeTruthy();
  const { token } = await result.json();
  await page.goto(fixture.base_url + '/#token=' + encodeURIComponent(token));
}

test('F02 内置群：新建、@ 选择、群文件、改名、成员管理与解散', async ({ page }) => {
  test.setTimeout(90000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const suffix = Date.now().toString(36);
  const names = ['群甲' + suffix, '群乙' + suffix, '群丙' + suffix];
  for (const name of names) await command('create_assistant', { name, idempotency_key: 'f02-e2e-' + name });
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();

  // 新建：少于两个助理时不能创建。
  const groups = page.getByRole('navigation', { name: '群聊列表' });
  await groups.getByRole('button', { name: '新建群聊' }).click();
  const dialog = page.getByRole('dialog', { name: '新建群聊' });
  await dialog.getByRole('textbox', { name: '群名称' }).fill('项目群' + suffix);
  await dialog.getByText(names[0], { exact: true }).click();
  await expect(dialog.getByRole('button', { name: '创建' })).toBeDisabled();
  await dialog.getByText(names[1], { exact: true }).click();
  await dialog.getByRole('button', { name: '创建' }).click();
  await expect(dialog).toBeHidden();
  const view = page.getByRole('region', { name: '群聊' });
  await expect(view.getByRole('heading', { name: '项目群' + suffix })).toBeVisible();
  await expect(groups.getByRole('button', { name: new RegExp('项目群' + suffix) })).toHaveAttribute('aria-current', 'page');

  // 输入 @ 打开成员选择，选中后以标签显示，发送时带上并显示在消息上方。
  const input = view.getByRole('textbox', { name: '输入消息' });
  await expect(input).toHaveAttribute('placeholder', /不 @ 时群里所有助理都会回复/);
  // @ 按钮与相邻的图片按钮同尺寸、同为圆形、透明底，不显示下拉箭头。
  const at = view.getByRole('button', { name: '@ 助理' });
  const image = view.getByRole('button', { name: '发送图片' });
  const [atBox, imageBox] = [await at.boundingBox(), await image.boundingBox()];
  expect([atBox!.width, atBox!.height]).toEqual([imageBox!.width, imageBox!.height]);
  await expect(at).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  await expect(at).toHaveCSS('border-radius', await image.evaluate((e) => getComputedStyle(e).borderRadius));
  await expect(at).toHaveCSS('border-radius', '50%');
  await expect(at.locator('svg')).toHaveCount(1);
  await input.click();
  await input.pressSequentially('@');
  await page.getByRole('option', { name: names[1] }).click();
  await expect(view.getByLabel('已 @ 的助理')).toContainText('@' + names[1]);
  await expect(input).toHaveValue('');
  await input.fill('请整理一下');
  const chooser = page.waitForEvent('filechooser');
  await view.getByRole('button', { name: '添加附件', exact: true }).click();
  await (await chooser).setFiles({ name: '需求.txt', mimeType: 'text/plain', buffer: Buffer.from('群文件内容') });
  await expect(view.getByRole('button', { name: '发送', exact: true })).toBeEnabled();
  await view.getByRole('button', { name: '发送', exact: true }).click();
  const log = view.getByRole('log', { name: '群聊记录' });
  const sent = log.locator('article[data-owner="true"]').first();
  await expect(sent).toContainText('@' + names[1]);
  await expect(sent).toContainText('请整理一下');
  await expect(sent.getByRole('group', { name: '附件 需求.txt' })).toBeVisible();
  await expect(view.getByLabel('已 @ 的助理')).toBeHidden();
  // 末条消息不被浮在上方的输入框遮住。
  const dockTop = await view.locator('[class*="composer_dock"]').evaluate((el) => el.getBoundingClientRect().top);
  const sentBottom = await sent.evaluate((el) => el.getBoundingClientRect().bottom);
  expect(sentBottom).toBeLessThanOrEqual(dockTop + 1);

  // 引用与正文在同一个气泡里，与私聊一致。
  await sent.getByText('请整理一下').hover();
  await sent.getByRole('button', { name: '引用' }).click();
  await input.fill('收到请回复');
  await view.getByRole('button', { name: '发送', exact: true }).click();
  const quoted = log.locator('article[data-owner="true"]', { hasText: '收到请回复' });
  await expect(quoted.getByText('发送中')).toHaveCount(0);
  await expect.poll(() => quoted.last().getByText('收到请回复').evaluate((node) =>
    node.closest('[class*="bubble"]')?.textContent?.includes('我：') ?? false)).toBe(true);

  // 右侧栏：改名、添加与移出成员、解散。
  await view.getByRole('button', { name: '展开群信息' }).click();
  const panel = page.locator('aside[aria-label="群信息"]');
  const rename = panel.getByRole('textbox', { name: '群名称' });
  await rename.fill('新名字' + suffix);
  await rename.press('Enter');
  await expect(view.getByRole('heading', { name: '新名字' + suffix })).toBeVisible();
  await panel.getByRole('button', { name: '添加成员' }).click();
  await page.getByRole('option', { name: names[2] }).click();
  await expect(panel.getByText(names[2], { exact: true })).toBeVisible();
  await panel.getByRole('button', { name: '移出 ' + names[0] }).click();
  await expect(panel.getByText(names[0], { exact: true })).toBeHidden();
  await expect(view.getByText('2 位助理')).toBeVisible();
  await panel.getByRole('button', { name: '解散群聊' }).click();
  const confirm = page.getByRole('dialog', { name: '解散群聊' });
  await expect(confirm).toContainText('解散后群消息和文件都会删除');
  await confirm.getByRole('button', { name: '解散' }).click();
  await expect(groups.getByRole('button', { name: new RegExp('新名字' + suffix) })).toBeHidden();
  await expect(page.getByRole('region', { name: '群聊' })).toBeHidden();
  const visible = await page.locator('body').innerText();
  expect(visible).not.toMatch(/主控|分身/);
  expect(errors).toEqual([]);
});
