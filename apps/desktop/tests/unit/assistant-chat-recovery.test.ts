import { describe, expect, it, vi } from 'vitest';
import type { AssistantChatMessage, RuntimeCommand, SendAssistantMessageRequest } from '@ez-assistant/protocol';
import { AssistantStore } from '../../src/features/assistants/AssistantStore';
import { NavigationStore } from '../../src/stores/NavigationStore';
import type { RuntimeClient } from '../../src/runtime-client/RuntimeClient';

function storeWith(command: (cmd: RuntimeCommand) => Promise<unknown>, uploadAssistantFile?: RuntimeClient['uploadAssistantFile']) {
  const store = new AssistantStore(new NavigationStore(), () => {});
  store.client = { command, uploadAssistantFile } as RuntimeClient;
  return store;
}
function message(sequence: number, key?: string): AssistantChatMessage {
  return {
    message_id: 'im_' + sequence, sequence, sender: key ? 'owner' : 'assistant', parts: [{ type: 'text', text: 'same text' }],
    client_idempotency_key: key, created_at_ms: 1234, owner_status: key ? 'delivered' : null,
    reply_to_message_id: null,
  };
}
const page = (messages: AssistantChatMessage[]) => ({ payload: { messages, typing: false, next_cursor: null } });
const contacts = { payload: { assistants: [{ assistant_id: 'A' }, { assistant_id: 'B' }] } };

describe('私聊故障隔离', () => {
  it('发送失败仍接收同聊新消息；只用请求键核销回执', async () => {
    const history = [message(1)];
    const store = storeWith(async cmd => {
      if (cmd.type === 'list_assistants') return contacts;
      if (cmd.type === 'get_assistant_chat') return page(history);
      throw new Error('送达结果未知');
    });
    const chat = store.chat('A');
    await store.refresh('A');
    chat.text = 'same text';
    store.send('A');
    await vi.waitFor(() => expect(chat.pending[0]?.error).toBe('送达结果未知'));
    const key = chat.pending[0].request.idempotency_key;
    history.push(message(2, 'other-client'), message(3));
    store.observe({ type: 'assistant_chat_changed', assistant_id: 'A', sequence: 3 });
    await vi.waitFor(() => expect(chat.messages.map(m => m.sequence)).toEqual([1, 2, 3]));
    expect(chat.pending).toHaveLength(1);
    history.push(message(4, key));
    await store.refresh('A');
    expect(chat.pending).toHaveLength(0);
    expect(chat.messages.map(m => m.sequence)).toEqual([1, 2, 3, 4]);
  });

  it('上传失效后用原文件重传，重发沿用原请求键和引用', async () => {
    const uploaded = { file_id: 'fresh', original_name: 'quote.txt', size_bytes: 1, media_type: 'text/plain' };
    const original = new File(['1'], 'quote.txt');
    const upload = vi.fn().mockResolvedValue(uploaded);
    const requests: SendAssistantMessageRequest[] = [];
    const store = storeWith(async cmd => {
      if (cmd.type === 'list_assistants') return contacts;
      if (cmd.type === 'get_assistant_chat') return page([]);
      if (cmd.type !== 'send_assistant_message') throw new Error(cmd.type);
      requests.push(cmd.payload);
      if (cmd.payload.parts.some(p => p.type !== 'text' && p.file_id === 'expired')) throw Object.assign(new Error('expired'), { code: 'attachment_unavailable' });
      return { payload: message(2, cmd.payload.idempotency_key) };
    }, upload);
    const chat = store.chat('A');
    chat.files = [{ key: 'draft', kind: 'image', before: '开头', file: original, result: { ...uploaded, file_id: 'expired' } }];
    chat.text = '结尾';
    chat.quote = message(1);
    store.send('A');
    await vi.waitFor(() => expect(chat.messages).toHaveLength(1));
    expect(chat.pending).toHaveLength(0);
    expect(upload).toHaveBeenCalledTimes(1);
    expect(upload.mock.calls[0][1]).toBe(original);
    const ordered = (file_id: string) => [{ type: 'text', text: '开头' }, { type: 'image', file_id }, { type: 'text', text: '结尾' }];
    expect(requests[0].parts).toEqual(ordered('expired'));
    expect(requests[1]).toEqual({ ...requests[0], parts: ordered('fresh') });
  });

  it('列表跳过配置异常的助理时保留其草稿，实际删除事件才清除聊天', async () => {
    let unavailable = false;
    const store = storeWith(async cmd => {
      if (cmd.type === 'list_assistants') {
        return unavailable ? { payload: { assistants: [{ assistant_id: 'B' }] } } : contacts;
      }
      if (unavailable) throw Object.assign(new Error('配置无法读取'), { code: 'storage_unavailable' });
      return page([message(1)]);
    });
    await store.list();
    store.select('A');
    const chat = store.chat('A');
    chat.text = 'existing draft';
    unavailable = true;
    await store.list();
    await vi.waitFor(() => expect(chat.error).toBe('配置无法读取'));
    expect(store.deleted).toBeNull();
    expect(store.chat('A').text).toBe('existing draft');
    expect(store.items.some(a => a.assistant_id === 'B')).toBe(true);
    store.observe({ type: 'assistant_deleted', assistant_id: 'A' });
    expect(store.deleted).toBe('A');
    expect(store.chats.has('A')).toBe(false);
  });

  it('A 的重发尚未返回时，B 已能更新历史并重发自己的消息', async () => {
    const store = storeWith(async () => { throw new Error('offline'); });
    for (const id of ['A', 'B']) {
      store.chat(id).text = 'same text';
      store.send(id);
    }
    await vi.waitFor(() => expect(store.chat('B').pending[0]?.error).toBe('offline'));
    store.connect(null);
    let release!: () => void;
    const slow = new Promise<void>(resolve => { release = resolve; });
    store.connect({
      command: async (cmd: RuntimeCommand) => {
        if (cmd.type === 'list_assistants') return contacts;
        if (cmd.type === 'get_assistant_chat') return page([message(1)]);
        if (cmd.type !== 'send_assistant_message') throw new Error(cmd.type);
        if (cmd.payload.assistant_id === 'A') await slow;
        return { payload: message(2, cmd.payload.idempotency_key) };
      },
    } as RuntimeClient);
    try {
      await vi.waitFor(() => expect(store.chat('B').messages.map(m => m.sequence)).toEqual([1, 2]));
      expect(store.chat('B').pending).toHaveLength(0);
      expect(store.chat('A').pending).toHaveLength(1);
    } finally { release(); }
    await vi.waitFor(() => expect(store.chat('A').pending).toHaveLength(0));
  });
});

describe('联系人往来不进入主人私聊', () => {
  it('带联系人的事件只推进接待计数，不刷新私聊、列表或正在输入', async () => {
    const reads: string[] = [];
    const store = storeWith(async cmd => {
      reads.push(cmd.type);
      if (cmd.type === 'list_assistants') return contacts;
      if (cmd.type === 'get_assistant_chat') return page([message(1)]);
      throw new Error(cmd.type);
    });
    const chat = store.chat('A');
    await store.refresh('A');
    reads.length = 0;
    store.observe({ type: 'assistant_typing', assistant_id: 'A', typing: true, contact_id: 'contact-1' });
    store.observe({ type: 'assistant_chat_changed', assistant_id: 'A', sequence: 9, contact_id: 'contact-1' });
    store.observe({ type: 'assistant_contacts_changed', assistant_id: 'A' });
    await Promise.resolve();
    expect(chat.typing).toBe(false);
    expect(reads).toEqual([]);
    expect(store.contact_revisions.A).toBe(2);
  });
});
