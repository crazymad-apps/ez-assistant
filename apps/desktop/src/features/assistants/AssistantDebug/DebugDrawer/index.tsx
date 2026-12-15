import { observer } from 'mobx-react-lite';
import type { AssistantDebugGraph, AssistantListItem } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Icon } from '../../../../components/Icon';
import { executionStatus, reportTargetLabel, ruleLabel } from '../../../schedules/SchedulesPage/display';
import type { AssistantDebugStore } from '../AssistantDebugStore';
import { formatTime, matterStatusLabel, pauseReasonLabel } from '../display';
import styles from './index.module.scss';

type DebugDrawerProps = Readonly<{
  store: AssistantDebugStore;
  graph: AssistantDebugGraph;
  assistants: readonly AssistantListItem[];
}>;

/** 图谱右侧的只读抽屉：通信记录、登记事项或计划。 */
export const DebugDrawer = observer(function DebugDrawer({ store, graph, assistants }: DebugDrawerProps) {
  const drawer = store.drawer;
  if (!drawer) return null;
  let title = '';
  let body = null;
  if (drawer.kind === 'exchanges') {
    const peer = assistants.find((item) => item.assistant_id === drawer.peer_id);
    title = `与 ${peer?.name ?? '已删除的助理'} 的来往`;
    body = <Exchanges store={store} />;
  } else if (drawer.kind === 'matters') {
    const contact = graph.contacts.find((item) => item.contact.contact_id === drawer.contact_id);
    title = `${contact?.contact.display_name ?? '联系人'} 的未汇总事项`;
    body = <Matters graph={graph} contact_id={drawer.contact_id} />;
  } else {
    const schedule = graph.schedules.find((item) => item.schedule_id === drawer.schedule_id);
    title = schedule?.settings.name ?? '计划';
    body = <Schedule store={store} graph={graph} schedule_id={drawer.schedule_id} />;
  }
  return (
    <aside className={styles.drawer} aria-label={title}>
      <header className={styles.header}>
        <h2 title={title}>{title}</h2>
        <Button variant="text" iconOnly aria-label="关闭" title="关闭" onClick={() => store.closeDrawer()}>
          <Icon name="x" size={16} />
        </Button>
      </header>
      <div className={styles.body}>{body}</div>
    </aside>
  );
});

const Exchanges = observer(function Exchanges({ store }: Readonly<{ store: AssistantDebugStore }>) {
  const list = store.exchanges;
  return (
    <>
      {list.items.map((exchange) => {
        const kind = exchange.kind === 'request' ? '请求' : '答复';
        // 送达会话恒为收件方主控；为空说明收件助理已删除。
        const target = exchange.target_session_id;
        let delivered = '收件助理已删除';
        if (target) delivered = exchange.outgoing ? '已送达对方主控' : '已送达主控';
        return (
          <article key={exchange.message_id} className={styles.item}>
            <div className={styles.item_meta}>
              <span data-direction={exchange.outgoing ? 'out' : 'in'}>{exchange.outgoing ? `发出${kind}` : `收到${kind}`}</span>
              <time>{formatTime(exchange.created_at_ms)}</time>
            </div>
            <p className={styles.item_text}>{exchange.summary}</p>
            <div className={styles.item_meta}>
              <span title={exchange.chain_id}>链 {exchange.chain_id.slice(-6)}</span>
              {exchange.chain_paused && (
                <span className={styles.warning}>已暂停：{pauseReasonLabel[exchange.chain_paused]}</span>
              )}
              <span>{delivered}</span>
            </div>
            {target && (
              <Button
                size="small"
                variant="text"
                title={exchange.target_message_id ? '打开送达会话并定位到这条' : '旧记录或仍在排队，只能打开送达会话'}
                onClick={() => store.openSession(target, exchange.target_message_id)}
              >
                {exchange.target_message_id ? '查看全文' : '打开送达会话'}
              </Button>
            )}
          </article>
        );
      })}
      <ListFooter
        loading={list.loading}
        error={list.error}
        empty={list.items.length === 0}
        empty_text="还没有来往记录"
        more={list.next_cursor !== null}
        onMore={() => void store.loadExchanges()}
      />
    </>
  );
});

function Matters({ graph, contact_id }: Readonly<{ graph: AssistantDebugGraph; contact_id: string }>) {
  const matters = graph.matters.filter(
    (matter) => matter.requester_contact_id === contact_id || matter.place_contact_id === contact_id,
  );
  if (matters.length === 0) return <p className={styles.empty}>没有尚未汇总的事项</p>;
  return (
    <>
      {matters.map((matter) => (
        <article key={matter.matter_id} className={styles.item}>
          <div className={styles.item_meta}>
            <span>{matterStatusLabel[matter.status]}</span>
            <time>{formatTime(matter.updated_at_ms)}</time>
          </div>
          <p className={styles.item_text}>{matter.summary}</p>
          {matter.progress && <p className={styles.item_detail}>进展：{matter.progress}</p>}
          {matter.promises && <p className={styles.item_detail}>承诺：{matter.promises}</p>}
        </article>
      ))}
    </>
  );
}

const Schedule = observer(function Schedule({
  store,
  graph,
  schedule_id,
}: Readonly<{ store: AssistantDebugStore; graph: AssistantDebugGraph; schedule_id: string }>) {
  const schedule = graph.schedules.find((item) => item.schedule_id === schedule_id);
  const list = store.executions;
  if (!schedule) return <p className={styles.empty}>计划已删除</p>;
  const action = schedule.settings.action;
  return (
    <>
      <dl className={styles.facts}>
        <div>
          <dt>规则</dt>
          <dd>{ruleLabel(schedule.settings.rule)}</dd>
        </div>
        <div>
          <dt>汇报</dt>
          <dd>{reportTargetLabel(schedule.settings.report_target)}</dd>
        </div>
        <div>
          <dt>动作</dt>
          <dd>{action.type === 'agent' ? '智能体执行' : '脚本'}</dd>
        </div>
      </dl>
      <p className={styles.item_text}>{action.type === 'agent' ? action.instructions : action.command}</p>
      <h3 className={styles.section_title}>最近执行</h3>
      {list.items.map((execution) => (
        <article key={execution.execution_id} className={styles.item}>
          <div className={styles.item_meta}>
            <span>{executionStatus[execution.status]}</span>
            <time>{formatTime(execution.accepted_at_ms)}</time>
          </div>
        </article>
      ))}
      <ListFooter
        loading={list.loading}
        error={list.error}
        empty={list.items.length === 0}
        empty_text="还没有执行记录"
        more={false}
        onMore={() => {}}
      />
    </>
  );
});

function ListFooter(
  props: Readonly<{ loading: boolean; error: string; empty: boolean; empty_text: string; more: boolean; onMore(): void }>,
) {
  if (props.loading) return <p className={styles.empty} role="status">正在读取…</p>;
  if (props.error)
    return (
      <p className={styles.error} role="alert">
        {props.error} <Button size="small" onClick={props.onMore}>重试</Button>
      </p>
    );
  if (props.empty) return <p className={styles.empty}>{props.empty_text}</p>;
  if (props.more)
    return (
      <Button size="small" onClick={props.onMore}>
        加载更早的记录
      </Button>
    );
  return null;
}
