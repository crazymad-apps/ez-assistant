import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { observable, runInAction } from 'mobx';
import { afterEach, expect, it, vi } from 'vitest';
import type {
  AssistantCapabilities,
  AssistantChannelSnapshot,
  AssistantConfirmationSnapshot,
  AssistantListItem,
  RuntimeCommand,
} from '@ez-assistant/protocol';
import { AssistantDialogs } from '../../src/features/assistants/AssistantDialogs';
import { ReceptionDialog } from '../../src/features/assistants/AssistantInfoPanel/ReceptionDialog';
import { ConfirmationsBar } from '../../src/features/assistants/ConfirmationsBar';
import type { RootStore } from '../../src/stores/RootStore';
import { RootStoreProvider } from '../../src/stores/RootStoreContext';

afterEach(cleanup);

function makeChannel(patch: Partial<AssistantChannelSnapshot> = {}): AssistantChannelSnapshot {
  return {
    channel_id: 'channel-1',
    assistant_id: 'assistant-1',
    platform: 'dingtalk',
    client_id: 'ding-app',
    status: 'connected',
    owner: { display_name: '陈主人', bound_at_ms: 10 },
    last_connected_at_ms: 10,
    last_disconnected_at_ms: null,
    reception: {
      enabled: true,
      mode: 'delegate',
      confirm_delegation: true,
      confirm_delivery: true,
      permissions: {
        deny_shell: true,
        deny_file_access: true,
        mcp_allowlist: [],
        skill_allowlist: [],
        plugin_allowlist: [],
      },
    },
    ...patch,
  };
}

function makeConfirmation(
  patch: Partial<AssistantConfirmationSnapshot> = {},
): AssistantConfirmationSnapshot {
  return {
    confirmation_id: 'confirm-1',
    assistant_id: 'assistant-1',
    kind: 'delegation',
    contact_id: 'contact-1',
    contact_name: '张三',
    platform: 'dingtalk',
    message: '请帮忙核对季度采购预算',
    files: [],
    created_at_ms: 1_700_000_000_000,
    expires_at_ms: 1_700_086_400_000,
    ...patch,
  };
}

function capabilities(patch: Partial<AssistantCapabilities> = {}): AssistantCapabilities {
  return {
    deny_shell: false,
    deny_file_access: false,
    mcp_allowlist: [],
    skill_allowlist: [],
    plugin_allowlist: [],
    ...patch,
  };
}

it('shows Gate 1 and Gate 2 switches in delegate mode and warns when Gate 1 is off without assistant restrictions (B6)', async () => {
  const save = vi.fn(async () => {});
  const store = {
    assistants: observable({
      client: {},
      items: [],
    }),
  } as unknown as RootStore;

  const { rerender } = render(
    <RootStoreProvider store={store}>
      <ReceptionDialog
        initial={makeChannel().reception}
        platform="dingtalk"
        capabilities={capabilities()}
        on_close={vi.fn()}
        save={save}
      />
    </RootStoreProvider>,
  );

  expect(screen.getByText('人工确认')).toBeInTheDocument();
  expect(screen.queryByText(/两道关卡|主控/)).not.toBeInTheDocument();
  const gate1 = screen.getByRole('switch', { name: /委托前确认/ });
  const gate2 = screen.getByRole('switch', { name: /交付前确认/ });
  expect(gate1).toBeChecked();
  expect(gate2).toBeChecked();
  expect(screen.queryByText('联系人可以间接使用本助理的本机能力')).not.toBeInTheDocument();

  // 关闭委托前确认且助理无禁止项：显示 B6 风险提示。
  fireEvent.click(gate1);
  expect(screen.getByText('联系人可以间接使用本助理的本机能力')).toBeInTheDocument();

  // 若助理开启了禁止项，风险提示隐藏。
  rerender(
    <RootStoreProvider store={store}>
      <ReceptionDialog
        initial={makeChannel().reception}
        platform="dingtalk"
        capabilities={capabilities({ deny_shell: true })}
        on_close={vi.fn()}
        save={save}
      />
    </RootStoreProvider>,
  );
  expect(screen.queryByText('联系人可以间接使用本助理的本机能力')).not.toBeInTheDocument();

  // 关闭关卡二并保存，检查提交载荷。
  fireEvent.click(screen.getByRole('switch', { name: /交付前确认/ }));
  fireEvent.click(screen.getByRole('button', { name: '保存' }));
  await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
  expect(save).toHaveBeenCalledWith(
    expect.objectContaining({
      enabled: true,
      mode: 'delegate',
      confirm_delegation: false,
      confirm_delivery: false,
    }),
  );
});

it('expands ConfirmationsBar to approve delegation with note, edit/send or reject delivery, preview/download files, and report attachment_changed', async () => {
  let list: AssistantConfirmationSnapshot[] = [
    makeConfirmation({
      confirmation_id: 'conf-del',
      kind: 'delegation',
      contact_name: '张三',
      message: '请查华东区报价单',
      files: [{ original_name: 'quote.txt', size_bytes: 128, media_type: 'text/plain' }],
    }),
    makeConfirmation({
      confirmation_id: 'conf-dlv',
      kind: 'delivery',
      contact_name: '李四',
      message: '原版报价 9800 元',
    }),
  ];

  const command = vi.fn(async (cmd: RuntimeCommand) => {
    if (cmd.type === 'list_assistant_confirmations') {
      return { type: 'list_assistant_confirmations', payload: { confirmations: list } };
    }
    if (cmd.type === 'resolve_assistant_confirmation') {
      const id = cmd.payload.confirmation_id;
      list = list.filter((entry) => entry.confirmation_id !== id);
      const outcome = id === 'conf-tampered' ? 'attachment_changed' : 'forwarded';
      return {
        type: 'resolve_assistant_confirmation',
        payload: { confirmation_id: id, outcome },
      };
    }
    throw new Error('unexpected runtime command');
  });
  const resource = vi.fn(async (_path: string, _init: unknown, decode: (res: Response) => Promise<unknown>) =>
    decode(new Response('报价明细正文', { headers: { 'content-type': 'text/plain; charset=utf-8' } })),
  );
  const download = vi.fn(async () => {});
  const assistants = observable({
    client: { command, resource },
    confirmation_revisions: {} as Record<string, number>,
  });
  const store = {
    assistants,
    local_files: { download },
  } as unknown as RootStore;

  render(
    <RootStoreProvider store={store}>
      <ConfirmationsBar assistant_id="assistant-1" />
    </RootStoreProvider>,
  );

  const toggle = await screen.findByRole('button', { name: /待确认/ });
  expect(toggle).toHaveTextContent('2');
  fireEvent.click(toggle);

  // 附件预览与下载走待确认附件路由。
  fireEvent.click(await screen.findByRole('button', { name: '下载 quote.txt' }));
  expect(download).toHaveBeenCalledWith(
    '/assistants/assistant-1/confirmations/conf-del/files/0/download',
    'quote.txt',
  );
  fireEvent.click(screen.getByRole('button', { name: '预览 quote.txt' }));
  await waitFor(() =>
    expect(resource).toHaveBeenCalledWith(
      '/assistants/assistant-1/confirmations/conf-del/files/0/preview',
      expect.any(Object),
      expect.any(Function),
    ),
  );
  fireEvent.click(screen.getByRole('button', { name: '关闭' }));

  // 委托：附补充说明并同意。
  fireEvent.change(screen.getByLabelText('补充说明'), { target: { value: '优先处理' } });
  fireEvent.click(screen.getByRole('button', { name: '同意' }));
  await waitFor(() =>
    expect(command).toHaveBeenCalledWith({
      type: 'resolve_assistant_confirmation',
      payload: {
        confirmation_id: 'conf-del',
        action: { type: 'approve', note: '优先处理' },
      },
    }),
  );

  // 交付：编辑文字后发送。
  fireEvent.click(await screen.findByRole('button', { name: '编辑' }));
  fireEvent.change(screen.getByLabelText('修改交付内容'), { target: { value: '修订报价 9500 元' } });
  fireEvent.click(screen.getByRole('button', { name: '发送修改' }));
  await waitFor(() =>
    expect(command).toHaveBeenCalledWith({
      type: 'resolve_assistant_confirmation',
      payload: {
        confirmation_id: 'conf-dlv',
        action: { type: 'send', text: '修订报价 9500 元' },
      },
    }),
  );

  // 收到事件后重读并显示 attachment_changed 反馈。
  list = [
    makeConfirmation({
      confirmation_id: 'conf-tampered',
      kind: 'delivery',
      contact_name: '王五',
      message: '带附件交付',
    }),
  ];
  act(() => {
    runInAction(() => {
      assistants.confirmation_revisions['assistant-1'] = 1;
    });
  });
  fireEvent.click(await screen.findByRole('button', { name: /待确认/ }));
  fireEvent.click(await screen.findByRole('button', { name: '发送' }));
  expect(
    await screen.findByText('附件在提交后已变更，本次未送达，已通知发送方重新提交。'),
  ).toBeInTheDocument();
});

it('shows contact_count and confirmation_count in the assistant deletion confirmation dialog', async () => {
  const command = vi.fn(async (cmd: RuntimeCommand) => {
    if (cmd.type === 'prepare_delete_assistant') {
      return {
        type: 'prepare_delete_assistant',
        payload: {
          confirmation_token: 'tok-1',
          expires_at_ms: Date.now() + 60_000,
          impact: {
            has_active_work: false,
            message_count: 12,
            file_count: 3,
            schedule_count: 0,
            reporting_schedule_count: 0,
            channels: ['dingtalk'],
            contact_count: 2,
            confirmation_count: 4,
          },
        },
      };
    }
    throw new Error('unexpected command');
  });
  const item = { assistant_id: 'assistant-1', name: '采购' } as AssistantListItem;
  const store = {
    assistants: observable({
      client: { command },
      items: [item],
      dialog: { kind: 'delete', id: 'assistant-1' },
      openDialog: vi.fn(),
    }),
  } as unknown as RootStore;

  render(
    <RootStoreProvider store={store}>
      <AssistantDialogs />
    </RootStoreProvider>,
  );

  expect(await screen.findByText('将删除 2 位联系人的接待记录与相关会话。')).toBeInTheDocument();
  expect(screen.getByText('将清空 4 项待确认事项。')).toBeInTheDocument();
});

it('shows reception permissions in self_service mode, disables assistant-restricted items, warns on direct local capabilities, and saves permissions', async () => {
  const command = vi.fn(async (cmd: RuntimeCommand) => {
    if (cmd.type === 'list_mcp_server_options') {
      return {
        type: 'list_mcp_server_options',
        payload: {
          servers: [
            { server_key: 'docs-mcp', display_name: '文档检索', plugin_name: null, enabled: true },
            { server_key: 'admin-mcp', display_name: '内部管理', plugin_name: null, enabled: true },
            { server_key: 'plugin-mcp', display_name: '插件内置 MCP', plugin_name: 'crm', enabled: true },
          ],
        },
      };
    }
    if (cmd.type === 'list_skills') {
      return {
        type: 'list_skills',
        payload: {
          snapshot: {
            skills: [
              { name: 'faq-skill', plugin_name: null, enabled: true },
              { name: 'secret-skill', plugin_name: null, enabled: true },
              { name: 'crm-skill', plugin_name: 'crm', enabled: true },
            ],
          },
        },
      };
    }
    if (cmd.type === 'list_plugins') {
      return {
        type: 'list_plugins',
        payload: {
          plugins: [
            { name: 'crm', display_name: 'CRM 插件', enabled: true },
            { name: 'erp', display_name: 'ERP 插件', enabled: true },
          ],
        },
      };
    }
    throw new Error(`unexpected command ${cmd.type}`);
  });
  const save = vi.fn(async () => {});
  const store = {
    assistants: observable({
      client: { command },
      items: [],
    }),
  } as unknown as RootStore;

  const initialChannel = makeChannel({
    reception: {
      enabled: true,
      mode: 'self_service',
      confirm_delegation: true,
      confirm_delivery: true,
      permissions: {
        deny_shell: true,
        deny_file_access: true,
        mcp_allowlist: [],
        skill_allowlist: [],
        plugin_allowlist: [],
      },
    },
  });

  render(
    <RootStoreProvider store={store}>
      <ReceptionDialog
        initial={initialChannel.reception}
        platform="dingtalk"
        capabilities={capabilities({
          deny_shell: true,
          deny_file_access: false,
          mcp_allowlist: ['docs-mcp'],
          skill_allowlist: ['faq-skill'],
          plugin_allowlist: ['crm'],
        })}
        on_close={vi.fn()}
        save={save}
      />
    </RootStoreProvider>,
  );

  // 助理已禁止 Shell，接待设置里必须锁定不可开启；两项本机能力均禁止时不显示风险提示。
  const denyShell = screen.getByRole('switch', { name: /禁止使用 Shell/ });
  const denyFiles = screen.getByRole('switch', { name: /禁止读写本机文件/ });
  expect(denyShell).toBeChecked();
  expect(denyShell).toBeDisabled();
  expect(denyFiles).toBeChecked();
  expect(denyFiles).not.toBeDisabled();
  expect(screen.queryByText('联系人可以直接使用这些本机能力')).not.toBeInTheDocument();

  // 允许联系人读写本机文件后显示风险提示。
  fireEvent.click(denyFiles);
  expect(denyFiles).not.toBeChecked();
  expect(screen.getByText('联系人可以直接使用这些本机能力')).toBeInTheDocument();

  // 等待三项能力目录加载完毕；助理未放行的项不可勾选，插件内置 MCP/Skill 不重复出现在独立列表。
  const docsMcp = await screen.findByRole('checkbox', { name: /文档检索/ });
  const adminMcp = screen.getByRole('checkbox', { name: /内部管理/ });
  expect(docsMcp).not.toBeDisabled();
  expect(adminMcp).toBeDisabled();
  expect(screen.queryByRole('checkbox', { name: /插件内置 MCP/ })).not.toBeInTheDocument();

  const faqSkill = screen.getByRole('checkbox', { name: /faq-skill/ });
  const secretSkill = screen.getByRole('checkbox', { name: /secret-skill/ });
  expect(faqSkill).not.toBeDisabled();
  expect(secretSkill).toBeDisabled();
  expect(screen.queryByRole('checkbox', { name: /crm-skill/ })).not.toBeInTheDocument();

  const crmPlugin = screen.getByRole('checkbox', { name: /CRM 插件/ });
  const erpPlugin = screen.getByRole('checkbox', { name: /ERP 插件/ });
  expect(crmPlugin).not.toBeDisabled();
  expect(erpPlugin).toBeDisabled();

  fireEvent.click(docsMcp);
  fireEvent.click(faqSkill);
  fireEvent.click(crmPlugin);

  fireEvent.click(screen.getByRole('button', { name: '保存' }));
  await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
  expect(save).toHaveBeenCalledWith(
    expect.objectContaining({
      enabled: true,
      mode: 'self_service',
      permissions: {
        deny_shell: true,
        deny_file_access: false,
        mcp_allowlist: ['docs-mcp'],
        skill_allowlist: ['faq-skill'],
        plugin_allowlist: ['crm'],
      },
    }),
  );
});

it('labels confirmations by purpose and keeps the old labels when the runtime sends none', async () => {
  const list: AssistantConfirmationSnapshot[] = [
    makeConfirmation({ confirmation_id: 'c-work', kind: 'delegation', purpose: 'work', message: '整理报价' }),
    makeConfirmation({ confirmation_id: 'c-ask', kind: 'delegation', purpose: 'ask', message: '能否延期' }),
    makeConfirmation({ confirmation_id: 'c-result', kind: 'delivery', purpose: 'work_result', message: '报价已整理' }),
    makeConfirmation({ confirmation_id: 'c-reply', kind: 'delivery', purpose: 'owner_reply', message: '可以延期' }),
    makeConfirmation({ confirmation_id: 'c-old', kind: 'delivery', message: '旧版交付' }),
  ];
  const command = vi.fn(async (cmd: RuntimeCommand) => {
    if (cmd.type === 'list_assistant_confirmations') {
      return { type: 'list_assistant_confirmations', payload: { confirmations: list } };
    }
    throw new Error('unexpected runtime command');
  });
  const store = {
    assistants: observable({ client: { command }, confirmation_revisions: {} as Record<string, number> }),
    local_files: { download: vi.fn() },
  } as unknown as RootStore;
  render(
    <RootStoreProvider store={store}>
      <ConfirmationsBar assistant_id="assistant-1" />
    </RootStoreProvider>,
  );
  fireEvent.click(await screen.findByRole('button', { name: /待确认/ }));
  const tag = (text: string) => screen.getByText(text).closest('article')?.querySelector('header span')?.textContent;
  await screen.findByText('整理报价');
  expect(tag('整理报价')).toBe('要办理');
  expect(tag('能否延期')).toBe('要询问你');
  expect(tag('报价已整理')).toBe('后台工作');
  expect(tag('可以延期')).toBe('你的答复');
  expect(tag('旧版交付')).toBe('交付');
  for (const text of ['主控', '分身']) expect(document.body.textContent).not.toContain(text);
});
