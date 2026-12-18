import type {
  AssistantChainPauseReason,
  AssistantDebugMatterStatus,
  AssistantDebugSession,
  AssistantReceptionMode,
} from '@ez-assistant/protocol';
import type { WorkspaceGroup } from './graphLayout';

export const receptionModeLabel: Record<AssistantReceptionMode, string> = {
  reply_only: '仅答复',
  delegate: '委托办理',
  self_service: '自行办理',
};

export const pauseReasonLabel: Record<AssistantChainPauseReason, string> = {
  assistants: '参与助理超限',
  round_trips: '往返次数超限',
  messages: '消息条数超限',
};

export const matterStatusLabel: Record<AssistantDebugMatterStatus, string> = {
  open: '进行中',
  waiting_owner: '等主人',
  done: '已完成',
  dropped: '已放弃',
};

export type SessionTone = 'running' | 'waiting' | 'idle' | 'archived';

/** 卡片上的一行状态：运行、排队、待答与待审批。 */
export function sessionStatus(session: AssistantDebugSession): { tone: SessionTone; text: string } {
  const summary = session.summary;
  const parts: string[] = [];
  if (summary.queued_input_count) parts.push(`排队 ${summary.queued_input_count}`);
  if (session.pending_question_count) parts.push(`待答 ${session.pending_question_count}`);
  if (summary.pending_approval_count) parts.push(`待审批 ${summary.pending_approval_count}`);
  if (summary.lifecycle !== 'active') return { tone: 'archived', text: ['已归档', ...parts].join(' · ') };
  if (summary.active_run_id) return { tone: 'running', text: ['运行中', ...parts].join(' · ') };
  if (parts.length) return { tone: 'waiting', text: parts.join(' · ') };
  return { tone: 'idle', text: '空闲' };
}

/** 工作区卡片的汇总：有运行中或等待处理的会话时突出显示。 */
export function workspaceStatus(group: WorkspaceGroup): { tone: SessionTone; text: string } {
  const parts: string[] = [];
  if (group.active_count) parts.push(`会话 ${group.active_count}`);
  if (group.archived_count) parts.push(`已归档 ${group.archived_count}`);
  if (group.running_count) parts.push(`运行中 ${group.running_count}`);
  if (group.question_count) parts.push(`待答 ${group.question_count}`);
  if (group.approval_count) parts.push(`待审批 ${group.approval_count}`);
  let tone: SessionTone = group.active_count ? 'idle' : 'archived';
  if (group.question_count || group.approval_count) tone = 'waiting';
  else if (group.running_count) tone = 'running';
  return { tone, text: parts.join(' · ') };
}

export function formatTime(ms: number | null | undefined): string {
  if (!ms) return '—';
  const date = new Date(ms);
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${date.getMonth() + 1}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}
