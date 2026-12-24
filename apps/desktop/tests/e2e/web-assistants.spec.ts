import { test, expect, type Page } from '@playwright/test';
import { compatibilityHeaders } from '@ez-assistant/protocol';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';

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
/** F03：助理设置入口在右侧栏资料区块；右侧栏默认收起，先展开再进入设置。 */
async function openAssistantSettings(page: Page) {
  const toggle = page.getByRole('button', { name: '展开助理信息' });
  if (await toggle.count()) await toggle.click();
  await page.locator('aside[aria-label="助理信息"]').getByRole('button', { name: '助理设置', exact: true }).click();
}

async function expectActionsAtBubbleEdge(page: Page, owner: boolean) {
  const log = page.getByRole('log', { name: '私聊记录' });
  const message = log.locator(`article[data-owner="${owner}"]`).first();
  const actions = message.getByRole('group', { name: '消息操作' });
  await actions.locator("xpath=preceding-sibling::*[1]").hover();
  await expect(actions).toHaveCSS('opacity', '1');
  const layout = await actions.evaluate((element) => {
    const bubble = element.previousElementSibling!.getBoundingClientRect();
    const box = element.getBoundingClientRect();
    const log = element.closest('[role="log"]')!;
    const viewport = log.getBoundingClientRect();
    return {
      bottomOffset: Math.abs(bubble.bottom - box.bottom),
      before: box.right < bubble.left,
      after: box.left > bubble.right,
      fits: box.left >= viewport.left && box.right <= viewport.right && log.scrollWidth <= log.clientWidth,
      background: getComputedStyle(element).backgroundColor,
      pageBackground: getComputedStyle(log).backgroundColor,
    };
  });
  expect(layout.bottomOffset).toBeLessThan(1);
  expect(owner ? layout.before : layout.after).toBeTruthy();
  expect(layout.fits).toBeTruthy();
  expect(layout.background).not.toBe('rgba(0, 0, 0, 0)');
  expect(layout.background).not.toBe(layout.pageBackground);
}

async function expectMessageSpacing(page: Page, previousOwner: boolean, nextOwner: boolean) {
  const log = page.getByRole('log', { name: '私聊记录' });
  const next = log.locator(`article[data-owner="${previousOwner}"] + article[data-owner="${nextOwner}"]`).first();
  const gap = await next.evaluate((row) =>
    row.getBoundingClientRect().top - row.previousElementSibling!.getBoundingClientRect().bottom,
  );
  expect(gap).toBeCloseTo(previousOwner === nextOwner ? 16 : 24, 0);
}

async function composerLayout(page: Page, sendLabel: string) {
  const input = page.getByRole('textbox', { name: '输入消息', exact: true });
  const add = page.getByRole('button', { name: '添加附件', exact: true });
  const send = page.getByRole('button', { name: sendLabel, exact: true });
  await expect(input).toBeVisible();
  const text = (await input.boundingBox())!;
  const left = (await add.boundingBox())!;
  const right = (await send.boundingBox())!;
  return {
    height: text.height,
    addSize: [left.width, left.height],
    sendSize: [right.width, right.height],
    leftInset: left.x - text.x,
    rightInset: text.x + text.width - right.x - right.width,
    toolbarGap: left.y - text.y - text.height,
    bottomOffset: right.y + right.height - left.y - left.height,
  };
}

test('模式分段开关一次点击切换，四套主题下当前段清楚，方向键可切换', async ({ page }, info) => {
  await login(page);
  const group = page.getByRole('radiogroup', { name: '工作模式' });
  const collaboration = group.getByRole('radio', { name: '协作模式' });
  const assistant = group.getByRole('radio', { name: '助理模式' });
  for (const theme of ['default_light', 'solarized_dark', 'monokai', 'solarized_light']) {
    await page.evaluate((value) => localStorage.setItem('ez-assistant:theme', value), theme);
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(collaboration).toHaveAttribute('aria-checked', 'true');
    await expect(assistant).toHaveAttribute('aria-checked', 'false');
    await expect(assistant).toHaveAttribute('title', '把工作交给助理');
    // 当前段浮起，与另一段底色不同；两段等宽。
    const selected = await collaboration.evaluate((el) => getComputedStyle(el).backgroundColor);
    expect(selected).not.toBe(await assistant.evaluate((el) => getComputedStyle(el).backgroundColor));
    const [a, b] = [(await collaboration.boundingBox())!, (await assistant.boundingBox())!];
    expect(Math.abs(a.width - b.width)).toBeLessThan(1);
    expect(Math.abs(a.y - b.y)).toBeLessThan(1);
    const box = (await group.boundingBox())!;
    await page.screenshot({ path: info.outputPath('mode-switch-' + theme + '.png'), clip: {
      x: box.x - 12, y: box.y - 12, width: box.width + 24, height: box.height + 24,
    } });
  }
  // 一次点击切换，侧栏立即换成助理列表。
  await assistant.click();
  await expect(assistant).toHaveAttribute('aria-checked', 'true');
  await expect(page.getByRole('complementary', { name: '会话导航' }).getByRole('button', { name: '新建助理' })).toBeVisible();
  // 方向键在两段之间切换，焦点跟随。
  await assistant.press('ArrowLeft');
  await expect(collaboration).toHaveAttribute('aria-checked', 'true');
  await expect(collaboration).toBeFocused();
  await expect(page.getByRole('button', { name: '新建会话', exact: true })).toBeVisible();
});

test('个人版助理聊天、重试、模式记忆和删除使用相同的 Host 记录', async ({ page }, info) => {
  test.setTimeout(90000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await login(page);
  async function mode(label: string) {
    await page.getByRole('radio', { name: label }).click();
  }
  await mode('协作模式');
  await page.getByRole('button', { name: '新建会话', exact: true }).click();
  const collaborationLayout = await composerLayout(page, '发送消息');
  expect(collaborationLayout.height).toBe(46);
  expect(collaborationLayout.toolbarGap).toBeGreaterThan(0);
  const file = { name: '报价.txt', mimeType: 'text/plain', buffer: Buffer.from('隔离报价') };
  const attachment = page.getByRole('button', { name: '查看附件 报价.txt', exact: true });
  async function attachmentStyle() {
    await expect(attachment).toBeVisible();
    return attachment.evaluate((button) => {
      const card = button.parentElement!;
      const style = getComputedStyle(card);
      return {
        height: card.getBoundingClientRect().height, radius: style.borderRadius,
        background: style.backgroundColor, gap: getComputedStyle(card.parentElement!).gap,
        compact: card.clientWidth < card.parentElement!.clientWidth / 2,
      };
    });
  }
  const collaborationChooser = page.waitForEvent('filechooser');
  await page.getByRole('button', { name: '添加附件', exact: true }).click();
  await (await collaborationChooser).setFiles(file);
  const collaborationCard = await attachmentStyle();
  expect(collaborationCard.compact).toBe(true);
  await page.getByRole('button', { name: '移除附件 报价.txt' }).click();
  const expand = page.getByRole('button', { name: '展开会话栏', exact: true });
  async function collapsedToggleStyle() {
    await page.getByRole('button', { name: '收起会话栏', exact: true }).click();
    await expect(expand).toBeVisible();
    const style = await expand.evaluate((el) => {
      const css = getComputedStyle(el);
      return [css.width, css.height, css.borderWidth, css.backgroundColor, css.color];
    });
    await expand.click();
    return style;
  }
  const collaborationToggle = await collapsedToggleStyle();
  await mode('助理模式');
  expect(await collapsedToggleStyle()).toEqual(collaborationToggle);
  await expect(page.getByRole('heading', { name: '还没有助理' })).toBeVisible();
  async function create(name: string, avatar = false) {
    await page.getByRole('button', { name: '新建助理', exact: true }).first().click();
    const dialog = page.getByRole('region', { name: '新建助理', exact: true });
    await dialog.getByLabel('名称', { exact: true }).fill(name);
    if (avatar) {
      await dialog.locator('input[type="file"]').setInputFiles({
        name: 'avatar.png',
        mimeType: 'image/png',
        buffer: await readFile(join(import.meta.dirname, '../../src-tauri/icons/32x32.png')),
      });
      const crop = page.getByRole('dialog', { name: '裁剪头像' });
      await crop.getByRole('slider').fill('1.5');
      await crop.getByRole('button', { name: '使用', exact: true }).click();
      await dialog.getByRole('switch', { name: '禁止使用 Shell' }).check();
    }
    await dialog.getByRole('button', { name: '创建', exact: true }).click();
    await expect(page.getByRole('heading', { name, exact: true })).toBeVisible();
  }
  await create('财务助理');
  await create('采购助理', true);
  const privateChat = page.getByRole('region', { name: '助理私聊' });
  await expect(privateChat.locator('header').getByRole('button', { name: '助理操作' })).toHaveCount(0);
  const list = page.getByRole('navigation', { name: '助理列表' });
  const finance = list.getByRole('button', { name: /财务助理/ });
  await finance.hover();
  await expect(list.getByRole('button', { name: '助理操作' })).toHaveCount(0);
  const position = { x: 30, y: 15 };
  const row = (await finance.boundingBox())!;
  await finance.click({ button: 'right', position });
  const menu = page.getByRole('menu', { name: '助理操作' });
  await expect(menu).toBeVisible();
  const box = (await menu.boundingBox())!;
  expect(Math.abs(box.x - row.x - position.x)).toBeLessThan(1);
  expect(Math.abs(box.y - row.y - position.y)).toBeLessThan(1);
  await expect(privateChat.getByRole('heading', { name: '采购助理', exact: true })).toBeVisible();
  await menu.getByRole('menuitem', { name: '助理设置' }).click();
  const editor = page.getByRole('region', { name: '助理设置', exact: true });
  await expect(editor.getByLabel('名称', { exact: true })).toHaveValue('财务助理');
  await editor.getByRole('button', { name: '取消', exact: true }).click();
  // 编辑时会选中该助理；返回后切回原来的助理。
  await expect(privateChat.getByRole('heading', { name: '财务助理', exact: true })).toBeVisible();
  await list.getByRole('button', { name: /采购助理/ }).click();
  await finance.press('Shift+F10');
  await expect(menu.getByRole('menuitem', { name: '助理设置' })).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(menu.getByRole('menuitem', { name: '删除助理' })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(menu).toHaveCount(0);
  await expect(finance).toBeFocused();
  await expect(page.getByText('受限', { exact: true })).toBeVisible();
  const log = page.getByRole('log', { name: '私聊记录' });
  const input = page.getByRole('textbox', { name: '输入消息', exact: true });
  expect(await composerLayout(page, '发送')).toEqual(collaborationLayout);
  await input.locator('..').screenshot({ path: info.outputPath('composer.png'), animations: 'disabled' });
  await expect(page.getByRole('button', { name: '发送', exact: true })).toBeDisabled();
  await input.fill(Array.from({ length: 10 }, (_, i) => String(i)).join('\n'));
  await expect(input).toHaveCSS('height', '184px');
  await input.fill('第一行');
  await input.press('Shift+Enter');
  await expect(input).toHaveValue('第一行\n');
  // WebKit 可在 compositionend 同一帧送出候选确认的 Enter。
  await input.evaluate((element) => {
    element.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    element.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    element.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    element.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true }));
  });
  await expect(input).toHaveValue('第一行\n');
  await expect(log.locator('article')).toHaveCount(0);
  await input.fill('F01_IM_CHECK');
  await input.press('Enter');
  await expect(log.getByText('已送达', { exact: true })).toBeVisible();
  // 模型难免输出 Markdown：助理气泡按 Markdown 渲染，不露出标记符号；复制仍取原文。
  const rendered = log.locator('article').filter({ hasText: '已核对 报价表。' });
  await expect(rendered.locator('strong, [data-streamdown="strong"]')).toHaveText('报价表');
  await expect(log.getByText('**', { exact: false })).toHaveCount(0);
  await expect(log.getByText('内部执行完成')).toHaveCount(0);
  await expectMessageSpacing(page, true, false);
  const first = log.locator('article').first();
  // 在浏览器内捕获复制文本，避免测试改写系统剪贴板。
  await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText: async (text: string) => { document.documentElement.dataset.copied = text; } },
  }));
  // 助理气泡复制原文（含 Markdown 标记）。
  await rendered.focus();
  await page.keyboard.press('Tab');
  await expect(rendered.getByRole('button', { name: '复制' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.locator('html')).toHaveAttribute('data-copied', '已核对 **报价表**。');
  const copy = first.getByRole('button', { name: '复制' });
  const firstActions = first.getByRole('group', { name: '消息操作' });
  const body = first.getByText('F01_IM_CHECK', { exact: true });
  await body.hover();
  await expect(firstActions).toHaveCSS('opacity', '1');
  await copy.click();
  await input.hover();
  await expect(firstActions).toHaveCSS('opacity', '0');
  // 主人气泡在右侧，指针悬停在这行左侧留白时操作条应收起。
  await first.hover({ position: { x: 3, y: 3 } });
  await expect(firstActions).toHaveCSS('opacity', '0');
  await body.hover();
  await expect(firstActions).toHaveCSS('opacity', '1');
  await page.evaluate(() => window.dispatchEvent(new Event('blur')));
  await expect(firstActions).toHaveCSS('opacity', '0');
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(firstActions).toHaveCSS('opacity', '0');
  await body.hover({ position: { x: 2, y: 2 } });
  await expect(firstActions).toHaveCSS('opacity', '1');
  await input.hover();
  await first.focus();
  await page.keyboard.press('Tab');
  await expect(copy).toBeFocused();
  await expect(first.getByRole('group', { name: '消息操作' })).toHaveCSS('opacity', '1');
  await page.keyboard.press('Enter');
  await expect(page.locator('html')).toHaveAttribute('data-copied', 'F01_IM_CHECK');
  await first.getByRole('button', { name: '引用' }).click();
  await expect(first.getByRole('group', { name: '消息操作' }).locator(':scope > :not(button)')).toHaveCount(0);
  const draftQuote = page.getByRole('button', { name: '取消引用' }).locator('..');
  await expect(draftQuote).not.toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  const chooser = page.waitForEvent('filechooser');
  await page.getByRole('button', { name: '添加附件', exact: true }).click();
  await (await chooser).setFiles(file);
  await expect(attachment).toContainText('已上传');
  expect(await attachmentStyle()).toEqual(collaborationCard);
  await attachment.click();
  const fileDetail = page.getByRole('dialog', { name: file.name });
  await expect(fileDetail.locator('pre')).toHaveText('隔离报价');
  await fileDetail.getByRole('button', { name: '关闭附件详情' }).click();
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await expect(log.getByRole('button', { name: '下载' })).toBeVisible();
  const quote = log.getByRole('button', { name: '我：F01_IM_CHECK' });
  await expect(quote).not.toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  await expect(quote.locator('xpath=ancestor::article').getByRole('button', { name: '复制' })).toBeDisabled();
  await quote.click();
  // The Host committed the send. Its history receipt settles the pending bubble even if HTTP is lost.
  const keys: string[] = [];
  await page.route('**/commands', async (route) => {
    const body = route.request().postDataJSON();
    const command = body?.command?.payload;
    if (command?.type !== 'send_assistant_message' || command.payload.parts[0]?.text !== '结果未知') {
      await route.continue();
      return;
    }
    keys.push(command.payload.idempotency_key);
    if (keys.length > 1) {
      await route.continue();
      return;
    }
    const committed = await route.fetch();
    expect(committed.ok()).toBeTruthy();
    await route.abort('failed');
  });
  await input.fill('结果未知');
  await input.press('Enter');
  const pending = log.locator('article').filter({ hasText: '结果未知' });
  await expect(pending).toContainText('已送达');
  await expect(pending).toHaveCount(1);
  expect(keys).toHaveLength(1);
  await page.unroute('**/commands');
  await input.fill('未发送草稿');
  await mode('协作模式');
  await expect(page.getByRole('navigation', { name: '助理列表' })).toHaveCount(0);
  await mode('助理模式');
  await expect(input).toHaveValue('未发送草稿');
  await expect
    .poll(() => page.evaluate(() => JSON.parse(localStorage.getItem('ez-assistant:view') ?? '{}').assistant_view?.mode))
    .toBe('assistant');
  await page.reload();
  await expect(page.getByRole('heading', { name: '采购助理', exact: true })).toBeVisible();
  const cdp = await page.context().newCDPSession(page);
  for (const theme of ['default_light', 'monokai', 'solarized_light', 'solarized_dark']) {
    await page.evaluate((theme) => localStorage.setItem('ez-assistant:theme', theme), theme);
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    for (const zoom of [1, 1.25, 1.5]) {
      await cdp.send('Emulation.setDeviceMetricsOverride', {
        width: Math.floor(1280 / zoom),
        height: Math.floor(720 / zoom),
        deviceScaleFactor: zoom,
        mobile: false,
      });
      await expectActionsAtBubbleEdge(page, true);
      await expectActionsAtBubbleEdge(page, false);
      await expect(input).toBeInViewport();
      await expect(log.getByRole('button', { name: '下载' })).toBeVisible();
    }
    await page.screenshot({ path: info.outputPath(theme + '.png'), animations: 'disabled' });
  }
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 420, height: 740, deviceScaleFactor: 1, mobile: false });
  await expectActionsAtBubbleEdge(page, true);
  await expectActionsAtBubbleEdge(page, false);
  await cdp.send('Emulation.clearDeviceMetricsOverride');
  const download = page.waitForEvent('download');
  await log.getByRole('button', { name: '下载' }).click();
  expect((await download).suggestedFilename()).toBe('报价.txt');
  await openAssistantSettings(page);
  await page.getByRole('region', { name: '助理设置', exact: true }).getByRole('button', { name: '删除助理', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '删除助理', exact: true });
  await expect(dialog.getByText(/条私聊记录和 1 个文件/)).toBeVisible();
  await dialog.getByRole('button', { name: '确认删除', exact: true }).click();
  await expect(page.getByLabel('助理私聊').getByRole('heading', { name: '财务助理', exact: true })).toBeVisible();
  expect(errors).toEqual([]);
});

test('从智能体创建、切换模型、头像更新、附件重试和异端删除', async ({ page }, info) => {
  await command('save_personal_agent', {
    expected_revision: null,
    config: { name: '报表专家', description: '测试配置', prompt: '核对报表', skills: [], mcp: [] },
  });
  const source = 'workflow-document-generator';
  await page.route('**/commands', async (route) => {
    if (route.request().postDataJSON()?.command?.payload?.type !== 'list_mcp_server_options') {
      await route.continue();
      return;
    }
    const response = await route.fetch();
    const json = await response.json();
    json.result.payload.payload.servers.push({
      server_key: 'fixture_docs', display_name: source, plugin_name: null, description: '', visible_tool_count: 1,
    });
    await route.fulfill({ response, json });
  });
  await login(page);
  await page.getByRole('button', { name: '智能体管理', exact: true }).click();
  await page.getByRole('button', { name: '报表专家的操作' }).click();
  await page.getByRole('menuitem', { name: '创建助理' }).click();
  const form = page.getByRole('region', { name: '新建助理', exact: true });
  const name = form.getByRole('textbox', { name: '名称', exact: true });
  await expect(name).toBeFocused();
  await expect(name).toHaveValue('报表专家');
  const specialist = form.getByRole('checkbox', { name: /报表专家/ });
  await expect(specialist).toBeChecked();
  const row = specialist.locator('xpath=ancestor::label[1]');
  await expect(row).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  await form.getByText('可用的 MCP 服务', { exact: true }).click();
  const metadata = form.getByText(source, { exact: true });
  const mcp = form.getByRole('checkbox', { name: new RegExp(source) });
  await mcp.check();
  await expect(mcp.locator('xpath=ancestor::label[1]')).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  const lines = await metadata.evaluate((element) => {
    const range = document.createRange();
    range.selectNodeContents(element);
    return range.getClientRects().length;
  });
  expect(lines).toBe(1);
  const hint = form.getByText('助理及其派生会话都无法运行命令，包括后台命令。', { exact: true });
  const sharesLine = () => hint.evaluate((element) => {
    const title = element.previousElementSibling!.getBoundingClientRect();
    return title.bottom > element.getBoundingClientRect().top;
  });
  expect(await sharesLine()).toBe(true);
  const viewport = page.viewportSize()!;
  await page.setViewportSize({ width: 360, height: 740 });
  expect(await sharesLine()).toBe(false);
  expect(await form.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
  await page.setViewportSize(viewport);
  await mcp.uncheck();
  await page.unroute('**/commands');
  await specialist.press('Space');
  await expect(specialist).not.toBeChecked();
  await specialist.press('Space');
  const search = form.getByRole('textbox', { name: '搜索专业智能体' });
  await search.fill('无匹配的名称');
  await expect(form.getByText('没有匹配的智能体')).toBeVisible();
  await search.fill('');
  await expect(specialist).toBeChecked();
  const avatar_button = form.getByRole('button', { name: '选择助理头像' });
  await expect(avatar_button).toHaveCSS('height', '64px');
  await expect(avatar_button).toHaveCSS('width', '64px');
  await form.getByRole('button', { name: '创建', exact: true }).click();
  await expect(page.getByRole('heading', { name: '报表专家', exact: true })).toBeVisible();
  const info_toggle = page.getByRole('button', { name: '展开助理信息' });
  if (await info_toggle.count()) await info_toggle.click();
  const model = page.locator('aside[aria-label="助理信息"]').getByRole('button', { name: '聊天模型', exact: true });
  await model.click();
  await page.getByRole('menuitem', { name: /离线测试服务商/ }).click();
  await page.getByRole('menuitemradio', { name: 'alternate-offline-model', exact: true }).click();
  await expect(model).toHaveText(/alternate-offline-model/);
  const avatar = await readFile(join(import.meta.dirname, '../../src-tauri/icons/32x32.png'));
  await openAssistantSettings(page);
  const settings = page.getByRole('region', { name: '助理设置', exact: true });
  await settings.locator('input[type=file]').setInputFiles({ name: '头像.png', mimeType: 'image/png', buffer: avatar });
  await page.getByRole('dialog', { name: '裁剪头像' }).getByRole('button', { name: '使用' }).click();
  await page.route('**/assistants/*/avatar', async (route) =>
    route.request().method() === 'POST' ? route.abort('failed') : route.continue(),
  );
  await settings.getByRole('button', { name: '保存', exact: true }).click();
  await expect(settings.getByRole('alert')).toContainText('头像未能保存');
  await page.unroute('**/assistants/*/avatar');
  await settings.getByRole('button', { name: '保存', exact: true }).click();
  await expect(settings).toHaveCount(0);
  const area = page.getByRole('region', { name: '助理私聊' });
  const listAvatar = page.getByRole('navigation', { name: '助理列表' }).locator('button[aria-current="page"] img');
  await expect(listAvatar).toBeVisible();
  await expect(area.locator('header img')).toHaveCount(0);
  await page.route('**/assistants/*/chat/files', (route) => route.abort('failed'));
  await area.locator('input[type=file]:not([accept])').setInputFiles({ name: '预览.png', mimeType: 'image/png', buffer: avatar });
  const retry = area.getByRole('button', { name: '重试上传 预览.png' });
  await expect(retry).toBeVisible();
  await expect(area.getByRole('button', { name: '发送', exact: true })).toBeDisabled();
  const draftImage = area.getByRole('button', { name: '查看附件 预览.png' });
  await draftImage.click();
  const preview = page.getByRole('dialog', { name: '预览.png' });
  await expect(preview.getByRole('img', { name: '预览.png' })).toBeVisible();
  await expect(preview.getByRole('toolbar', { name: '图片缩放' })).toBeVisible();
  await preview.getByRole('button', { name: '关闭附件详情' }).click();
  await page.unroute('**/assistants/*/chat/files');
  await area.locator('input[type=file]:not([accept])').setInputFiles({ name: '说明.txt', mimeType: 'text/plain', buffer: Buffer.from('附件说明') });
  const note = area.getByRole('button', { name: '查看附件 说明.txt' });
  await expect(note).toContainText('已上传');
  await retry.click();
  await expect(draftImage).toContainText('已上传');
  const imageBox = (await draftImage.boundingBox())!;
  const noteBox = (await note.boundingBox())!;
  expect(noteBox.x).toBeGreaterThan(imageBox.x + imageBox.width);
  expect(noteBox.y).toBeCloseTo(imageBox.y, 0);
  await area.getByRole('textbox', { name: '输入消息', exact: true }).locator('..')
    .screenshot({ path: info.outputPath('composer-attachment.png'), animations: 'disabled' });
  await area.getByRole('button', { name: '移除附件 说明.txt' }).click();
  await expect(note).toHaveCount(0);
  await area.getByRole('button', { name: '发送', exact: true }).click();
  await area.getByRole('button', { name: /预览.png/ }).click();
  await expect(page.getByRole('dialog', { name: '预览.png' }).getByRole('img')).toBeVisible();
  await page.getByRole('button', { name: '关闭', exact: true }).click();
  await openAssistantSettings(page);
  await settings.getByRole('button', { name: '移除', exact: true }).click();
  await settings.getByRole('button', { name: '保存', exact: true }).click();
  await expect(listAvatar).toHaveCount(0);
  await openAssistantSettings(page);
  await settings.getByRole('button', { name: '删除助理', exact: true }).click();
  await page.getByRole('dialog', { name: '删除助理' }).getByRole('button', { name: '取消', exact: true }).click();
  const item = (await command('list_assistants', {})).assistants.find((a: { name: string }) => a.name === '报表专家');
  expect(item.specialist_agents).toHaveLength(1);
  expect(item.avatar_hash).toBeNull();
  expect(item.model_selection.model_id).toBe('alternate-offline-model');
  const id = { assistant_id: item.assistant_id };
  const { confirmation_token } = await command('prepare_delete_assistant', id);
  await command('delete_assistant', { ...id, confirmation_token });
  await expect(page.getByRole('heading', { name: '该助理已被删除' })).toBeVisible();
  await page.getByRole('button', { name: '返回助理列表' }).click();
  await expect(page.getByRole('heading', { name: '报表专家', exact: true })).toHaveCount(0);
});

test('旧消息引用按标识向前加载，重开后恢复阅读位置，模型失败保留主人来信', async ({ page }) => {
  test.setTimeout(60000);
  const { assistant_id } = await command('create_assistant', {
    name: '历史助理',
    idempotency_key: crypto.randomUUID(),
  });
  const send = (message: string, reply_to_message_id?: string) =>
    command('send_assistant_message', {
      assistant_id,
      parts: [{ type: 'text', text: message }],
      reply_to_message_id,
      idempotency_key: crypto.randomUUID(),
    });
  const original = await send('第一份报价');
  for (let i = 0; i < 51; i++) await send('历史记录 ' + i);
  await send('请核对第一份', original.message_id);
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  const log = page.getByRole('log', { name: '私聊记录' });
  const quote = log.getByRole('button', { name: '我：第一份报价' });
  await quote.click();
  const first = log.locator('[data-message-id="' + original.message_id + '"]');
  await expect(first).toBeInViewport();
  await expectMessageSpacing(page, true, true);
  await expect(first).toBeFocused();
  await expect
    .poll(() =>
      page.evaluate(
        (id) => JSON.parse(localStorage.getItem('ez-assistant:view') ?? '{}').assistant_view?.positions[id]?.anchor,
        assistant_id,
      ),
    )
    .toBe(original.message_id);
  await page.reload();
  await expect(first).toBeInViewport();
  const input = page.getByRole('textbox', { name: '输入消息', exact: true });
  await input.fill('F01_IM_FAILURE');
  await input.press('Enter');
  const failed = log.locator('article').filter({ hasText: 'F01_IM_FAILURE' });
  await expect(failed.getByText('处理失败', { exact: true })).toBeVisible();
  await failed.locator('xpath=following-sibling::*[1]').getByRole('button', { name: '更换模型' }).click();
  await expect(page.getByRole('menuitemradio', { name: /跟随默认模型/ })).toBeVisible();
  await page.keyboard.press('Escape');
  const records = await command('get_assistant_chat', { assistant_id, limit: 100 });
  expect(records.messages.filter((m: { parts: {text?: string}[] }) => m.parts[0]?.text === 'F01_IM_FAILURE')).toHaveLength(1);
  const { confirmation_token } = await command('prepare_delete_assistant', { assistant_id });
  await command('delete_assistant', { assistant_id, confirmation_token });
});

test.describe('助理系统通知', () => {
  test('仅通知后台收到的发布消息，点击直达相应私聊', async ({ page, context }) => {
    await context.grantPermissions(['notifications']);
    await context.addInitScript(() => {
      localStorage.setItem('ez-assistant:system-notifications', 'true');
      const receipts: Notification[] = [];
      Object.assign(window, { assistantReceipts: receipts });
      window.Notification = new Proxy(window.Notification, {
        get: (ctor, key) => Reflect.get(ctor, key, ctor),
        construct: (ctor, args) => {
          const note = Reflect.construct(ctor, args) as Notification;
          receipts.push(note);
          return note;
        },
      });
    });
    await login(page);
    await expect(page.getByRole('radio', { name: '助理模式' })).toBeVisible();
    const cdp = await context.newCDPSession(page);
    await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: false });
    const other = await context.newPage();
    await other.goto('about:blank');
    await other.bringToFront();
    const { assistant_id } = await command('create_assistant', {
      name: '通知助理',
      idempotency_key: crypto.randomUUID(),
    });
    await command('send_assistant_message', {
      assistant_id,
      parts: [{ type: 'text', text: 'F01_IM_CHECK' }],
      idempotency_key: crypto.randomUUID(),
    });
    const titles = () =>
      page.evaluate(() =>
        (window as unknown as { assistantReceipts: Notification[] }).assistantReceipts.map((n) => n.title),
      );
    await expect.poll(titles).toEqual(['通知助理']);
    await expect.poll(async () => (await command('get_assistant_chat', { assistant_id })).typing).toBe(false);
    await page.evaluate(() =>
      (window as unknown as { assistantReceipts: Notification[] }).assistantReceipts[0].dispatchEvent(
        new Event('click'),
      ),
    );
    await expect(page.getByRole('heading', { name: '通知助理', exact: true })).toBeVisible();
    await expect(page.getByRole('log').locator('article').filter({ hasText: '已核对 报价表。' })).toBeVisible();
    expect(await titles()).toEqual(['通知助理']);
    await other.close();
  });
});

test('私聊输入框浮在消息之上，增高时保留末条头像和历史阅读位置', async ({ page }, info) => {
  const name = '浮动输入框助理';
  const { assistant_id } = await command('create_assistant', { name, idempotency_key: crypto.randomUUID() });
  const send = (message: string) => command('send_assistant_message', {
    assistant_id, parts: [{ type: 'text', text: message }], idempotency_key: crypto.randomUUID(),
  });
  await send(['F01_IM_CHECK', ...Array.from({ length: 40 }, (_, i) => `第 ${i + 1} 项`)].join('\n'));
  await page.addInitScript(() => localStorage.setItem('ez-assistant:theme', 'solarized_light'));
  await login(page);
  const input = page.getByRole('textbox', { name: '输入消息', exact: true });
  const sizes = [1440, 960];
  const viewport = page.viewportSize()!;
  const resize = (width: number) => page.setViewportSize({ ...viewport, width });
  const composerEdges = () => input.evaluate((field) => {
    const column = field.closest('[data-conversation-area], section[aria-label="助理私聊"]')!.getBoundingClientRect();
    const box = field.parentElement!.getBoundingClientRect();
    return { left: box.left - column.left, right: column.right - box.right, bottom: column.bottom - box.bottom };
  });
  await resize(sizes[0]);
  await page.getByRole('complementary', { name: '会话导航' }).getByRole('button', { name: /^M2 临时会话/ }).first().click();
  await expect(page.locator('[data-conversation-area]')).toHaveAttribute('data-new-session', 'false');
  const closeResources = page.getByRole('button', { name: '收起资源栏', exact: true });
  if (await closeResources.isVisible()) await closeResources.click();
  await expect(page.locator('[data-shell-sidebar="right"]')).toHaveCSS('width', '0px');
  const baseline = new Map<number, Awaited<ReturnType<typeof composerEdges>>>();
  for (const width of sizes) {
    await resize(width);
    await expect(input).toBeVisible();
    baseline.set(width, await composerEdges());
  }
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: new RegExp(name) }).click();

  const log = page.getByRole('log', { name: '私聊记录' });
  const answer = log.locator('article[data-owner="false"]').last();
  const draft = Array.from({ length: 10 }, () => '多行草稿').join('\n');
  await expect(answer).toContainText('已核对');
  await expect(log.getByText('正在输入…')).toHaveCount(0);
  for (const width of sizes) {
    await resize(width);
    await expect.poll(composerEdges).toEqual(baseline.get(width));
    const rowBox = (await answer.boundingBox())!;
    const surface = (await input.locator('..').boundingBox())!;
    expect(Math.abs(rowBox.x - surface.x)).toBeLessThan(1);
    expect(Math.abs(rowBox.x + rowBox.width - surface.x - surface.width)).toBeLessThan(1);
  }
  await page.setViewportSize(viewport);

  async function expectBottom() {
    await expect.poll(() => input.evaluate((field) => {
      const frame = field.parentElement!;
      const viewport = document.querySelector<HTMLElement>('[role="log"]')!;
      const row = Array.from(viewport.querySelectorAll('article')).at(-1)!;
      const avatar = row.firstElementChild!.getBoundingClientRect();
      const bubble = row.getBoundingClientRect();
      const surface = frame.getBoundingClientRect();
      const rect = viewport.getBoundingClientRect();
      return {
        belowHeader: rect.top > viewport.parentElement!.getBoundingClientRect().top,
        clipsAtMidline: Math.abs(rect.bottom - (surface.top + surface.height / 2)) < 1,
        beside: viewport.contains(document.elementFromPoint(surface.left - 4, surface.top + 8)),
        over: frame.contains(document.elementFromPoint(surface.left + surface.width / 2, surface.top + 8)),
        lastRowVisible: avatar.height > 0 && avatar.top >= rect.top && bubble.bottom + 8 <= surface.top,
        atEnd: viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight < 2,
      };
    })).toEqual({ belowHeader: true, clipsAtMidline: true, beside: true, over: true, lastRowVisible: true, atEnd: true });
  }
  await expectBottom();
  await input.fill(draft);
  await expect(input).toHaveCSS('height', '184px');
  await expectBottom();
  await answer.getByRole('group', { name: '消息操作' }).locator('xpath=preceding-sibling::*[1]').hover();
  await answer.getByRole('button', { name: '引用' }).click();
  await expect(page.getByRole('button', { name: '取消引用' })).toBeVisible();
  await page.locator('section[aria-label="助理私聊"] input[type="file"]:not([accept])').setInputFiles({
    name: '草稿附件.txt', mimeType: 'text/plain', buffer: Buffer.from('fixture'),
  });
  await expect(page.getByText('草稿附件.txt', { exact: true }).locator('..')).toContainText('已上传');
  await expectBottom();

  await log.hover();
  await page.mouse.wheel(0, -400);
  await expect.poll(() => page.evaluate((id) =>
    JSON.parse(localStorage.getItem('ez-assistant:view') ?? '{}').assistant_view?.positions[id]?.following,
    assistant_id)).toBe(false);
  const readingTop = await log.evaluate((el) => el.scrollTop);
  await expect.poll(() => log.evaluate((el) => {
    const chat = el.parentElement!;
    const surface = chat.querySelector('textarea[aria-label="输入消息"]')!.parentElement!.getBoundingClientRect();
    const bounds = chat.getBoundingClientRect();
    const y = (surface.bottom + bounds.bottom) / 2;
    return bounds.bottom > surface.bottom && [surface.left, surface.left + surface.width / 2, surface.right]
      .every((x) => document.elementFromPoint(x, y) === chat);
  })).toBe(true);
  await page.getByRole('button', { name: '取消引用' }).click();
  await page.getByRole('button', { name: '移除附件 草稿附件.txt', exact: true }).click();
  await input.fill('');
  await expect.poll(() => log.evaluate((el) => el.scrollTop)).toBe(readingTop);
  await send('如果库存状态会出现在接口的入参或返回值里，建议在文档里写明每种状态的含义，并各给一个入库和出库的示例。这样前端和服务端都能用同一份说明核对字段。');
  const jump = page.getByRole('button', { name: '新消息 ↓' });
  await expect(jump).toBeVisible();
  await expect(log.locator('article[data-owner="false"]')).toHaveCount(2);
  await jump.click();
  await expectBottom();

  const lastOwner = log.locator('article[data-owner="true"]').last();
  await lastOwner.getByRole('group', { name: '消息操作' }).locator('xpath=preceding-sibling::*[1]').hover();
  // 列表与协作模式共用跟随规则，会撤销非用户滚动；按坐标点击，避免自动化的 scrollIntoView 与之拉锯。
  const quoteButton = (await lastOwner.getByRole('button', { name: '引用' }).boundingBox())!;
  await page.mouse.click(quoteButton.x + quoteButton.width / 2, quoteButton.y + quoteButton.height / 2);
  const cancelQuote = page.getByRole('button', { name: '取消引用' });
  const quoteBar = cancelQuote.locator('..');
  for (const width of [960, 780]) {
    await resize(width);
    const layout = await quoteBar.evaluate((bar) => {
      const summary = bar.querySelector('span')!;
      const close = bar.querySelector('button')!.getBoundingClientRect();
      const box = bar.getBoundingClientRect();
      return {
        pill: parseFloat(getComputedStyle(bar).borderTopLeftRadius) >= box.height / 2,
        truncated: summary.scrollWidth > summary.clientWidth && getComputedStyle(summary).textOverflow === 'ellipsis',
        centered: Math.abs((close.top + close.bottom) / 2 - (box.top + box.bottom) / 2) < 1,
        inset: Math.abs(box.right - close.right - (box.height - close.height) / 2) < 1,
        square: close.width === close.height,
      };
    });
    expect(layout).toEqual({ pill: true, truncated: true, centered: true, inset: true, square: true });
    if (width === 960) await input.locator('..').screenshot({ path: info.outputPath('composer-quote.png') });
  }
  await cancelQuote.click();
  await expect(quoteBar).toHaveCount(0);

  // 把主人头像滚到输入框右下圆角后面，确保该点实际露出的是聊天背景。
  const ownerFace = lastOwner.locator(':scope > span > span');
  await log.hover();
  await page.mouse.wheel(0, await ownerFace.evaluate((avatar) => {
    const viewport = avatar.closest<HTMLElement>('[role="log"]')!;
    const surface = viewport.parentElement!.querySelector('textarea')!.parentElement!.getBoundingClientRect();
    const face = avatar.getBoundingClientRect();
    return face.top + face.height / 2 - surface.bottom;
  }));
  await expect.poll(() => ownerFace.evaluate((avatar) => {
    const chat = avatar.closest('[role="log"]')!.parentElement!;
    const surface = chat.querySelector('textarea[aria-label="输入消息"]')!.parentElement!.getBoundingClientRect();
    const face = avatar.getBoundingClientRect();
    const x = surface.right - 6;
    const y = surface.bottom - 2;
    return {
      avatarAtCorner: Math.hypot(x - face.left - face.width / 2, y - face.top - face.height / 2) < face.width / 2,
      showsBackground: document.elementFromPoint(x, y) === chat,
    };
  })).toEqual({ avatarAtCorner: true, showsBackground: true });
});

test('中栏宽度变化时私聊滚动锁定在当前阅读的消息上', async ({ page }) => {
  const name = '宽度锚定助理';
  const { assistant_id } = await command('create_assistant', { name, idempotency_key: crypto.randomUUID() });
  const send = (message: string) => command('send_assistant_message', {
    assistant_id, parts: [{ type: 'text', text: message }], idempotency_key: crypto.randomUUID(),
  });
  await send('F01_IM_CHECK');
  await login(page);
  const viewport = page.viewportSize()!;
  const resize = (width: number) => page.setViewportSize({ ...viewport, width });
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: new RegExp(name) }).click();
  const log = page.getByRole('log', { name: '私聊记录' });
  await expect(log.locator('article[data-owner="false"]')).toHaveCount(1);
  // 上方长消息随宽度重新换行；停在历史中间时首条可见消息保持原视觉位置。
  const paragraph = Array.from({ length: 20 }, () => '库存状态需要在接口文档里写明含义，并给出入库和出库示例。').join('');
  for (const count of [2, 3, 4]) {
    await send(paragraph);
    await expect(log.locator('article[data-owner="false"]')).toHaveCount(count);
  }
  await log.hover();
  await page.mouse.wheel(0, await log.evaluate((el) => {
    const owner = Array.from(el.querySelectorAll('article[data-owner="true"]')).at(-2)!;
    return owner.getBoundingClientRect().top - el.getBoundingClientRect().top - 20;
  }));
  const reading = () => log.evaluate((el) => {
    const top = el.getBoundingClientRect().top;
    const node = Array.from(el.querySelectorAll<HTMLElement>('[data-message-id]'))
      .find((item) => item.getBoundingClientRect().bottom > top)!;
    return { id: node.dataset.messageId, offset: node.getBoundingClientRect().top - top, end: el.scrollHeight - el.scrollTop - el.clientHeight };
  });
  // 等滚轮滚动结束再记录阅读位置。
  let last = -1;
  await expect.poll(async () => {
    const top = await log.evaluate((el) => el.scrollTop);
    const settled = top === last;
    last = top;
    return settled;
  }, { intervals: [100] }).toBe(true);
  const before = await reading();
  expect(before.end).toBeGreaterThan(48);
  // 让滚轮的用户滚动窗口结束，宽度变化不与手动滚动重叠。
  await page.waitForTimeout(300);
  for (const width of [960, viewport.width]) {
    await resize(width);
    await expect.poll(async () => {
      const now = await reading();
      return now.id === before.id && Math.abs(now.offset - before.offset) < 1;
    }).toBe(true);
  }
  // 停在底部时宽度变化后仍贴住底部。
  await log.hover();
  await page.mouse.wheel(0, 100000);
  await expect.poll(() => log.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight < 2)).toBe(true);
  await page.waitForTimeout(300);
  for (const width of [960, viewport.width]) {
    await resize(width);
    await expect.poll(() => log.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight < 2)).toBe(true);
  }
});

test('助理交付的报告在正文下独立预览，纯附件消息可重试', async ({ page }, info) => {
  const name = '交付助理';
  const { assistant_id } = await command('create_assistant', { name, idempotency_key: crypto.randomUUID() });
  await command('send_assistant_message', { assistant_id, parts: [{ type: 'text', text: 'F01_IM_FILE_REPORT' }], idempotency_key: crypto.randomUUID() });
  await page.addInitScript(() => localStorage.setItem('ez-assistant:theme', 'solarized_light'));
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: new RegExp(name) }).click();
  const log = page.getByRole('log', { name: '私聊记录' });
  const row = log.locator('article[data-owner="false"]').filter({ hasText: '接口清单已核对' });
  const file = row.getByRole('group', { name: '附件 接口接入报告.md' });
  const actions = row.getByRole('group', { name: '消息操作' });
  await expect(file).toBeVisible();
  await expect.poll(async () => (await command('get_assistant_chat', { assistant_id })).typing).toBe(false);
  await page.reload();
  const bubble = actions.locator('xpath=preceding-sibling::*[1]');
  await expect(bubble).toContainText('接口清单已核对');
  const cardBox = (await file.boundingBox())!;
  const bubbleBox = (await bubble.boundingBox())!;
  expect(cardBox.y - bubbleBox.y - bubbleBox.height).toBeGreaterThanOrEqual(7);
  expect(cardBox.x).toBeCloseTo(bubbleBox.x, 0);
  await row.screenshot({ path: info.outputPath('im-file-card.png'), animations: 'disabled' });
  await file.getByRole('button', { name: '预览 接口接入报告.md' }).click();
  const detail = page.getByRole('dialog', { name: '接口接入报告.md' });
  await expect(detail.getByRole('heading', { name: '接入摘要' })).toBeVisible();
  await expect(detail.getByRole('cell', { name: '已核对' })).toBeVisible();
  await detail.screenshot({ path: info.outputPath('im-report-preview.png'), animations: 'disabled' });
  await detail.getByRole('button', { name: '关闭附件详情' }).click();

  const chat = page.getByRole('region', { name: '助理私聊' });
  await chat.locator('input[type=file]:not([accept])').setInputFiles([
    { name: '说明.txt', mimeType: 'text/plain', buffer: Buffer.from('补充说明') },
    { name: '归档.bin', mimeType: 'application/octet-stream', buffer: Buffer.from([0, 255]) },
  ]);
  await expect(chat.getByText('已上传', { exact: true })).toHaveCount(2);
  await page.route('**/commands', async route => {
    const cmd = route.request().postDataJSON()?.command?.payload;
    if (cmd?.type === 'send_assistant_message') await route.abort('failed');
    else await route.continue();
  });
  await chat.getByRole('button', { name: '发送', exact: true }).click();
  const filesOnly = log.locator('article[data-owner="true"]').filter({ hasText: '归档.bin' });
  const cards = filesOnly.getByRole('group', { name: /^附件 / });
  await expect(cards).toHaveCount(2);
  await expect(cards.first().getByRole('button', { name: /^预览/ })).toBeDisabled();
  await page.unroute('**/commands');
  // 让真实 Host 遇到一个已失效的上传引用，再核对客户端重传的两个文件。
  const attempts: { key: string; files: string[] }[] = [];
  await page.route('**/commands', async route => {
    const body = route.request().postDataJSON();
    const cmd = body?.command?.payload;
    if (cmd?.type !== 'send_assistant_message') return route.continue();
    attempts.push({ key: cmd.payload.idempotency_key, files: cmd.payload.parts.map((part: {file_id: string}) => part.file_id) });
    if (attempts.length === 1) cmd.payload.parts[0].file_id = 'imfile_expired_fixture';
    await route.continue({ postData: JSON.stringify(body) });
  });
  await filesOnly.getByRole('button', { name: '重试' }).click();
  await expect(filesOnly).toContainText('已送达');
  expect(attempts).toHaveLength(2);
  expect(attempts[1].key).toBe(attempts[0].key);
  expect(attempts[1].files).toHaveLength(2);
  expect(attempts[1].files.every(id => !attempts[0].files.includes(id))).toBeTruthy();
  await page.unroute('**/commands');
  await expect(filesOnly.getByRole('button', { name: '复制' })).toBeDisabled();
  const first = (await cards.first().boundingBox())!, second = (await cards.last().boundingBox())!;
  expect(second.y - first.y - first.height).toBeGreaterThanOrEqual(7);
  expect(second.x + second.width).toBeCloseTo(first.x + first.width, 0);
  expect(first.y).toBeCloseTo((await filesOnly.boundingBox())!.y, 0);
  await filesOnly.getByRole('button', { name: '预览 归档.bin' }).click();
  const fallback = page.getByRole('dialog', { name: '归档.bin' });
  await expect(fallback.getByText('此文件暂不支持应用内预览。')).toBeVisible();
  const downloaded = page.waitForEvent('download');
  await fallback.getByRole('button', { name: '下载' }).click();
  expect((await downloaded).suggestedFilename()).toBe('归档.bin');
});

test('助理设置页：分区目录、窄窗口返回、离开确认和保存', async ({ page }, info) => {
  await command('create_assistant', { name: '设置页助理', idempotency_key: 'settings-page' });
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: /设置页助理/ }).click();
  await openAssistantSettings(page);
  const settings = page.getByRole('region', { name: '助理设置', exact: true });
  const directory = page.getByRole('navigation', { name: '助理设置分区' });
  await expect(page.locator('aside[aria-label="助理信息"]')).toBeVisible();
  await page.screenshot({ path: info.outputPath('settings.png') });
  await directory.getByRole('button', { name: '能力设置' }).click();
  await expect(settings.getByText('禁止使用 Shell', { exact: true })).toBeInViewport();
  const instructions = settings.getByRole('textbox', { name: '工作说明' });
  await instructions.fill('只处理采购');
  await settings.getByRole('button', { name: '汇总频率' }).click();
  await page.getByRole('option', { name: '每 2 小时' }).click();
  await expect(settings.getByRole('button', { name: '汇总频率' })).toContainText('每 2 小时');
  const confirm = page.getByRole('dialog', { name: '放弃未保存的修改？' });
  await directory.getByRole('button', { name: '返回聊天' }).click();
  await confirm.getByRole('button', { name: '继续编辑' }).click();
  await expect(instructions).toHaveValue('只处理采购');
  // 窄窗口收起左栏后仍可返回。
  await page.getByRole('button', { name: '收起会话栏' }).click();
  await page.setViewportSize({ width: 420, height: 740 });
  await expect(directory).toHaveCount(0);
  await page.screenshot({ path: info.outputPath('settings-narrow.png'), animations: 'disabled' });
  await settings.getByRole('button', { name: '返回', exact: true }).click();
  await confirm.getByRole('button', { name: '继续编辑' }).click();
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.getByRole('button', { name: '展开会话栏' }).click();
  // 保存失败时留在页面，内容不丢失。
  await page.route('**/commands', (route) =>
    route.request().postDataJSON()?.command?.payload?.type === 'update_assistant' ? route.abort('failed') : route.continue(),
  );
  await settings.getByRole('button', { name: '保存', exact: true }).click();
  await expect(settings.getByRole('alert')).toBeVisible();
  await expect(instructions).toHaveValue('只处理采购');
  await page.unroute('**/commands');
  await settings.getByRole('button', { name: '保存', exact: true }).click();
  await expect(settings).toHaveCount(0);
  const saved = (await command('list_assistants', {})).assistants.find((a: { name: string }) => a.name === '设置页助理');
  expect(saved.work_instructions).toBe('只处理采购');
  expect(saved.digest_interval_minutes).toBe(120);
  expect(saved.work_model_selection).toBeNull();
  // 新建页不显示右侧栏，放弃后回到原聊天。
  await page.getByRole('button', { name: '新建助理', exact: true }).first().click();
  await expect(page.locator('aside[aria-label="助理信息"]')).toHaveCount(0);
  await page.getByRole('region', { name: '新建助理', exact: true }).getByLabel('名称', { exact: true }).fill('草稿');
  await page.getByRole('navigation', { name: '新建助理分区' }).getByRole('button', { name: '返回' }).click();
  await confirm.getByRole('button', { name: '放弃修改' }).click();
  await expect(page.getByRole('region', { name: '助理私聊' }).getByRole('heading', { name: '设置页助理' })).toBeVisible();
});

test('助理设置页的记忆分区立即保存，只属于该助理', async ({ page }, info) => {
  const { assistant_id } = await command('create_assistant', { name: '记忆助理', idempotency_key: 'memory-page' });
  const global = await command('list_pinned_memories', {});
  await command('create_pinned_memory', {
    expected_collection_revision: global.collection.revision,
    category: '全局',
    content: '全局约定',
    attributes: {},
  });
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: /记忆助理/ }).click();
  await openAssistantSettings(page);
  const settings = page.getByRole('region', { name: '助理设置', exact: true });
  await page.getByRole('navigation', { name: '助理设置分区' }).getByRole('button', { name: '记忆' }).click();
  const memory = settings.getByRole('region', { name: '记忆', exact: true });
  await expect(memory.getByText('还没有记忆。')).toBeInViewport();
  await memory.getByRole('button', { name: '添加' }).click();
  await memory.getByLabel('分类').fill('供应商');
  await memory.getByLabel('正文').fill('优先找甲公司报价');
  await memory.getByRole('button', { name: '保存', exact: true }).click();
  await expect(memory.getByText('优先找甲公司报价')).toBeVisible();
  await page.screenshot({ path: info.outputPath('settings-memory.png') });
  const mine = await command('list_pinned_memories', { assistant_id });
  expect(mine.collection.items.map((m: { content: string }) => m.content)).toEqual(['优先找甲公司报价']);
  const shared = await command('list_pinned_memories', {});
  expect(shared.collection.items.map((m: { content: string }) => m.content)).toEqual(['全局约定']);
  // 记忆已保存，离开不提示未保存。
  await page.getByRole('navigation', { name: '助理设置分区' }).getByRole('button', { name: '返回聊天' }).click();
  await expect(settings).toHaveCount(0);
  // 新建助理时不能编辑记忆。
  await page.getByRole('button', { name: '新建助理', exact: true }).first().click();
  const creating = page.getByRole('region', { name: '新建助理', exact: true });
  await expect(creating.getByRole('region', { name: '记忆', exact: true }).getByText('创建后可以添加记忆')).toBeVisible();
});

test('采购主控派工、回答问题并收回财务复核附件', async ({ page }) => {
  test.setTimeout(75_000);
  const buyer = await command('create_assistant', { name: 'F02 采购', idempotency_key: 'f02-buyer' });
  await command('create_assistant', { name: 'F02 财务', capabilities: { deny_shell: true }, idempotency_key: 'f02-finance' });
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: /F02 采购/ }).click();
  await openAssistantSettings(page);
  const settings = page.getByRole('region', { name: '助理设置', exact: true });
  await expect(settings.getByText('选择助理可在工作会话中使用的专业智能体。')).toBeVisible();
  await settings.getByRole('button', { name: '取消', exact: true }).click();
  const input = page.getByRole('textbox', { name: '输入消息', exact: true });
  await input.fill('F02_PURCHASE 整理报价');
  await input.press('Enter');
  const chat = page.getByRole('log', { name: '私聊记录' });
  const preview = chat.getByRole('button', { name: '预览 采购复核.md' });
  await expect(preview).toBeVisible({ timeout: 45_000 });
  await expect(chat.locator('article')).toHaveCount(2);
  await page.reload();
  await preview.click();
  await expect(page.getByText('采购报价含税，已复核。', { exact: false }).last()).toBeVisible();
  const history = await command('get_assistant_chat', { assistant_id: buyer.assistant_id });
  expect(history.messages).toHaveLength(2);
});

test('内置私聊保留图片与文件意图、图文顺序、引用和局部预览失败', async ({ page }) => {
  await command('create_assistant', { name: '图片复核员', idempotency_key: 'm5-reviewer' });
  const { assistant_id } = await command('create_assistant', { name: '图片助理', idempotency_key: 'm5-images' });
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: /图片助理/ }).click();
  const chat = page.getByRole('region', { name: '助理私聊' });
  const input = chat.getByRole('textbox', { name: '输入消息', exact: true });
  await input.fill('F02_IM_PARTS');
  const png = Buffer.from(await page.evaluate(() => {
    const canvas = document.createElement('canvas');
    canvas.width = 960;
    canvas.height = 540;
    return canvas.toDataURL('image/png').split(',')[1];
  }), 'base64');
  await input.evaluate((el, bytes) => {
    const clipboardData = new DataTransfer();
    clipboardData.items.add(new File([Uint8Array.from(bytes)], '趋势.png', { type: 'image/png' }));
    el.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }));
  }, [...png]);
  await input.fill('请交付原文件');
  await chat.locator('input[type=file]:not([accept])').setInputFiles({ name: '趋势.png', mimeType: 'image/png', buffer: png });
  let showPreviews!: () => void;
  const previewsReady = new Promise<void>(resolve => { showPreviews = resolve; });
  await page.route('**/chat/files/*/preview', async route => {
    await previewsReady;
    await route.continue();
  });
  await chat.getByRole('button', { name: '发送', exact: true }).click();
  const log = chat.getByRole('log');
  await expect(log.locator('article')).toHaveCount(4, { timeout: 30000 });
  const bottomGap = () => log.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop);
  await expect.poll(bottomGap).toBeLessThan(2);
  showPreviews();
  const mixed = log.locator('article').last();
  for (const message of [log.locator('article').first(), mixed]) {
    const picture = message.getByRole('group', { name: '图片 趋势.png', exact: true });
    const img = picture.getByRole('img');
    await expect(img).toBeVisible();
    const layout = await img.evaluate(async (element: HTMLImageElement) => {
      await element.decode();
      const image = element.getBoundingClientRect();
      const button = element.closest('button')!.getBoundingClientRect();
      const part = element.closest('[role="group"]')!;
      const nextBubble = part.nextElementSibling!;
      return {
        image: [image.width, image.height],
        button: [button.width, button.height],
        partHeight: part.getBoundingClientRect().height,
        gap: nextBubble.getBoundingClientRect().top - image.bottom,
        corners: getComputedStyle(nextBubble).borderRadius,
      };
    });
    expect(layout.image[1]).toBeGreaterThan(100);
    expect(layout.image[0] / layout.image[1]).toBeCloseTo(960 / 540, 2);
    expect(layout.button).toEqual(layout.image);
    expect(layout.partHeight).toBe(layout.image[1]);
    expect(layout.gap).toBeCloseTo(8);
    expect(layout.corners).toBe('14px');
  }
  await expect.poll(bottomGap).toBeLessThan(2);
  const image = mixed.getByRole('button', { name: '查看大图 趋势.png' });
  await expect(image.getByRole('img')).toBeVisible();
  await image.click();
  const detail = page.getByRole('dialog', { name: '趋势.png' });
  const fullImage = detail.getByRole('img', { name: '趋势.png' });
  await expect(fullImage).toBeVisible();
  const viewport = page.viewportSize()!;
  const dialogBox = (await detail.boundingBox())!;
  expect(dialogBox.width).toBeGreaterThan(viewport.width * 0.9);
  expect(dialogBox.height).toBeGreaterThan(viewport.height * 0.9);
  const zoom = detail.getByRole('toolbar', { name: '图片缩放' });
  await zoom.getByRole('button', { name: '原始尺寸（100%）' }).click();
  const imageWidth = () => fullImage.evaluate(el => el.getBoundingClientRect().width);
  await expect.poll(imageWidth).toBeCloseTo(960, 0);
  await zoom.getByRole('button', { name: '放大图片' }).click();
  await expect.poll(imageWidth).toBeGreaterThan(960);
  const enlarged = await imageWidth();
  await zoom.getByRole('button', { name: '缩小图片' }).click();
  await expect.poll(imageWidth).toBeLessThan(enlarged);
  await zoom.getByRole('button', { name: '适应窗口' }).click();
  await expect.poll(imageWidth).toBeLessThanOrEqual(960);
  await detail.getByRole('button', { name: '关闭附件详情' }).click();
  const history = (await command('get_assistant_chat', { assistant_id })).messages;
  expect(history.map((m: {parts: {type: string}[]}) => m.parts.map(p => p.type))).toEqual([
    ['text','image','text','file'], ['file'], ['image'], ['text','image','text','file'],
  ]);
  const part = history[0].parts[1];
  const id = history[0].message_id;
  await page.route(`**/chat/files/${part.file.file_id}/preview`, route => route.abort());
  await page.reload();
  await expect(mixed.getByText('图片预览失败')).toBeVisible();
  await expect(mixed.getByText('明细见原文件')).toBeVisible();
  await expect(mixed.getByRole('group', { name: '附件 趋势.png' }).getByRole('button', { name: '下载' })).toBeEnabled();
  // 悬停图片之后的文字气泡同样出现本条消息的操作条。
  const mixedActions = mixed.getByRole('group', { name: '消息操作' });
  await mixed.getByText('明细见原文件').hover();
  await expect(mixedActions).toHaveCSS('opacity', '1');
  await mixed.getByText('本周趋势').hover();
  await mixed.getByRole('button', { name: '引用', exact: true }).click();
  await input.fill('原图是哪一张？');
  await input.press('Enter');
  await expect.poll(async () => (await command('get_assistant_chat', { assistant_id })).messages
    .some((m: {reply_to_message_id: string; sender: string}) => m.sender === 'owner' && m.reply_to_message_id === id)).toBeTruthy();

  // 一次发送的相邻多段文字合成一个气泡，与上一条消息保持消息间距，悬停可复制与引用。
  await command('send_assistant_message', {
    assistant_id,
    parts: [{ type: 'text', text: '第一段：子模块待核对。' }, { type: 'text', text: '第二段：以上是本地快照。' }],
    idempotency_key: crypto.randomUUID(),
  });
  const split = log.locator('article').filter({ hasText: '第一段：子模块待核对。' });
  await expect(split.getByText('第二段：以上是本地快照。', { exact: false })).toBeVisible();
  await expect(split.locator('[class*=bubble]:not([class*=bubble_row])')).toHaveCount(1);
  await split.getByText('第二段', { exact: false }).hover();
  await expect(split.getByRole('group', { name: '消息操作' })).toHaveCSS('opacity', '1');
});

async function uploadChatFile(assistant_id: string, name: string, body: string | Uint8Array, type?: string) {
  const host = JSON.parse(process.env.EZ_ASSISTANT_E2E_BOOTSTRAP!);
  const form = new FormData();
  form.append('file', new Blob([body as BlobPart], type ? { type } : {}), name);
  const response = await fetch(host.base_url + '/assistants/' + assistant_id + '/chat/files', {
    method: 'POST',
    headers: { ...compatibilityHeaders(), Authorization: 'Bearer ' + host.access_token },
    body: form,
  });
  expect(response.ok).toBeTruthy();
  return response.json();
}

test('F03 右侧栏：资料、文件、查找定位、免打扰、删除入口与窄窗覆盖层', async ({ page }, info) => {
  test.setTimeout(60000);
  const { assistant_id } = await command('create_assistant', {
    name: '右侧栏助理',
    idempotency_key: crypto.randomUUID(),
  });
  const quote = await uploadChatFile(assistant_id, '报价表.xlsx', 'quote');
  const target = await command('send_assistant_message', {
    assistant_id,
    parts: [{ type: 'text', text: '报价里运费单列' }, { type: 'file', file_id: quote.file_id }],
    idempotency_key: crypto.randomUUID(),
  });
  for (let i = 0; i < 12; i++) {
    await command('send_assistant_message', {
      assistant_id,
      parts: [{ type: 'text', text: '后续补充 ' + i }],
      idempotency_key: crypto.randomUUID(),
    });
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await login(page);
  // 一张浅色为主的图片，检查定位按钮压在亮色画面上仍然清楚。
  const png = Buffer.from(await page.evaluate(() => {
    const canvas = document.createElement('canvas');
    canvas.width = 240;
    canvas.height = 240;
    const context = canvas.getContext('2d')!;
    context.fillStyle = '#f3efe2';
    context.fillRect(0, 0, 240, 240);
    context.fillStyle = '#7a9bc4';
    context.fillRect(40, 60, 120, 90);
    return canvas.toDataURL('image/png').split(',')[1];
  }), 'base64');
  const longName = await uploadChatFile(assistant_id, '一屏部落_规格说明与验收清单_第二版修订稿_含交互细节与美术资源对照表.md', '# 规格');
  await command('send_assistant_message', {
    assistant_id,
    parts: [{ type: 'file', file_id: longName.file_id }],
    idempotency_key: crypto.randomUUID(),
  });
  const photo = await uploadChatFile(assistant_id, '厂区.png', new Uint8Array(png), 'image/png');
  await command('send_assistant_message', {
    assistant_id,
    parts: [{ type: 'image', file_id: photo.file_id }],
    idempotency_key: crypto.randomUUID(),
  });
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation').getByRole('button', { name: /右侧栏助理/ }).click();

  // 默认收起；顶栏开关展开后与聊天并排。
  const panel = page.locator('aside[aria-label="助理信息"]');
  await expect(page.getByRole('button', { name: '助理设置', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: '展开助理信息' }).click();
  await expect(panel).toBeVisible();
  await expect(panel).toHaveAttribute('data-mode', 'inline');
  await expect(panel).toContainText('专业智能体：未配备');
  await expect(panel.getByRole('group', { name: '附件 报价表.xlsx' })).toBeVisible();
  await expect.poll(() => panel.evaluate((node) => node.getBoundingClientRect().width)).toBeGreaterThan(300);
  await page.screenshot({ path: info.outputPath('assistant-panel.png') });

  // 图片悬停时右上角出现深色圆形的定位按钮。
  const tile = panel.getByRole('button', { name: '定位到消息 厂区.png' });
  await expect(tile).toHaveCSS('opacity', '0');
  await tile.locator('xpath=..').hover();
  await expect(tile).toHaveCSS('opacity', '1');
  await expect(tile).toHaveCSS('background-color', 'rgba(0, 0, 0, 0.55)');
  await tile.locator('xpath=..').screenshot({ path: info.outputPath('image-tile-hover.png') });
  await panel.getByRole('button', { name: '查看大图 厂区.png' }).click();
  const photoPreview = page.getByRole('dialog', { name: '厂区.png' });
  await expect(photoPreview.getByRole('toolbar', { name: '图片缩放' })).toBeVisible();
  await photoPreview.getByRole('button', { name: '关闭附件详情' }).click();

  // 文件行：无边框紧凑行，扩展名色块 + 文件名 + 大小与来源；下载、定位悬停才出现。
  const row = panel.getByRole('group', { name: '附件 报价表.xlsx' });
  await expect(row).toHaveCSS('border-top-width', '0px');
  await expect(row).toContainText('XLSX');
  await expect(row).toContainText(/KB · 我 · \d+\/\d+|B · 我 · \d+\/\d+/);
  const rowActions = row.getByRole('button', { name: '下载 报价表.xlsx' }).locator('xpath=..');
  await expect(rowActions).toHaveCSS('opacity', '0');
  await row.hover();
  await expect(rowActions).toHaveCSS('opacity', '1');
  await expect(row.getByRole('button', { name: '定位到消息 报价表.xlsx' })).toBeVisible();
  // 长文件名只截断主体，扩展名始终可见。
  const longRow = panel.getByRole('group', { name: '附件 一屏部落_规格说明与验收清单_第二版修订稿_含交互细节与美术资源对照表.md' });
  await expect(longRow.getByText('.md', { exact: true })).toBeVisible();
  expect(await longRow.locator('[class*=file_row_name] > :first-child').evaluate((node) => node.scrollWidth > node.clientWidth)).toBe(true);
  await panel.getByRole('region', { name: '文件与图片' }).screenshot({ path: info.outputPath('file-rows.png') });

  // 查找：结果带头像、名称、时间，关键字强调；悬停提示「定位到聊天位置」。
  await panel.getByRole('button', { name: '查找聊天内容' }).click();
  await expect(panel.getByRole('heading', { name: '与「右侧栏助理」的聊天记录' })).toBeVisible();
  await panel.getByRole('searchbox', { name: '搜索消息和文件名' }).fill('运费');
  const hit = panel.getByRole('option').first();
  await expect(hit).toContainText('报价里运费单列');
  await expect(hit.locator('mark')).toHaveText('运费');
  await expect(hit.locator('time')).toHaveText(/^\d{1,2}月\d{1,2}日 \d{2}:\d{2}$/);
  await hit.hover();
  await expect(hit.getByText('定位到聊天位置')).toBeVisible();
  await panel.screenshot({ path: info.outputPath('search.png') });
  // 图片命中显示缩略图，文件命中显示带大小的文件卡片。
  const search_box = panel.getByRole('searchbox', { name: '搜索消息和文件名' });
  await search_box.fill('厂区');
  await expect(panel.getByRole('option').first().locator('img')).toBeVisible();
  await panel.getByRole('option').first().hover();
  await panel.screenshot({ path: info.outputPath('search-image.png') });
  await search_box.fill('报价表');
  await expect(panel.getByRole('option').first()).toContainText('5 B');
  await expect(panel.getByRole('option').first().locator('mark')).toHaveText('报价表');
  await panel.screenshot({ path: info.outputPath('search-file.png') });
  // 无结果提示居中，不贴边。
  await search_box.fill('不存在的内容');
  const empty = panel.getByText('没有找到相关内容');
  await expect(empty).toHaveCSS('text-align', 'center');
  await expect(empty).toHaveCSS('padding-left', '16px');
  await panel.screenshot({ path: info.outputPath('search-empty.png') });
  await panel.getByRole('button', { name: '清除搜索' }).click();
  await expect(panel.getByRole('searchbox', { name: '搜索消息和文件名' })).toHaveValue('');
  await panel.getByRole('searchbox', { name: '搜索消息和文件名' }).fill('运费');
  await expect(hit).toContainText('报价里运费单列');
  await hit.getByRole('button').click();
  const log = page.getByRole('log', { name: '私聊记录' });
  await expect(log.locator('[data-message-id="' + target.message_id + '"]')).toBeInViewport();
  // 离开底部后出现「返回最新」，点击回到底部。
  const latest = page.getByRole('button', { name: '返回最新' });
  await expect(latest).toBeVisible();
  await page.screenshot({ path: info.outputPath('scroll-bottom.png') });
  await latest.click();
  await expect.poll(() => log.evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(2);
  await expect(latest).toHaveCount(0);
  await panel.getByRole('button', { name: '返回助理信息' }).click();
  await panel.getByRole('button', { name: '查找聊天内容' }).click();
  await expect(panel.getByRole('searchbox', { name: '搜索消息和文件名' })).toHaveValue('运费');
  // 搜索页的类型入口直达图片分段，返回回到搜索页。
  await panel.getByRole('navigation', { name: '按类型查看' }).getByRole('button', { name: '图片' }).click();
  await expect(panel.getByRole('tab', { name: '图片' })).toHaveAttribute('aria-selected', 'true');
  await panel.getByRole('button', { name: '返回助理信息' }).click();
  await expect(panel.getByRole('searchbox', { name: '搜索消息和文件名' })).toHaveValue('运费');
  await panel.getByRole('button', { name: '返回助理信息' }).click();

  // 免打扰立即保存，列表显示静音图标。
  await panel.getByRole('switch').click();
  await expect(page.getByRole('img', { name: '已开启消息免打扰' })).toBeVisible();
  const listed = await command('list_assistants', {});
  expect(listed.assistants.find((item: { assistant_id: string }) => item.assistant_id === assistant_id).notifications_muted).toBe(true);

  // 删除入口打开确认框，取消后保持原样。
  await panel.getByRole('button', { name: '删除助理' }).click();
  const dialog = page.getByRole('dialog', { name: '删除助理' });
  await expect(dialog).toBeVisible();
  await dialog.getByRole('button', { name: '取消' }).click();
  await expect(dialog).toHaveCount(0);

  // 窄窗口：以覆盖层显示，Esc 关闭。
  await page.setViewportSize({ width: 760, height: 900 });
  await expect(panel).toHaveAttribute('data-mode', 'overlay');
  await page.screenshot({ path: info.outputPath('assistant-panel-overlay.png') });
  await page.keyboard.press('Escape');
  await expect(panel).toHaveAttribute('data-mode', 'hidden');
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect(page.getByRole('button', { name: '展开助理信息' })).toBeVisible();
});

test('F03 复验：助理自建计划、暂停恢复删除、定时任务页隔离、四套主题与缩放', async ({ page }, info) => {
  test.setTimeout(120000);
  const { assistant_id } = await command('create_assistant', {
    name: '计划助理',
    idempotency_key: crypto.randomUUID(),
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation').getByRole('button', { name: /计划助理/ }).click();

  // 助理在私聊中按要求安排计划（假模型调用 manage_schedules），右侧栏随新消息刷新。
  await command('send_assistant_message', {
    assistant_id,
    parts: [{ type: 'text', text: 'F03_PLAN 每天九点给我晨报，每周一跟进周报' }],
    idempotency_key: crypto.randomUUID(),
  });
  const log = page.getByRole('log', { name: '私聊记录' });
  await expect(log).toContainText('已安排每日晨报和每周周报跟进。', { timeout: 30000 });
  await page.getByRole('button', { name: '展开助理信息' }).click();
  const panel = page.locator('aside[aria-label="助理信息"]');
  const plans = panel.getByRole('region', { name: '定时计划' });
  await expect(plans.getByRole('heading', { name: '定时计划 (2)' })).toBeVisible();
  await expect(plans).toContainText('每日晨报');
  await expect(plans).toContainText('每周周报跟进');
  await expect(plans).toContainText('要修改计划，请直接告诉助理。');
  await expect(plans.getByRole('button', { name: /编辑/ })).toHaveCount(0);
  const owned = await command('list_schedules', { owner: { kind: 'assistant', assistant_id }, page: { offset: 0, limit: 10 } });
  expect(owned.schedules.map((plan: { settings: { report_target: { kind: string } } }) => plan.settings.report_target.kind))
    .toEqual(['assistant', 'assistant']);
  await page.screenshot({ path: info.outputPath('plans.png') });

  // 暂停后排到最后并标注，恢复后回到原状态。
  // 暂停、恢复只在更多菜单里。
  await expect(plans.getByRole('button', { name: /^暂停 / })).toHaveCount(0);
  await plans.getByRole('button', { name: '更多操作 每日晨报' }).click();
  await page.getByRole('menuitem', { name: '暂停计划' }).click();
  await expect(plans.getByRole('listitem').last()).toContainText('已暂停');
  await expect(plans.getByRole('listitem').last()).toContainText('每日晨报');
  await page.screenshot({ path: info.outputPath('plans-paused.png') });
  await plans.getByRole('button', { name: '更多操作 每日晨报' }).click();
  await page.getByRole('menuitem', { name: '恢复计划' }).click();
  await expect(plans).not.toContainText('已暂停');

  // 删除助理的确认框说明计划影响；取消。
  await panel.getByRole('button', { name: '删除助理' }).click();
  const confirm_assistant = page.getByRole('dialog', { name: '删除助理' });
  await expect(confirm_assistant).toContainText('2');
  await page.screenshot({ path: info.outputPath('delete-assistant.png') });
  await confirm_assistant.getByRole('button', { name: '取消' }).click();

  // 更多菜单删除计划，确认后列表立即更新。
  await plans.getByRole('button', { name: '更多操作 每日晨报' }).click();
  await page.getByRole('menuitem', { name: '删除计划' }).click();
  const confirm_plan = page.getByRole('dialog', { name: '删除计划' });
  await expect(confirm_plan).toContainText('删除计划「每日晨报」？');
  await confirm_plan.getByRole('button', { name: '删除', exact: true }).click();
  await expect(confirm_plan).toHaveCount(0);
  await expect(plans.getByRole('heading', { name: '定时计划 (1)' })).toBeVisible();
  await expect(plans).not.toContainText('每日晨报');

  // 定时任务页只列主人的计划。
  await page.getByRole('complementary', { name: '会话导航' }).getByRole('button', { name: '定时任务', exact: true }).click();
  const schedules_page = page.getByRole('region', { name: '定时任务' });
  await expect(schedules_page.getByRole('heading', { name: '任务计划' })).toBeVisible();
  await expect(schedules_page).not.toContainText('每周周报跟进');
  await page.getByRole('navigation').getByRole('button', { name: /计划助理/ }).click();
  await expect(panel).toBeVisible();

  // 四套主题：展开状态跨刷新保持。
  for (const theme of ['default_light', 'monokai', 'solarized_light', 'solarized_dark']) {
    await page.evaluate((id) => localStorage.setItem('ez-assistant:theme', id), theme);
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(panel).toBeVisible();
    await expect(plans).toContainText('每周周报跟进');
    await page.screenshot({ path: info.outputPath('theme-' + theme + '.png') });
  }
  await page.evaluate(() => localStorage.setItem('ez-assistant:theme', 'default_light'));
  await page.reload();

  // 125%／150% 缩放：等效于可用布局宽度缩小。
  for (const [label, width, height] of [['125', 1152, 720], ['150', 960, 600]] as const) {
    await page.setViewportSize({ width, height });
    await expect(panel).not.toHaveAttribute('data-mode', 'hidden');
    await page.screenshot({ path: info.outputPath('zoom-' + label + '.png') });
  }

  // 覆盖层：Tab 不离开面板，Esc 关闭后焦点回到开关。
  await page.setViewportSize({ width: 760, height: 900 });
  await expect(panel).toHaveAttribute('data-mode', 'overlay');
  for (let i = 0; i < 12; i++) {
    await page.keyboard.press('Tab');
    expect(await panel.evaluate((node) => node.contains(document.activeElement))).toBe(true);
  }
  await page.keyboard.press('Escape');
  await expect(page.getByRole('button', { name: '展开助理信息' })).toBeFocused();
  await page.setViewportSize({ width: 1440, height: 900 });

  // 设备设置说明终端在助理的渠道中添加。
  await page.getByRole('button', { name: '账号与 Runtime', exact: true }).click();
  await page.getByRole('menuitem', { name: '设置', exact: true }).click();
  const settings = page.getByRole('dialog', { name: '设置' });
  await settings.getByRole('button', { name: '智能终端', exact: true }).click();
  await expect(settings.getByRole('note')).toHaveText('在助理的「渠道」中添加终端，对终端说话就是和这个助理私聊。');
  await expect(settings.getByRole('button', { name: '智能终端', exact: true })).toHaveAttribute('aria-current', 'page');
  await page.screenshot({ path: info.outputPath('device-notice.png') });
});
