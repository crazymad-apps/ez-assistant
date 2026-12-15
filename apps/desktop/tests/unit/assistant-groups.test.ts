import { describe, expect, it, vi } from 'vitest';
import type { AssistantGroupMessage, AssistantGroupSnapshot, RuntimeCommand } from '@ez-assistant/protocol';
import { AssistantStore } from '../../src/features/assistants/AssistantStore';
import { NavigationStore } from '../../src/stores/NavigationStore';
import type { RuntimeClient } from '../../src/runtime-client/RuntimeClient';

function storeWith(command: (cmd: RuntimeCommand) => Promise<unknown>) {
  const store = new AssistantStore(new NavigationStore(), () => {});
  store.client = { command } as RuntimeClient;
  return store;
}
function group(id: string, members = ['A', 'B']): AssistantGroupSnapshot {
  return { group_id: id, name: '项目', members, last_message: null, created_at_ms: 1, updated_at_ms: 1 };
}
function message(sequence: number, key?: string): AssistantGroupMessage {
  return {
    message_id: 'gim_' + sequence, group_id: 'G', sequence,
    sender: key ? { type: 'owner' } : { type: 'assistant', assistant_id: 'A' },
    parts: [{ type: 'text', text: 'hi' }], client_idempotency_key: key, reply_to_message_id: null,
    created_at_ms: 1, owner_status: null,
  };
}

describe('内置群', () => {
  it('选中群与选中助理互斥，并随偏好保存', () => {
    const store = new AssistantStore(new NavigationStore(), () => {});
    store.select('A');
    store.selectGroup('G');
    expect([store.selected_group, store.preference.group, store.selected]).toEqual(['G', 'G', 'A']);
    store.select('B');
    expect(store.selected_group).toBeNull();
    const restored = new AssistantStore(new NavigationStore(), () => {});
    restored.restore({ mode: 'assistant', selected: 'A', group: 'G' });
    expect(restored.selected_group).toBe('G');
  });

  it('发送时带上已选的 @ 成员并清空；以正式历史核销', async () => {
    const sent: RuntimeCommand[] = [];
    const history: AssistantGroupMessage[] = [];
    const store = storeWith(async (cmd) => {
      if (cmd.type === 'list_assistant_groups') return { payload: { groups: [group('G')] } };
      if (cmd.type === 'get_assistant_group_chat') return { payload: { messages: [...history].reverse(), next_cursor: null } };
      if (cmd.type === 'send_assistant_group_message') {
        sent.push(cmd);
        const result = message(1, cmd.payload.idempotency_key);
        history.push(result);
        return { payload: result };
      }
      throw new Error('unexpected ' + cmd.type);
    });
    const groups = store.groups;
    const chat = groups.chat('G');
    chat.text = '请看一下';
    groups.setMentions('G', ['B']);
    groups.send('G');
    expect(groups.mentions.G).toEqual([]);
    await vi.waitFor(() => expect(chat.pending).toHaveLength(0));
    expect(sent[0].type === 'send_assistant_group_message' && sent[0].payload.mentions).toEqual(['B']);
    expect(chat.messages.map((m) => m.sequence)).toEqual([1]);
  });

  it('不 @ 时不带 mentions；失败保留草稿可重试', async () => {
    let fail = true;
    const store = storeWith(async (cmd) => {
      if (cmd.type === 'send_assistant_group_message') {
        if (fail) throw new Error('送达结果未知');
        expect(cmd.payload.mentions).toBeUndefined();
        return { payload: message(1, cmd.payload.idempotency_key) };
      }
      return { payload: { groups: [group('G')] } };
    });
    const chat = store.groups.chat('G');
    chat.text = '大家好';
    store.groups.send('G');
    await vi.waitFor(() => expect(chat.pending[0]?.error).toBe('送达结果未知'));
    const key = chat.pending[0].request.idempotency_key;
    fail = false;
    await store.groups.retry('G', chat.pending[0]);
    expect(chat.pending).toHaveLength(0);
    expect(chat.messages[0].client_idempotency_key).toBe(key);
  });

  it('群聊变化时重读已打开的群；群解散后释放本地聊天', async () => {
    const history = [message(1)];
    let groups = [group('G')];
    const store = storeWith(async (cmd) => {
      if (cmd.type === 'list_assistant_groups') return { payload: { groups } };
      if (cmd.type === 'get_assistant_group_chat') return { payload: { messages: [...history].reverse(), next_cursor: null } };
      throw new Error('unexpected');
    });
    await store.groups.list();
    await store.groups.refresh('G');
    history.push(message(2));
    store.observe({ type: 'assistant_group_chat_changed', group_id: 'G', sequence: 2 });
    await vi.waitFor(() => expect(store.groups.chat('G').messages.map((m) => m.sequence)).toEqual([1, 2]));
    groups = [];
    store.observe({ type: 'assistant_groups_changed' });
    await vi.waitFor(() => expect(store.groups.items).toHaveLength(0));
    expect(store.groups.chats.has('G')).toBe(false);
  });

  it('成员处理状态来自主人对话的 typing，联系人接待不计入', () => {
    const store = new AssistantStore(new NavigationStore(), () => {});
    store.observe({ type: 'assistant_typing', assistant_id: 'A', typing: true });
    store.observe({ type: 'assistant_typing', assistant_id: 'B', typing: true, contact_id: 'c1' });
    expect(store.groups.typing).toEqual({ A: true });
  });
});
