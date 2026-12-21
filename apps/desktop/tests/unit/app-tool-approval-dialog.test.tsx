import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AppToolApprovalDialog } from '../../src/features/mcp-apps/AppToolApprovalDialog';
import type { AppToolPrompt } from '../../src/features/mcp-apps/appTools';

function createPrompt(scope: AppToolPrompt['approval']['scope'], decide = vi.fn().mockResolvedValue(undefined)): AppToolPrompt {
  return {
    approval: {
      approval_id: 'apr_1',
      app_title: 'Hibrush 工作台',
      scope,
      input: {
        value: {
          type: 'mcp',
          identity: {
            server_key: 'hibrush-studio',
            server_display_name: 'Hibrush 工作台',
            tool_name: 'browse_gallery',
          },
          arguments_json: '{"limit":6,"page":1}',
        },
        redacted: false,
        truncated: false,
      },
    },
    decide,
  };
}

describe('AppToolApprovalDialog', () => {
  afterEach(() => {
    cleanup();
  });

  it('supports allow_session and allow_always in session scope', async () => {
    const decide = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(<AppToolApprovalDialog prompt={createPrompt({ type: 'session', session_id: 's_1' }, decide)} />);

    const allowAll = screen.getByRole('button', { name: '本会话允许全部' });
    fireEvent.click(allowAll);

    await waitFor(() => expect(decide).toHaveBeenCalledWith('allow_session'));

    unmount();

    const decideAlways = vi.fn().mockResolvedValue(undefined);
    render(<AppToolApprovalDialog prompt={createPrompt({ type: 'session', session_id: 's_1' }, decideAlways)} />);
    fireEvent.click(screen.getByRole('button', { name: '始终允许' }));
    await waitFor(() => expect(decideAlways).toHaveBeenCalledWith('allow_always'));
  });

  it('supports allow_once and deny in draft scope', async () => {
    const decideOnce = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(<AppToolApprovalDialog prompt={createPrompt({ type: 'draft' }, decideOnce)} />);

    expect(screen.getByRole('button', { name: '当前草稿允许全部' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '允许本次' }));
    await waitFor(() => expect(decideOnce).toHaveBeenCalledWith('allow_once'));

    unmount();

    const decideDeny = vi.fn().mockResolvedValue(undefined);
    render(<AppToolApprovalDialog prompt={createPrompt({ type: 'draft' }, decideDeny)} />);
    fireEvent.click(screen.getByRole('button', { name: '拒绝' }));
    await waitFor(() => expect(decideDeny).toHaveBeenCalledWith('deny'));
  });
});
