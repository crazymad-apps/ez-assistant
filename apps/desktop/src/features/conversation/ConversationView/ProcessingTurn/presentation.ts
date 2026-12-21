import type { AssistantMessageSnapshot, AssistantSegment, MessageCardSummary, RunStatus } from '@ez-assistant/protocol';
import type { LiveExecutionSegment, LiveRunProjection } from '../../../../stores/LiveExecutionStore';

/** 只组织显示顺序；可靠 message 身份用于引用/详情，step 身份用于流式提交前后连续展示。 */
export type TurnEntry = Readonly<{
  key: string;
  step: number;
}> &
  (
    | Readonly<{ message_id: string; segment: AssistantSegment; live: false }>
    | Readonly<{ message_id: null; segment: LiveExecutionSegment; live: true }>
  );

export function presentTurn(
  messages: readonly AssistantMessageSnapshot[],
  live: LiveRunProjection | null,
  status: RunStatus | null = live?.status ?? messages.at(-1)?.status ?? null,
) {
  const terminal = status !== null && !isRunActive(status);
  let entries: TurnEntry[] = messages.flatMap((message, message_index) =>
    message.segments.map((segment) => ({
      key: `${message.step ?? message.message_id}:${segment.type}:${segment.type === 'tool_group' ? segment.tools[0]?.call_id : segment.part_id}`,
      step: message.step ?? message_index + 1,
      message_id: message.message_id,
      segment,
      live: false as const,
    })),
  );
  // 终态快照与 SSE 可能在同一帧交接。当前 Run 的已提交 Step 优先，保留正式消息身份和片段顺序。
  const committed_steps = terminal ? new Set(messages.filter((message) => message.run_id === live?.run_id).map((message) => message.step)) : null;
  for (const step of live?.steps ?? []) {
    if (committed_steps?.has(step.step)) continue;
    for (const segment of step.segments) {
      entries.push({
        key: `${step.step}:${segment.type}:${segment.type === 'tool_group' ? segment.tools[0]?.call_id : segment.part_id}`,
        step: step.step,
        message_id: null,
        segment,
        live: true,
      });
    }
  }
  // 空正文和思考片段不参与布局，也不隔断相邻工具分组。
  entries = entries.filter(({ segment }) => segment.type === 'tool_group' || segment.text.trim().length > 0);
  // 活动轮次仍按最新 Step 判断，不能提前把中间说明当作最终回复。
  // 终态可能由问答/交付等工具结束，没有后继纯文本消息；保留最后一个有正文的消息，
  // 即使它自身带工具，或后续消息只有工具/reasoning，也不能把已交付正文全部折掉。
  const last = terminal
    ? [...entries].reverse().find((entry) => entry.segment.type === 'text' && entry.segment.text.trim().length > 0)
    : entries.at(-1);
  const same_message = (entry: TurnEntry) =>
    last && entry.live === last.live && (entry.live ? entry.step === last.step : entry.message_id === last.message_id);
  const last_has_tools = entries.some((entry) => same_message(entry) && entry.segment.type === 'tool_group');
  const is_reply = (entry: TurnEntry) => (terminal || !last_has_tools) && same_message(entry) && entry.segment.type === 'text';
  return { process: entries.filter((entry) => !is_reply(entry)), reply: entries.filter(is_reply) };
}

export function groupProcessEntries(entries: readonly TurnEntry[]): TurnEntry[][] {
  const groups: TurnEntry[][] = [];
  for (const entry of entries) {
    const previous = groups.at(-1);
    // 只有相邻同类 reasoning/工具合组；正文始终截断，不跨内容重排。
    if (
      entry.segment.type !== 'text' &&
      previous?.[0]?.segment.type === entry.segment.type &&
      (entry.segment.type === 'tool_group' ||
        (previous[0].step === entry.step &&
          previous[0].message_id === entry.message_id &&
          previous[0].live === entry.live))
    )
      previous.push(entry);
    else groups.push([entry]);
  }
  return groups;
}

export type TurnTimelineBlock =
  | Readonly<{ type: 'process'; key: string; entries: readonly TurnEntry[] }>
  | Readonly<{ type: 'card'; card: MessageCardSummary }>;

export type TurnCardLayout = Readonly<{
  /** 按真实执行顺序穿插排列的「处理过程段落」与「阶段内联卡片」。 */
  timeline: readonly TurnTimelineBlock[];
  /** 锚定在最终回复或未能匹配到具体中间步骤的兜底卡片。 */
  trailing_cards: readonly MessageCardSummary[];
}>;

/** 将本轮卡片锚定到触发它的工具调用或步骤下方，随上下文自然排列而非堆在最底部。 */
export function buildTurnTimeline(
  process: readonly TurnEntry[],
  cards: readonly MessageCardSummary[],
): TurnCardLayout {
  if (cards.length === 0) {
    return {
      timeline: process.length > 0 ? [{ type: 'process', key: process[0]!.key, entries: process }] : [],
      trailing_cards: [],
    };
  }
  const tool_call_index = new Map<string, number>();
  const message_last_index = new Map<string, number>();
  for (let index = 0; index < process.length; index += 1) {
    const entry = process[index]!;
    if (entry.message_id) {
      message_last_index.set(entry.message_id, index);
    }
    if (entry.segment.type === 'tool_group') {
      for (const tool of entry.segment.tools) {
        tool_call_index.set(tool.call_id, index);
      }
    }
  }
  const cards_after = new Map<number, MessageCardSummary[]>();
  const trailing_cards: MessageCardSummary[] = [];
  for (const card of cards) {
    let target_index: number | undefined;
    if (card.tool_call_id) {
      target_index = tool_call_index.get(card.tool_call_id);
    }
    if (target_index === undefined) {
      target_index = message_last_index.get(card.anchor_message_id);
    }
    if (target_index === undefined) {
      trailing_cards.push(card);
    } else {
      const bucket = cards_after.get(target_index);
      if (bucket) bucket.push(card);
      else cards_after.set(target_index, [card]);
    }
  }
  const timeline: TurnTimelineBlock[] = [];
  let chunk: TurnEntry[] = [];
  for (let index = 0; index < process.length; index += 1) {
    chunk.push(process[index]!);
    const attached = cards_after.get(index);
    if (attached && attached.length > 0) {
      timeline.push({ type: 'process', key: chunk[0]!.key, entries: chunk });
      chunk = [];
      for (const card of attached) {
        timeline.push({ type: 'card', card });
      }
    }
  }
  if (chunk.length > 0) {
    timeline.push({ type: 'process', key: chunk[0]!.key, entries: chunk });
  }
  return { timeline, trailing_cards };
}

export function isRunActive(status: LiveRunProjection['status'] | null | undefined): boolean {
  return status === 'accepted' || status === 'running' || status === 'cancelling';
}

export function formatElapsed(elapsed: number | null): string {
  if (elapsed === null) return '耗时不可用';
  const seconds = Math.floor(elapsed / 1000);
  if (seconds < 60) return `${seconds}秒`;
  const minutes = Math.floor(seconds / 60);
  return minutes < 60
    ? `${minutes}分${seconds % 60}秒`
    : `${Math.floor(minutes / 60)}时${minutes % 60}分${seconds % 60}秒`;
}
