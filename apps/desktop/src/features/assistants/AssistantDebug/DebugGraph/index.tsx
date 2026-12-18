import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantListItem } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Icon } from '../../../../components/Icon';
import { Avatar } from '../../AssistantList';
import { platformName } from '../../AssistantInfoPanel/ChannelsSection/display';
import { planStatus, scheduledTime } from '../../../schedules/SchedulesPage/display';
import type { DebugDrawer, GraphViewport } from '../AssistantDebugStore';
import type { GraphEdge, GraphLayout, GraphNode } from '../graphLayout';
import { formatTime, receptionModeLabel, sessionStatus, workspaceStatus } from '../display';
import styles from './index.module.scss';

type DebugGraphProps = Readonly<{
  layout: GraphLayout;
  assistant: AssistantListItem;
  /** 助理列表，用于显示其他助理的名称与头像。 */
  assistants: readonly AssistantListItem[];
  show_archived: boolean;
  /** 画布视角；为空时按窗口适应，由图谱写回。 */
  viewport: GraphViewport | null;
  onViewport(viewport: GraphViewport): void;
  onShowArchived(show: boolean): void;
  onToggleWorkspace(key: string): void;
  onOpenDrawer(drawer: DebugDrawer): void;
  onOpenSession(session_id: string): void;
  onSelectAssistant(assistant_id: string): void;
  onOpenGroup(group_id: string): void;
}>;

type MeasuredEdge = GraphEdge & { d: string; x: number; y: number };

/** 同列绕行的连线向右伸出的控制点距离。 */
const SIDE_ROUTE_PX = 48;
const MIN_SCALE = 0.3;
const MAX_SCALE = 2;
/** 指针移动超过该距离才算拖动，否则仍是点击。 */
const DRAG_THRESHOLD_PX = 4;
/** 适应窗口时四周留白。 */
const FIT_MARGIN_PX = 24;

function clampScale(scale: number): number {
  return Math.min(MAX_SCALE, Math.max(MIN_SCALE, scale));
}

/** 以视口中的某一点为中心缩放，使该点下的内容保持不动。 */
export function zoomAt(viewport: GraphViewport, scale: number, px: number, py: number): GraphViewport {
  const next = clampScale(scale);
  const ratio = next / viewport.scale;
  return { scale: next, x: px - (px - viewport.x) * ratio, y: py - (py - viewport.y) * ratio };
}

/** 整张图放进视口，水平居中、靠上排布；不放大到超过 100%。 */
export function fitViewport(width: number, height: number, content_width: number, content_height: number): GraphViewport {
  const scale = clampScale(
    Math.min(1, (width - FIT_MARGIN_PX * 2) / content_width, (height - FIT_MARGIN_PX * 2) / content_height),
  );
  return { scale, x: (width - content_width * scale) / 2, y: FIT_MARGIN_PX };
}

/**
 * 按卡片实际位置绘制连线；卡片在上层遮住穿过的线。画布整体缩放，
 * 屏幕上的距离除以缩放比例换算回画布坐标。
 */
function measureEdges(content: HTMLElement, nodes: Map<string, HTMLElement>, edges: GraphEdge[], scale: number): MeasuredEdge[] {
  const origin = content.getBoundingClientRect();
  const measured: MeasuredEdge[] = [];
  for (const edge of edges) {
    const from = nodes.get(edge.from)?.getBoundingClientRect();
    const to = nodes.get(edge.to)?.getBoundingClientRect();
    if (!from || !to) continue;
    if (edge.route === 'vertical') {
      const x = (from.left + from.width / 2 - origin.left) / scale;
      const top = (from.bottom - origin.top) / scale;
      const bottom = (to.top - origin.top) / scale;
      measured.push({ ...edge, d: `M ${x} ${top} L ${x} ${bottom}`, x, y: (top + bottom) / 2 });
      continue;
    }
    if (edge.route === 'side') {
      const x = (from.right - origin.left) / scale;
      const top = (from.top + from.height / 2 - origin.top) / scale;
      const bottom = (to.top + to.height / 2 - origin.top) / scale;
      const out = x + SIDE_ROUTE_PX;
      // 标签靠近各自的分身，多条绕行线的标签不会叠在一起。
      measured.push({ ...edge, d: `M ${x} ${top} C ${out} ${top}, ${out} ${bottom}, ${x} ${bottom}`, x: out, y: (from.bottom - origin.top) / scale });
      continue;
    }
    const x1 = (from.right - origin.left) / scale;
    const y1 = (from.top + from.height / 2 - origin.top) / scale;
    const x2 = (to.left - origin.left) / scale;
    const y2 = (to.top + to.height / 2 - origin.top) / scale;
    const dx = Math.max(24, (x2 - x1) / 2);
    measured.push({
      ...edge,
      d: `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`,
      x: (x1 + x2) / 2,
      y: (y1 + y2) / 2,
    });
  }
  return measured;
}

export const DebugGraph = observer(function DebugGraph(props: DebugGraphProps) {
  const { layout, viewport, onViewport } = props;
  const viewport_ref = useRef<HTMLDivElement>(null);
  const content_ref = useRef<HTMLDivElement>(null);
  const nodes = useRef(new Map<string, HTMLElement>());
  const [edges, setEdges] = useState<MeasuredEdge[]>([]);
  const [size, setSize] = useState({ width: 0, height: 0 });
  // 事件处理读最新视角，不随每次缩放重新绑定监听。
  const current = useRef(viewport);
  current.current = viewport;
  const drag = useRef<{ id: number; x: number; y: number; origin: GraphViewport; moved: boolean } | null>(null);
  const suppress_click = useRef(false);

  const fit = () => {
    const frame = viewport_ref.current;
    const content = content_ref.current;
    if (!frame || !content) return;
    onViewport(fitViewport(frame.clientWidth, frame.clientHeight, content.offsetWidth, content.offsetHeight));
  };

  useLayoutEffect(() => {
    const content = content_ref.current;
    if (!content) return;
    const update = () => {
      setSize({ width: content.offsetWidth, height: content.offsetHeight });
      setEdges(measureEdges(content, nodes.current, layout.edges, current.current?.scale ?? 1));
    };
    update();
    if (!current.current) fit();
    const observer = new ResizeObserver(update);
    observer.observe(content);
    for (const node of nodes.current.values()) observer.observe(node);
    return () => observer.disconnect();
    // fit 只在首次没有视角时调用；视角经 ref 读取，只随布局重新测量。
  }, [layout]);

  // 滚轮缩放需要阻止页面滚动，React 的 onWheel 是被动监听，这里手动绑定。
  useEffect(() => {
    const frame = viewport_ref.current;
    if (!frame) return;
    const wheel = (event: WheelEvent) => {
      const view = current.current;
      if (!view) return;
      event.preventDefault();
      const rect = frame.getBoundingClientRect();
      // 触控板捏合以带 Ctrl 的滚轮事件到达，增量小，放大系数。
      const factor = Math.exp(-event.deltaY * (event.ctrlKey ? 0.01 : 0.0015));
      onViewport(zoomAt(view, view.scale * factor, event.clientX - rect.left, event.clientY - rect.top));
    };
    frame.addEventListener('wheel', wheel, { passive: false });
    return () => frame.removeEventListener('wheel', wheel);
  }, [onViewport]);

  const zoomBy = (factor: number) => {
    const frame = viewport_ref.current;
    if (!viewport || !frame) return;
    onViewport(zoomAt(viewport, viewport.scale * factor, frame.clientWidth / 2, frame.clientHeight / 2));
  };

  const register = (key: string) => (element: HTMLElement | null) => {
    if (element) nodes.current.set(key, element);
    else nodes.current.delete(key);
  };

  const transform = viewport
    ? `translate(${viewport.x}px, ${viewport.y}px) scale(${viewport.scale})`
    : undefined;

  const section = (title: string, nodes: GraphNode[], footer?: ReactNode) => (
    <section className={styles.section} aria-label={title}>
      <h3>{title}</h3>
      {nodes.map((node) => (
        <div key={node.key} ref={register(node.key)} className={styles.slot} data-nested={node.kind === 'work' || undefined}>
          <NodeCard node={node} {...props} />
        </div>
      ))}
      {footer}
      {nodes.length === 0 && <p className={styles.column_empty}>无</p>}
    </section>
  );

  return (
    <div
      ref={viewport_ref}
      className={styles.viewport}
      aria-label="关系图谱，滚轮缩放，拖动平移"
      role="group"
      onPointerDown={(event) => {
        if (event.button !== 0 || !viewport) return;
        drag.current = { id: event.pointerId, x: event.clientX, y: event.clientY, origin: viewport, moved: false };
      }}
      onPointerMove={(event) => {
        const state = drag.current;
        if (!state || state.id !== event.pointerId) return;
        const dx = event.clientX - state.x;
        const dy = event.clientY - state.y;
        if (!state.moved) {
          if (Math.hypot(dx, dy) < DRAG_THRESHOLD_PX) return;
          state.moved = true;
          // 确认是拖动后才捕获指针，否则卡片与标签的点击会被吞掉。
          event.currentTarget.setPointerCapture(event.pointerId);
          event.currentTarget.dataset.dragging = 'true';
        }
        onViewport({ ...state.origin, x: state.origin.x + dx, y: state.origin.y + dy });
      }}
      onPointerUp={(event) => {
        const state = drag.current;
        if (!state || state.id !== event.pointerId) return;
        suppress_click.current = state.moved;
        drag.current = null;
        delete event.currentTarget.dataset.dragging;
      }}
      onPointerCancel={(event) => {
        drag.current = null;
        delete event.currentTarget.dataset.dragging;
      }}
      onClickCapture={(event) => {
        // 拖动结束时指针下若是卡片，不能当作点击打开详情。
        if (!suppress_click.current) return;
        suppress_click.current = false;
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      <div
        className={styles.content}
        ref={content_ref}
        style={{ transform, visibility: viewport ? undefined : 'hidden' }}
      >
        <svg className={styles.edges} width={size.width} height={size.height} aria-hidden="true">
          {edges.map((edge) => (
            <path key={edge.key} d={edge.d} data-paused={edge.paused || undefined} />
          ))}
        </svg>
        <div className={styles.columns}>
          <div className={styles.column}>{section('其他助理 · 群 · 计划', layout.related)}</div>
          <div className={styles.column}>
            {layout.receptions.length > 0 && section('分身', layout.receptions)}
            {section('主控', layout.controller)}
          </div>
          <div className={styles.column}>
            {section(
              '工作会话',
              layout.work,
              layout.archived_work_count > 0 && (
                <button
                  type="button"
                  className={styles.archived_toggle}
                  onClick={() => props.onShowArchived(!props.show_archived)}
                >
                  {props.show_archived ? '收起已归档' : `显示已归档（${layout.archived_work_count}）`}
                </button>
              ),
            )}
          </div>
        </div>
        {edges
          .filter((edge) => edge.label)
          .map((edge) => (
            <EdgeLabel key={edge.key} edge={edge} onOpenDrawer={props.onOpenDrawer} />
          ))}
      </div>
      <div className={styles.controls} role="toolbar" aria-label="缩放" onPointerDown={(event) => event.stopPropagation()}>
        <Button size="small" variant="text" aria-label="缩小" title="缩小" onClick={() => zoomBy(1 / 1.2)}>
          −
        </Button>
        <span aria-live="polite" aria-label="当前比例">
          {Math.round((viewport?.scale ?? 1) * 100)}%
        </span>
        <Button size="small" variant="text" aria-label="放大" title="放大" onClick={() => zoomBy(1.2)}>
          +
        </Button>
        <Button size="small" variant="text" onClick={fit}>
          适应窗口
        </Button>
        <Button
          size="small"
          variant="text"
          onClick={() => {
            const frame = viewport_ref.current;
            if (viewport && frame) onViewport(zoomAt(viewport, 1, frame.clientWidth / 2, frame.clientHeight / 2));
          }}
        >
          100%
        </Button>
      </div>
    </div>
  );
});

function EdgeLabel({ edge, onOpenDrawer }: Readonly<{ edge: MeasuredEdge; onOpenDrawer(drawer: DebugDrawer): void }>) {
  const drawer = edge.drawer;
  const position = { '--edge-x': `${edge.x}px`, '--edge-y': `${edge.y}px` } as CSSProperties;
  const text = edge.paused ? `${edge.label} · 已暂停` : edge.label;
  if (!drawer)
    return (
      <span className={styles.edge_label} style={position}>
        {text}
      </span>
    );
  return (
    <button
      type="button"
      className={styles.edge_label}
      data-paused={edge.paused || undefined}
      style={position}
      title={edge.title}
      onClick={() => onOpenDrawer(drawer)}
    >
      {text}
    </button>
  );
}

function Card({
  kind,
  tone,
  title,
  lines,
  onOpen,
  icon,
  expanded,
}: Readonly<{
  kind: string;
  tone?: string;
  title: string;
  lines: ReactNode[];
  onOpen?: () => void;
  icon?: ReactNode;
  /** 可展开的卡片才有；点击切换而不是打开详情。 */
  expanded?: boolean;
}>) {
  const body = (
    <>
      <span className={styles.card_kind}>{kind}</span>
      <span className={styles.card_title}>
        {icon}
        <strong title={title}>{title}</strong>
        {expanded !== undefined && <Icon className={styles.card_chevron} name="chevron-down" size={14} />}
      </span>
      {lines.map((line, index) => (
        <span key={index} className={styles.card_line}>
          {line}
        </span>
      ))}
    </>
  );
  if (onOpen)
    return (
      <button type="button" className={styles.card} data-tone={tone} aria-expanded={expanded} onClick={onOpen}>
        {body}
      </button>
    );
  return (
    <div className={styles.card} data-tone={tone}>
      {body}
    </div>
  );
}

const NodeCard = observer(function NodeCard({
  node,
  assistant,
  assistants,
  onSelectAssistant,
  onOpenGroup,
  onToggleWorkspace,
  onOpenDrawer,
  onOpenSession,
}: Readonly<{ node: GraphNode }> & DebugGraphProps) {
  switch (node.kind) {
    case 'peer': {
      const peer = assistants.find((item) => item.assistant_id === node.peer.assistant_id);
      return (
        <Card
          kind="助理"
          title={peer?.name ?? '已删除的助理'}
          icon={peer && <Avatar item={peer} />}
          lines={[`最近 ${formatTime(node.peer.last_exchanged_at_ms)}`]}
          onOpen={peer ? () => onSelectAssistant(peer.assistant_id) : undefined}
        />
      );
    }
    case 'group':
      return (
        <Card
          kind="内置群"
          title={node.group.name}
          lines={[`${node.group.members.length} 位成员`]}
          onOpen={() => onOpenGroup(node.group.group_id)}
        />
      );
    case 'schedule':
      return (
        <Card
          kind="计划"
          title={node.schedule.settings.name}
          lines={[`${planStatus(node.schedule)} · 下次 ${scheduledTime(node.schedule)}`]}
          onOpen={() => onOpenDrawer({ kind: 'schedule', schedule_id: node.schedule.schedule_id })}
        />
      );
    case 'controller': {
      const status = sessionStatus(node.session);
      return (
        <Card
          kind="主控"
          tone={status.tone}
          title={assistant.name}
          icon={<Avatar item={assistant} />}
          lines={[status.text, `最近 ${formatTime(node.session.summary.updated_at_ms)}`]}
          onOpen={() => onOpenSession(node.session.summary.session_id)}
        />
      );
    }
    case 'reception': {
      const contact = node.contact;
      const group = contact.contact.group_reception != null;
      const status = node.session ? sessionStatus(node.session) : null;
      const lines: ReactNode[] = [
        `${platformName[contact.contact.platform]}${group ? '群' : ''} · ${receptionModeLabel[contact.reception_mode]}`,
        status ? status.text : '尚未建立分身会话',
      ];
      if (contact.pending_confirmation_count) lines.push(`待主人确认 ${contact.pending_confirmation_count}`);
      lines.push(`最近 ${formatTime(node.session?.summary.updated_at_ms ?? contact.contact.last_message_at_ms)}`);
      const session_id = node.session?.summary.session_id;
      return (
        <Card
          kind={group ? '外部群分身' : '分身'}
          tone={status?.tone ?? 'archived'}
          title={contact.contact.display_name}
          lines={lines}
          onOpen={session_id ? () => onOpenSession(session_id) : undefined}
        />
      );
    }
    case 'workspace': {
      const status = workspaceStatus(node);
      return (
        <Card
          kind={node.workspace_id ? `工作区${node.removed ? ' · 已移除' : ''}` : '未使用工作区'}
          tone={status.tone}
          title={node.label}
          lines={[status.text, `最近 ${formatTime(node.updated_at_ms)}`]}
          expanded={node.expanded}
          onOpen={() => onToggleWorkspace(node.key)}
        />
      );
    }
    case 'work': {
      const summary = node.session.summary;
      const status = sessionStatus(node.session);
      const lines: ReactNode[] = [status.text];
      if (summary.custom_agent) lines.push(`专业智能体：${summary.custom_agent.name}`);
      lines.push(`最近 ${formatTime(summary.updated_at_ms)}`);
      return (
        <Card
          kind="工作会话"
          tone={status.tone}
          title={summary.title || '未命名'}
          lines={lines}
          onOpen={() => onOpenSession(summary.session_id)}
        />
      );
    }
  }
});
