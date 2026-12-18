import { test, expect, type Page } from '@playwright/test';
import { compatibilityHeaders } from '@ez-assistant/protocol';

test.use({ channel: 'chromium' });

async function command(type: string, payload: object) {
  const host = JSON.parse(process.env.EZ_ASSISTANT_E2E_BOOTSTRAP!);
  const response = await fetch(host.base_url + '/commands', {
    method: 'POST',
    headers: { ...compatibilityHeaders(), Authorization: 'Bearer ' + host.access_token, 'Content-Type': 'application/json' },
    body: JSON.stringify({ request_id: crypto.randomUUID(), command: { scope: 'runtime', payload: { type, payload } } }),
  });
  expect(response.ok).toBeTruthy();
  return (await response.json()).result.payload.payload;
}

async function login(page: Page) {
  const fixture = JSON.parse(process.env.EZ_ASSISTANT_E2E_BOOTSTRAP!);
  const result = await fetch(fixture.base_url + '/auth/login', {
    method: 'POST',
    headers: { ...compatibilityHeaders(), Authorization: 'Bearer ' + fixture.access_token, 'Content-Type': 'application/json' },
    body: JSON.stringify({ method: 'desktop' }),
  });
  expect(result.ok).toBeTruthy();
  const { token } = await result.json();
  await page.goto(fixture.base_url + '/#token=' + encodeURIComponent(token));
}

/** v0.37.1 M2：开发者开关、调试入口、图谱与来往记录（C1–C4 的界面部分）。 */
test('助理调试图谱显示主控、工作会话与助理间来往', async ({ page }, info) => {
  test.setTimeout(90_000);
  await page.setViewportSize({ width: 1440, height: 900 });
  const buyer = await command('create_assistant', { name: 'F02 采购', idempotency_key: 'f02-buyer' });
  await command('create_assistant', { name: 'F02 财务', capabilities: { deny_shell: true }, idempotency_key: 'f02-finance' });
  // 记录应用快照读取次数，评估工作会话事件进入产品流后的刷新量（技术方案 3.4）。
  const reads: { at: number; type: string }[] = [];
  page.on('request', (request) => {
    if (!request.url().endsWith('/commands')) return;
    const type = request.postDataJSON()?.command?.payload?.type;
    if (type === 'get_application_snapshot') reads.push({ at: Date.now(), type });
  });
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: /F02 采购/ }).click();
  const input = page.getByRole('textbox', { name: '输入消息', exact: true });
  await input.fill('F02_PURCHASE 整理报价');
  await input.press('Enter');
  const chat = page.getByRole('log', { name: '私聊记录' });
  const started = Date.now();
  await expect(chat.getByRole('button', { name: '预览 采购复核.md' })).toBeVisible({ timeout: 45_000 });
  console.log(`application snapshot reads during the run: ${reads.filter((read) => read.at >= started).length} in ${Date.now() - started} ms`);

  // C1：开关默认关闭，右侧栏没有入口。
  const toggle = page.getByRole('button', { name: '展开助理信息' });
  if (await toggle.count()) await toggle.click();
  const panel = page.locator('aside[aria-label="助理信息"]');
  await expect(panel.getByRole('button', { name: '助理设置', exact: true })).toBeVisible();
  await expect(panel.getByRole('button', { name: '调试', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: '账号与 Runtime' }).click();
  await page.getByRole('menuitem', { name: '设置' }).click();
  await page.getByRole('button', { name: /^状态与诊断/ }).click();
  await page.getByRole('switch', { name: /助理调试/ }).check();
  await page.keyboard.press('Escape');
  await page.reload();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: /F02 采购/ }).click();
  const reopened = page.getByRole('button', { name: '展开助理信息' });
  if (await reopened.count()) await reopened.click();
  await panel.getByRole('button', { name: '调试', exact: true }).click();

  // C2/C3：主控、工作会话与财务助理的连线。
  const view = page.getByRole('region', { name: '助理调试' });
  await expect(view.getByRole('heading', { name: '调试 · F02 采购' })).toBeVisible();
  await expect(view.getByRole('region', { name: '主控' }).getByText('F02 采购')).toBeVisible();
  // v0.37.2 F04：工作会话按工作区收起，展开后才显示。
  const group = view.getByRole('region', { name: '工作会话' }).getByRole('button', { name: /临时工作/ });
  await expect(group).toHaveAttribute('aria-expanded', 'false');
  await expect(view.getByText('F02 报价核对')).toHaveCount(0);
  await group.click();
  await expect(view.getByRole('region', { name: '工作会话' }).getByText('F02 报价核对')).toBeVisible();
  const edge = view.getByRole('button', { name: /^请求 1\/0 · 答复 0\/1/ });
  await expect(edge).toBeVisible();
  await view.getByRole('button', { name: '收起助理信息' }).click();
  // 画布：打开时适应窗口；滚轮缩放、拖动平移，拖动结束不触发卡片点击。
  const canvas = view.getByRole('group', { name: /关系图谱/ });
  const scale = view.getByLabel('当前比例');
  await view.getByRole('button', { name: '100%' }).click();
  await expect(scale).toHaveText('100%');
  const box = (await canvas.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.wheel(0, 300);
  await expect.poll(async () => parseInt((await scale.textContent()) ?? '0')).toBeLessThan(100);
  const card = view.getByRole('region', { name: '工作会话' }).getByRole('button', { name: /F02 报价核对/ });
  const before = (await card.boundingBox())!;
  await page.mouse.move(before.x + 20, before.y + 20);
  await page.mouse.down();
  await page.mouse.move(before.x - 60, before.y + 50, { steps: 5 });
  await page.mouse.up();
  const after = (await card.boundingBox())!;
  expect(Math.round(after.x - before.x)).toBe(-80);
  await expect(view.getByRole('region', { name: '会话详情' })).toHaveCount(0);
  await view.getByRole('button', { name: '适应窗口' }).click();
  await page.screenshot({ path: info.outputPath('debug-graph.png'), animations: 'disabled' });
  await edge.click();
  const drawer = view.getByRole('complementary', { name: '与 F02 财务 的来往' });
  await expect(drawer.getByText('发出请求')).toBeVisible();
  await expect(drawer.getByText('收到答复')).toBeVisible();
  await expect(drawer.getByText('F02_PURCHASE 财务已复核')).toBeVisible();
  await expect(drawer.getByText('已送达对方主控')).toBeVisible();
  await expect(drawer.getByText('已送达主控', { exact: true })).toBeVisible();
  await page.screenshot({ path: info.outputPath('debug-exchanges.png'), animations: 'disabled' });

  // M3：来往记录跳到送达会话并定位到那条内部内容（v0.37.1 新记录带送达消息）。
  const reply = drawer.locator('article').filter({ hasText: '收到答复' });
  await reply.getByRole('button', { name: '查看全文' }).click();
  const detail = view.getByRole('region', { name: '会话详情' });
  await expect(detail.getByRole('switch', { name: '显示内部内容' })).toBeChecked();
  const located = detail.locator('[data-navigation-highlight]');
  await expect(located).toHaveAttribute('aria-label', '内部内容');
  await expect(located).toContainText('F02_PURCHASE 财务已复核');
  await page.screenshot({ path: info.outputPath('debug-located.png'), animations: 'disabled' });
  await detail.getByRole('switch', { name: '显示内部内容' }).uncheck();
  await expect(detail.getByLabel('内部内容', { exact: true })).toHaveCount(0);
  await detail.getByRole('button', { name: '系统提示' }).click();
  await expect(page.getByRole('dialog').last()).toBeVisible();
  await page.keyboard.press('Escape');
  await detail.getByRole('button', { name: '图谱' }).click();

  // M3：工作会话详情显示派工、工具调用与结果；空闲时可清空，清空后上下文为空、标题与归属保留。
  await view.getByRole('region', { name: '工作会话' }).getByRole('button', { name: /F02 报价核对/ }).click();
  await expect(detail.getByRole('heading', { name: 'F02 报价核对' })).toBeVisible();
  // 交付改由 report_to_controller 完成，正文不再重复结论；派工内容可直接看到。
  await expect(detail.getByText('F02_PURCHASE 核对税率')).toBeVisible();
  await detail.getByRole('button', { name: '处理过程' }).last().click();
  await expect(detail.getByRole('button', { name: /^工具调用：/ }).first()).toBeVisible();
  await page.screenshot({ path: info.outputPath('debug-work.png'), animations: 'disabled' });
  await detail.getByRole('button', { name: '清空会话' }).click();
  const confirm = page.getByRole('dialog', { name: /清空「F02 报价核对」/ });
  await expect(confirm.getByText('清空后该工作会话从头开始，主控仍按原标题管理它。')).toBeVisible();
  await confirm.getByRole('button', { name: '清空', exact: true }).click();
  await expect(confirm).toHaveCount(0);
  await expect(detail.getByText('会话还没有内容。')).toBeVisible();
  await detail.getByRole('button', { name: '图谱' }).click();
  await expect(view.getByRole('region', { name: '工作会话' }).getByText('F02 报价核对')).toBeVisible();
  // 清空不动私聊记录。
  const history = await command('get_assistant_chat', { assistant_id: buyer.assistant_id });
  expect(history.messages).toHaveLength(2);

  // 点对方助理跳到它的图谱。
  await view.getByRole('region', { name: /其他助理/ }).getByRole('button', { name: /F02 财务/ }).click();
  await expect(view.getByRole('heading', { name: '调试 · F02 财务' })).toBeVisible();
  await expect(view.getByRole('button', { name: /^请求 0\/1 · 答复 1\/0/ })).toBeVisible();

  await view.getByRole('button', { name: '返回私聊', exact: true }).click();
  await expect(page.getByRole('region', { name: '助理私聊' })).toBeVisible();
});

/** v0.37.2 F04：助理创建的工作区在协作模式带标记，调试视图按工作区展开（C7、C8）。 */
test('工作会话按工作区展开，助理创建的项目带标记', async ({ page }, info) => {
  test.setTimeout(90_000);
  await page.setViewportSize({ width: 1440, height: 900 });
  const { assistant_id } = await command('create_assistant', { name: 'F04 编辑', idempotency_key: 'f04-editor' });
  await page.addInitScript(() => localStorage.setItem('ez-assistant:assistant-debug', 'true'));
  await login(page);
  await page.getByRole('radio', { name: '助理模式' }).click();
  await page.getByRole('navigation', { name: '助理列表' }).getByRole('button', { name: /F04 编辑/ }).click();
  const input = page.getByRole('textbox', { name: '输入消息', exact: true });
  await input.fill('F04_PROJECT 新项目');
  await input.press('Enter');
  const read = () => command('get_assistant_debug_graph', { assistant_id });
  await expect.poll(async () => (await read()).workspaces.length, { timeout: 30_000 }).toBe(1);
  const toggle = page.getByRole('button', { name: '展开助理信息' });
  if (await toggle.count()) await toggle.click();
  await page.locator('aside[aria-label="助理信息"]').getByRole('button', { name: '调试', exact: true }).click();

  const view = page.getByRole('region', { name: '助理调试' });
  const work = view.getByRole('region', { name: '工作会话' });
  const card = work.getByRole('button', { name: /F04 方屿/ });
  await expect(card).toHaveAttribute('aria-expanded', 'false');
  await expect(work.getByText('F04 大纲')).toHaveCount(0);
  await expect.poll(async () => (await read()).sessions.every((item: { summary: { active_run_id: string | null } }) => !item.summary.active_run_id)).toBe(true);
  await view.getByRole('button', { name: '收起助理信息' }).click();
  await page.screenshot({ path: info.outputPath('workspace-collapsed.png'), animations: 'disabled' });
  const scale = await view.getByLabel('当前比例').textContent();
  await card.click();
  await expect(work.getByText('F04 大纲')).toBeVisible();
  await expect(view.getByLabel('当前比例')).toHaveText(scale!);
  await page.screenshot({ path: info.outputPath('workspace-expanded.png'), animations: 'disabled' });
  await work.getByRole('button', { name: /F04 大纲/ }).click();
  const detail = view.getByRole('region', { name: '会话详情' });
  await expect(detail.getByRole('heading', { name: 'F04 大纲' })).toBeVisible();
  await detail.getByRole('button', { name: '图谱' }).click();
  await expect(card).toHaveAttribute('aria-expanded', 'true');

  // 协作模式的项目列表带标记，悬停说明创建者；删除助理后项目保留、标记消失。
  await page.getByRole('radio', { name: '协作模式' }).click();
  const project = page.getByRole('button', { name: /F04 方屿 助理创建/ });
  await expect(project).toBeVisible();
  await expect(project.getByText('助理创建')).toHaveAttribute('title', '由助理“F04 编辑”创建');
  await page.screenshot({ path: info.outputPath('workspace-marker.png'), animations: 'disabled' });

  // 主人移除项目后，调试视图仍按原名称分组并标注。
  const workspace_id = (await read()).workspaces[0].workspace_id;
  await command('remove_workspace', { workspace_id });
  await expect(project).toHaveCount(0);
  await page.getByRole('radio', { name: '助理模式' }).click();
  const reopened = page.getByRole('button', { name: '展开助理信息' });
  if (await reopened.count()) await reopened.click();
  await page.locator('aside[aria-label="助理信息"]').getByRole('button', { name: '调试', exact: true }).click();
  await expect(card).toContainText('已移除');
  await page.screenshot({ path: info.outputPath('workspace-removed.png'), animations: 'disabled' });

  await command('restore_workspace', { workspace_id });
  const { confirmation_token } = await command('prepare_delete_assistant', { assistant_id });
  await command('delete_assistant', { assistant_id, confirmation_token });
  await page.getByRole('radio', { name: '协作模式' }).click();
  await expect(page.getByRole('button', { name: /F04 方屿/ }).first()).toBeVisible();
  await expect(page.getByText('助理创建')).toHaveCount(0);
});
