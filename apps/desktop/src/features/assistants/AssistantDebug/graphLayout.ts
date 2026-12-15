import type {
  AssistantDebugContact,
  AssistantDebugGraph,
  AssistantDebugPeer,
  AssistantDebugSession,
  AssistantGroupSnapshot,
  ScheduleSnapshot,
} from '@ez-assistant/protocol';
import type { DebugDrawer } from './AssistantDebugStore';

/** 图谱节点；`key` 在一张图内唯一，也是连线端点。 */
export type GraphNode =
  | { key: string; kind: 'peer'; peer: AssistantDebugPeer }
  | { key: string; kind: 'group'; group: AssistantGroupSnapshot }
  | { key: string; kind: 'schedule'; schedule: ScheduleSnapshot }
  | { key: string; kind: 'controller'; session: AssistantDebugSession }
  | { key: string; kind: 'reception'; contact: AssistantDebugContact; session: AssistantDebugSession | null }
  | { key: string; kind: 'work'; session: AssistantDebugSession };

export type GraphEdge = {
  key: string;
  from: string;
  to: string;
  label?: string;
  title?: string;
  /** 点击连线标签打开的抽屉。 */
  drawer?: DebugDrawer;
  paused?: boolean;
};

export type GraphLayout = {
  /** 固定四列：其他助理／内置群／计划 → 主控 → 分身 → 工作会话。 */
  columns: [GraphNode[], GraphNode[], GraphNode[], GraphNode[]];
  edges: GraphEdge[];
  archived_work_count: number;
};

const CONTROLLER_KEY = 'controller';

function sessionKey(session: AssistantDebugSession) {
  return 'session:' + session.summary.session_id;
}

function contactKey(contact_id: string) {
  return 'contact:' + contact_id;
}

/** 同一侧可能同时有活动和归档的主控／分身会话；卡片取活动的那一个。 */
function preferActive(sessions: AssistantDebugSession[]) {
  return sessions.find((session) => session.summary.lifecycle === 'active') ?? sessions[0] ?? null;
}

export function buildGraphLayout(graph: AssistantDebugGraph, show_archived: boolean): GraphLayout {
  const controller = preferActive(graph.sessions.filter((session) => session.kind === 'controller'));
  const related: GraphNode[] = [
    ...graph.peers.map((peer): GraphNode => ({ key: 'peer:' + peer.assistant_id, kind: 'peer', peer })),
    ...graph.groups.map((group): GraphNode => ({ key: 'group:' + group.group_id, kind: 'group', group })),
    ...graph.schedules.map((schedule): GraphNode => ({
      key: 'schedule:' + schedule.schedule_id,
      kind: 'schedule',
      schedule,
    })),
  ];
  const receptions = graph.contacts.map((contact): GraphNode => ({
    key: contactKey(contact.contact.contact_id),
    kind: 'reception',
    contact,
    session: preferActive(
      graph.sessions.filter(
        (session) => session.kind === 'reception' && session.contact_id === contact.contact.contact_id,
      ),
    ),
  }));
  const all_work = graph.sessions.filter((session) => session.kind === 'work');
  const archived_work_count = all_work.filter((session) => session.summary.lifecycle !== 'active').length;
  // 按归属排序：主人一侧在前，其后按联系人顺序，使连线尽量不交叉。
  const owner_order = new Map(graph.contacts.map((contact, index) => [contact.contact.contact_id, index + 1]));
  const work = all_work
    .filter((session) => show_archived || session.summary.lifecycle === 'active')
    .sort(
      (a, b) =>
        (a.contact_id ? owner_order.get(a.contact_id) ?? 0 : 0) -
          (b.contact_id ? owner_order.get(b.contact_id) ?? 0 : 0) ||
        (b.summary.updated_at_ms ?? 0) - (a.summary.updated_at_ms ?? 0),
    )
    .map((session): GraphNode => ({ key: sessionKey(session), kind: 'work', session }));

  const edges: GraphEdge[] = [];
  if (controller) {
    for (const peer of graph.peers) {
      edges.push({
        key: 'edge:peer:' + peer.assistant_id,
        from: 'peer:' + peer.assistant_id,
        to: CONTROLLER_KEY,
        label: `请求 ${peer.requests_sent}/${peer.requests_received} · 答复 ${peer.replies_sent}/${peer.replies_received}`,
        title: '发出/收到；点击查看来往记录',
        drawer: { kind: 'exchanges', peer_id: peer.assistant_id },
        paused: peer.paused_chain_count > 0,
      });
    }
    for (const group of graph.groups) {
      edges.push({ key: 'edge:group:' + group.group_id, from: 'group:' + group.group_id, to: CONTROLLER_KEY });
    }
    for (const schedule of graph.schedules) {
      edges.push({
        key: 'edge:schedule:' + schedule.schedule_id,
        from: 'schedule:' + schedule.schedule_id,
        to: CONTROLLER_KEY,
      });
    }
    for (const contact of graph.contacts) {
      const count = contact.unsummarized_matter_count;
      edges.push({
        key: 'edge:contact:' + contact.contact.contact_id,
        from: CONTROLLER_KEY,
        to: contactKey(contact.contact.contact_id),
        label: count ? `事项 ${count}` : undefined,
        title: count ? '尚未汇总的登记事项；点击查看' : undefined,
        drawer: count ? { kind: 'matters', contact_id: contact.contact.contact_id } : undefined,
      });
    }
  }
  for (const node of work) {
    if (node.kind !== 'work') continue;
    const owner = node.session.contact_id ? contactKey(node.session.contact_id) : CONTROLLER_KEY;
    edges.push({ key: 'edge:' + node.key, from: owner, to: node.key });
  }
  return {
    columns: [
      related,
      controller ? [{ key: CONTROLLER_KEY, kind: 'controller', session: controller }] : [],
      receptions,
      work,
    ],
    edges,
    archived_work_count,
  };
}
