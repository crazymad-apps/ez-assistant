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
  | ({ key: string; kind: 'workspace' } & WorkspaceGroup)
  | { key: string; kind: 'work'; session: AssistantDebugSession };

/** 同一归属（主控或一个分身）在同一工作区里的工作会话。 */
export type WorkspaceGroup = {
  /** 没有工作区的会话归入“临时工作”，此时为空。 */
  workspace_id: string | null;
  label: string;
  removed: boolean;
  expanded: boolean;
  active_count: number;
  archived_count: number;
  running_count: number;
  question_count: number;
  approval_count: number;
  updated_at_ms: number;
};

export type GraphEdge = {
  key: string;
  from: string;
  to: string;
  label?: string;
  title?: string;
  /** 点击连线标签打开的抽屉。 */
  drawer?: DebugDrawer;
  paused?: boolean;
  /** 上下相邻的卡片直接竖向相连；同列但隔着其他卡片时从右侧绕行。缺省为左右相连。 */
  route?: 'vertical' | 'side';
};

export type GraphLayout = {
  /** 左列：其他助理／内置群／计划。 */
  related: GraphNode[];
  /** 中列上方：分身。主控与分身的连线都向右进入工作区，分身放在上方才不会挡住主控的连线。 */
  receptions: GraphNode[];
  /** 中列下方：主控，至多一个。 */
  controller: GraphNode[];
  /** 右列：工作区，展开后其下为工作会话。 */
  work: GraphNode[];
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

/** 把一侧同一工作区的会话汇成卡片；展开时会话紧跟在卡片之后。 */
function buildWorkColumn(graph: AssistantDebugGraph, sessions: AssistantDebugSession[], expanded: ReadonlySet<string>) {
  // 旧 Host 不返回 workspaces。
  const workspaces = new Map((graph.workspaces ?? []).map((item) => [item.workspace_id, item]));
  // 按归属排序：与中列从上到下一致，分身在前、主控在后，使连线尽量不交叉。
  const owner_order = new Map(graph.contacts.map((contact, index) => [contact.contact.contact_id, index]));
  const groups = new Map<string, { contact_id: string | null; workspace_id: string | null; sessions: AssistantDebugSession[] }>();
  for (const session of sessions) {
    const contact_id = session.contact_id ?? null;
    const workspace_id = session.summary.workspace_id ?? null;
    const key = `workspace:${contact_id ?? ''}:${workspace_id ?? ''}`;
    const group = groups.get(key);
    if (group) group.sessions.push(session);
    else groups.set(key, { contact_id, workspace_id, sessions: [session] });
  }
  const sum = (items: AssistantDebugSession[], value: (item: AssistantDebugSession) => number | null | undefined) =>
    items.reduce((total, item) => total + (value(item) ?? 0), 0);
  const ordered = [...groups]
    .map(([key, group]) => {
      const active = group.sessions.filter((session) => session.summary.lifecycle === 'active');
      const workspace = group.workspace_id ? workspaces.get(group.workspace_id) : undefined;
      const node = {
        key,
        kind: 'workspace' as const,
        workspace_id: group.workspace_id,
        label: group.workspace_id ? workspace?.label ?? '未知工作区' : '临时工作',
        removed: workspace?.removed ?? false,
        expanded: expanded.has(key),
        active_count: active.length,
        archived_count: group.sessions.length - active.length,
        running_count: active.filter((session) => session.summary.active_run_id).length,
        question_count: sum(active, (session) => session.pending_question_count),
        approval_count: sum(active, (session) => session.summary.pending_approval_count),
        updated_at_ms: Math.max(...group.sessions.map((session) => session.summary.updated_at_ms ?? 0)),
      };
      return { ...group, node, owner: (group.contact_id ? owner_order.get(group.contact_id) : undefined) ?? graph.contacts.length };
    })
    .sort(
      (a, b) =>
        a.owner - b.owner ||
        Number(a.workspace_id === null) - Number(b.workspace_id === null) ||
        b.node.updated_at_ms - a.node.updated_at_ms,
    );
  const nodes: GraphNode[] = [];
  const edges: GraphEdge[] = [];
  for (const group of ordered) {
    nodes.push(group.node);
    edges.push({
      key: 'edge:' + group.node.key,
      from: group.contact_id ? contactKey(group.contact_id) : CONTROLLER_KEY,
      to: group.node.key,
    });
    if (!group.node.expanded) continue;
    group.sessions.sort((a, b) => (b.summary.updated_at_ms ?? 0) - (a.summary.updated_at_ms ?? 0));
    for (const session of group.sessions) nodes.push({ key: sessionKey(session), kind: 'work', session });
  }
  return { nodes, edges };
}

export function buildGraphLayout(
  graph: AssistantDebugGraph,
  show_archived: boolean,
  expanded: ReadonlySet<string>,
): GraphLayout {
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
  const work = buildWorkColumn(
    graph,
    all_work.filter((session) => show_archived || session.summary.lifecycle === 'active'),
    expanded,
  );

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
    for (const [index, contact] of graph.contacts.entries()) {
      const count = contact.unsummarized_matter_count;
      edges.push({
        key: 'edge:contact:' + contact.contact.contact_id,
        from: contactKey(contact.contact.contact_id),
        to: CONTROLLER_KEY,
        route: index === graph.contacts.length - 1 ? 'vertical' : 'side',
        label: count ? `事项 ${count}` : undefined,
        title: count ? '尚未汇总的登记事项；点击查看' : undefined,
        drawer: count ? { kind: 'matters', contact_id: contact.contact.contact_id } : undefined,
      });
    }
  }
  edges.push(...work.edges);
  return {
    related,
    receptions,
    controller: controller ? [{ key: CONTROLLER_KEY, kind: 'controller', session: controller }] : [],
    work: work.nodes,
    edges,
    archived_work_count,
  };
}
