import { describe, expect, it, vi } from 'vitest';
import {
  APP_SEND_COOLDOWN_MS,
  APP_SEND_DUPLICATE_WINDOW_MS,
  AppLinkEndpoint,
  canSendMessageCapability,
  type AppSendMessageResult,
} from '../../src/features/mcp-apps/appLinks';
import { AppWindowTransport } from '../../src/features/mcp-apps/windowTransport';

describe('MCP Apps one-click send-message & debounce', () => {
  it('authorizes send-message for both send-message and legacy set-composer-draft capabilities', () => {
    expect(canSendMessageCapability(['send-message'])).toBe(true);
    expect(canSendMessageCapability(['set-composer-draft'])).toBe(true);
    expect(canSendMessageCapability(['open-app', 'post-message'])).toBe(false);
    expect(canSendMessageCapability([])).toBe(false);
  });

  it('debounces in-flight, rapid cooldown clicks, and duplicate text, and resets after failure', async () => {
    let clock = 10_000;
    let resolve_first: ((result: AppSendMessageResult) => void) | null = null;
    const send = vi.fn(
      () =>
        new Promise<AppSendMessageResult>((resolve) => {
          resolve_first = resolve;
        }),
    );

    const endpoint = new AppLinkEndpoint(
      ['send-message'],
      vi.fn(),
      vi.fn(),
      () => true,
      send,
      () => clock,
    );
    endpoint.connect(async () => undefined);

    // 1. 首次点击触发发送（进行中）
    const first_promise = endpoint.request('ez-assistant/send-message', { text: '帮我生成 3 版方案' });
    // 2. 进行中再次双击 -> 直接防抖返回 in_flight，不重复触发 send
    const second = await endpoint.request('ez-assistant/send-message', { text: '帮我生成 3 版方案' });
    expect(second).toEqual({ sent: false, debounced: true, reason: 'in_flight' });
    expect(send).toHaveBeenCalledTimes(1);

    resolve_first!({ sent: true, queued: false });
    expect(await first_promise).toEqual({ sent: true, queued: false });

    // 3. 冷却期内（< 800ms）换内容再点 -> 防抖返回 cooldown
    clock += APP_SEND_COOLDOWN_MS - 100;
    const third = await endpoint.request('ez-assistant/send-message', { text: '另一条完全不同的消息' });
    expect(third).toEqual({ sent: false, debounced: true, reason: 'cooldown' });
    expect(send).toHaveBeenCalledTimes(1);

    // 4. 超过冷却期但在重复内容窗口内（< 2000ms）发送完全相同文案 -> 防抖返回 duplicate
    clock += 400; // total 1100ms since first
    const fourth = await endpoint.request('ez-assistant/send-message', { text: '  帮我生成 3 版方案  ' });
    expect(fourth).toEqual({ sent: false, debounced: true, reason: 'duplicate' });
    expect(send).toHaveBeenCalledTimes(1);

    // 5. 超过冷却期发送不同文案 -> 正常发送
    const send2 = vi.fn(async () => ({ sent: true, queued: true }));
    send.mockImplementationOnce(send2);
    const fifth = await endpoint.request('ez-assistant/send-message', { text: '换一个新的分析指令' });
    expect(fifth).toEqual({ sent: true, queued: true });
    expect(send).toHaveBeenCalledTimes(2);

    // 6. 超过重复窗口后再次发送同一文案，若本次失败，则立即清防抖允许重试
    clock += APP_SEND_DUPLICATE_WINDOW_MS + 100;
    send.mockRejectedValueOnce(new Error('网络中断'));
    await expect(
      endpoint.request('ez-assistant/send-message', { text: '换一个新的分析指令' }),
    ).rejects.toThrow('网络中断');

    // 失败后 10ms 立即重试不受 cooldown 拦截
    clock += 10;
    send.mockResolvedValueOnce({ sent: true, queued: false });
    const retry = await endpoint.request('ez-assistant/send-message', { text: '换一个新的分析指令' });
    expect(retry).toEqual({ sent: true, queued: false });
    expect(send).toHaveBeenCalledTimes(4);

    endpoint.retire();
  });

  it('tracks sandbox user gesture channel for ez-assistant/send-message and ui/message', async () => {
    const sent: unknown[] = [];
    const fake_window = {
      postMessage: (msg: unknown) => {
        sent.push(msg);
      },
    } as unknown as Window;

    const requests: Array<{ id: string | number; method: string }> = [];
    const transport = new AppWindowTransport(fake_window, 'null', vi.fn(), true);
    transport.onrequest = (req) => {
      requests.push({ id: req.id, method: req.method });
      return true;
    };
    await transport.start();

    // 发送 sandbox-resource-ready 获取内部 gesture channel
    await transport.send({
      jsonrpc: '2.0',
      method: 'ui/notifications/sandbox-resource-ready',
      params: { html: '<p>hi</p>' },
    } as never);
    const ready_msg = sent[0] as { params?: { ez_assistant_gesture_channel?: string } };
    const channel = ready_msg.params?.ez_assistant_gesture_channel;
    expect(typeof channel).toBe('string');

    // 带真实手势的 ez-assistant/send-message -> consumeRequestGesture 为 true
    window.dispatchEvent(
      new MessageEvent('message', {
        source: fake_window,
        origin: 'null',
        data: {
          jsonrpc: '2.0',
          id: 'req-1',
          method: 'ez-assistant/send-message',
          params: { text: '立刻处理' },
          ez_assistant_gesture: channel,
        },
      }),
    );
    expect(transport.consumeRequestGesture('req-1')).toBe(true);
    // 消费一次后失效，不能重放
    expect(transport.consumeRequestGesture('req-1')).toBe(false);

    // 不带手势的 ui/message -> consumeRequestGesture 为 false
    window.dispatchEvent(
      new MessageEvent('message', {
        source: fake_window,
        origin: 'null',
        data: {
          jsonrpc: '2.0',
          id: 'req-2',
          method: 'ui/message',
          params: { role: 'user', content: [{ type: 'text', text: '后台偷发' }] },
        },
      }),
    );
    expect(transport.consumeRequestGesture('req-2')).toBe(false);

    // 带真实手势的 ui/message -> consumeRequestGesture 为 true
    window.dispatchEvent(
      new MessageEvent('message', {
        source: fake_window,
        origin: 'null',
        data: {
          jsonrpc: '2.0',
          id: 'req-3',
          method: 'ui/message',
          params: { role: 'user', content: [{ type: 'text', text: '标准协议一键发送' }] },
          ez_assistant_gesture: channel,
        },
      }),
    );
    expect(transport.consumeRequestGesture('req-3')).toBe(true);

    await transport.close();
  });
});
