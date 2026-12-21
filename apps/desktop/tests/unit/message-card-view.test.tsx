import { act, cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ConversationOwner, MessageCardSummary } from '@ez-assistant/protocol';
import { MessageCardView } from '../../src/features/message-cards/MessageCardView';

const { command, root, mcp_view_props } = vi.hoisted(() => {
  const command = vi.fn();
  const mcp_view_props: Array<{ initial_height?: number; on_height_change?: (height: number) => void }> = [];
  return {
    command,
    mcp_view_props,
    root: {
      runtime_client: {
        address: 'http://127.0.0.1:7322',
        ui_client_instance_id: 'client-1',
        command,
      },
      projection: {
        card_sources_changed: 0,
        is_stale: false,
      },
      local_files: { desktop: true },
      resource_workspace: {
        groups: new Map(),
      },
    },
  };
});

vi.mock('../../src/stores/RootStoreContext', () => ({
  useRootStore: () => root,
}));

vi.mock('../../src/features/mcp-apps/useAppLinks', () => ({
  useAppLinks: () => undefined,
}));

vi.mock('../../src/features/mcp-apps', () => ({
  McpAppView: (props: { initial_height?: number; on_height_change?: (height: number) => void }) => {
    mcp_view_props.push({ initial_height: props.initial_height, on_height_change: props.on_height_change });
    return (
      <div data-testid="mock-mcp-app">
        <iframe title="应用界面" />
      </div>
    );
  },
}));

const owner: ConversationOwner = { type: 'main_session', session_id: 'session-1' };

function makeCard(awaiting_interaction: boolean): MessageCardSummary {
  return {
    card_id: 'card-1',
    owner,
    run_id: 'run-1',
    message_id: 'msg-1',
    title: '扫码登录',
    source: { type: 'plugin', name: 'whatsapp' },
    snapshot_revision: 0,
    awaiting_interaction,
    inherited: false,
    created_at_ms: 1,
    updated_at_ms: 1,
  } as unknown as MessageCardSummary;
}

function mockMountResult(awaiting_interaction: boolean) {
  return {
    payload: {
      instance_id: 'inst-1',
      card: makeCard(awaiting_interaction),
      capabilities: [],
      resource: { uri: 'ui://card', mimeType: 'text/html', html: '<div>ok</div>' },
      tool_result: { content: [{ type: 'text', text: 'ok' }] },
      arguments: {},
      snapshot: null,
      writable_snapshot_schema: null,
    },
  };
}

let observe_callback: ((entries: Array<{ isIntersecting: boolean }>) => void) | null = null;

function installIntersectionObserver() {
  observe_callback = null;
  vi.stubGlobal(
    'IntersectionObserver',
    class {
      constructor(callback: (entries: Array<{ isIntersecting: boolean }>) => void) {
        observe_callback = callback;
      }
      observe() {}
      disconnect() {}
    },
  );
}

afterEach(() => {
  cleanup();
  command.mockReset();
  mcp_view_props.length = 0;
  observe_callback = null;
  vi.unstubAllGlobals();
});

describe('MessageCardView scroll stability', () => {
  it('preserves measured iframe height as an offscreen placeholder and restores initial_height on return', async () => {
    installIntersectionObserver();
    command.mockImplementation(async (cmd: { type: string }) => {
      if (cmd.type === 'mount_message_card') return mockMountResult(false);
      return { payload: {} };
    });

    const { container } = render(<MessageCardView card={makeCard(false)} owner={owner} />);
    act(() => {
      observe_callback?.([{ isIntersecting: true }]);
    });

    const iframe = await screen.findByTitle('应用界面');
    Object.defineProperty(iframe, 'offsetHeight', { configurable: true, value: 440 });

    act(() => {
      observe_callback?.([{ isIntersecting: false }]);
    });

    await waitFor(() => {
      expect(screen.queryByTitle('应用界面')).toBeNull();
    });
    const placeholder = container.querySelector<HTMLElement>('div[aria-hidden="true"]');
    expect(placeholder).not.toBeNull();
    expect(placeholder?.style.height).toBe('440px');

    act(() => {
      observe_callback?.([{ isIntersecting: true }]);
    });

    await screen.findByTitle('应用界面');
    expect(mcp_view_props.at(-1)?.initial_height).toBe(440);
  });

  it('keeps an awaiting_interaction HITL card mounted when scrolled outside the viewport margin', async () => {
    installIntersectionObserver();
    command.mockImplementation(async (cmd: { type: string }) => {
      if (cmd.type === 'mount_message_card') return mockMountResult(true);
      return { payload: {} };
    });

    render(<MessageCardView card={makeCard(true)} owner={owner} />);
    await screen.findByTitle('应用界面');

    act(() => {
      observe_callback?.([{ isIntersecting: false }]);
    });

    expect(screen.getByTitle('应用界面')).toBeVisible();
    expect(command).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: 'release_message_card' }),
    );
  });

  it('caches settled card height across zero-height offscreen reads and component remounts', async () => {
    installIntersectionObserver();
    const card = { ...makeCard(false), card_id: 'card-cached' };
    command.mockImplementation(async (cmd: { type: string }) => {
      if (cmd.type === 'mount_message_card') {
        return { payload: { ...mockMountResult(false).payload, card } };
      }
      return { payload: {} };
    });

    const first = render(<MessageCardView card={card} owner={owner} />);
    act(() => {
      observe_callback?.([{ isIntersecting: true }]);
    });
    const iframe = await screen.findByTitle('应用界面');
    act(() => {
      mcp_view_props.at(-1)?.on_height_change?.(520);
    });
    // 模拟离屏时 WKWebView 返回 offsetHeight = 0，仍必须保留已上报的 520px。
    Object.defineProperty(iframe, 'offsetHeight', { configurable: true, value: 0 });
    act(() => {
      observe_callback?.([{ isIntersecting: false }]);
    });
    await waitFor(() => {
      expect(screen.queryByTitle('应用界面')).toBeNull();
    });
    expect(first.container.querySelector<HTMLElement>('div[aria-hidden="true"]')?.style.height).toBe('520px');

    // 重新挂载整个组件时，未进入视口前即带 520px 占位，避免首次展开突变。
    first.unmount();
    const second = render(<MessageCardView card={card} owner={owner} />);
    expect(second.container.querySelector<HTMLElement>('div[aria-hidden="true"]')?.style.height).toBe('520px');
  });

  it('maintains exact reserved height during offscreen-to-loading transition without a zero-height frame', async () => {
    installIntersectionObserver();
    const card = { ...makeCard(false), card_id: 'card-transition' };
    let resolve_mount: ((value: unknown) => void) | null = null;
    command.mockImplementation((cmd: { type: string }) => {
      if (cmd.type === 'mount_message_card') {
        return new Promise((resolve) => {
          resolve_mount = resolve;
        });
      }
      return Promise.resolve({ payload: {} });
    });

    const { container } = render(<MessageCardView card={card} owner={owner} />);
    act(() => {
      observe_callback?.([{ isIntersecting: true }]);
    });
    await act(async () => {
      resolve_mount?.({ payload: { ...mockMountResult(false).payload, card } });
    });
    const iframe = await screen.findByTitle('应用界面');
    Object.defineProperty(iframe, 'offsetHeight', { configurable: true, value: 480 });

    act(() => {
      observe_callback?.([{ isIntersecting: false }]);
    });
    await waitFor(() => {
      expect(screen.queryByTitle('应用界面')).toBeNull();
    });
    expect(container.querySelector<HTMLElement>('div[aria-hidden="true"]')?.style.height).toBe('480px');

    // 重新进入观察区后处于异步加载中：加载提示必须精确维持 480px 高度，避免塌陷再弹开。
    resolve_mount = null;
    act(() => {
      observe_callback?.([{ isIntersecting: true }]);
    });
    const loading = await screen.findByRole('status');
    expect(loading.style.height).toBe('480px');
    expect(loading.style.minHeight).toBe('480px');

    await act(async () => {
      resolve_mount?.({ payload: { ...mockMountResult(false).payload, card } });
    });
    await screen.findByTitle('应用界面');
    expect(mcp_view_props.at(-1)?.initial_height).toBe(480);
  });
});
