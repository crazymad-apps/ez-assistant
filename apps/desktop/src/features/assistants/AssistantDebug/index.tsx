import { useCallback, useEffect, useMemo } from 'react';
import { observer } from 'mobx-react-lite';
import { Button } from '../../../components/Button';
import { ConnectionNotice } from '../../../components/ConnectionNotice';
import { Icon } from '../../../components/Icon';
import { useRootStore } from '../../../stores/RootStoreContext';
import { SessionNavigation } from '../../sessions/SessionNavigation';
import { DebugDrawer } from './DebugDrawer';
import { DebugGraph } from './DebugGraph';
import { DebugSession } from './DebugSession';
import type { GraphViewport } from './AssistantDebugStore';
import { buildGraphLayout } from './graphLayout';
import styles from './index.module.scss';

/** v0.37.1 助理调试页：以选中助理为中心的关系图谱，开发者开关打开时才有入口。 */
export const AssistantDebugView = observer(function AssistantDebugView() {
  const root = useRootStore();
  const assistants = root.assistants;
  const debug = assistants.debug;
  const item = assistants.active;
  const online = root.local_connection.state === 'connected';
  const graph = debug.graph && debug.graph.assistant_id === item?.assistant_id ? debug.graph : null;
  const show_archived = debug.show_archived;
  const expanded = debug.expanded_workspaces;
  const setViewport = useCallback((viewport: GraphViewport) => debug.setViewport(viewport), [debug]);
  const layout = useMemo(
    () => (graph ? buildGraphLayout(graph, show_archived, expanded) : null),
    [graph, show_archived, expanded],
  );

  useEffect(() => {
    if (item && debug.assistant_id !== item.assistant_id) debug.open(item.assistant_id);
  }, [debug, item]);

  let body;
  if (!item) body = <p className={styles.state}>助理不存在或已删除。</p>;
  else if (debug.detail)
    body = (
      <DebugSession
        store={debug.detail}
        graph={graph}
        onBack={() => debug.closeSession()}
        onOpenSession={(session_id) => debug.openSession(session_id)}
      />
    );
  else if (layout && graph)
    body = (
      <div className={styles.workspace}>
        <DebugGraph
          layout={layout}
          assistant={item}
          assistants={assistants.items}
          show_archived={show_archived}
          viewport={debug.viewport}
          onViewport={setViewport}
          onShowArchived={(show) => debug.setShowArchived(show)}
          onToggleWorkspace={(key) => debug.toggleWorkspace(key)}
          onOpenDrawer={(drawer) => debug.openDrawer(drawer)}
          onOpenSession={(session_id) => debug.openSession(session_id)}
          onSelectAssistant={(id) => assistants.select(id)}
          onOpenGroup={(id) => assistants.selectGroup(id)}
        />
        <DebugDrawer store={debug} graph={graph} assistants={assistants.items} />
      </div>
    );
  else if (debug.error)
    body = (
      <div className={styles.state}>
        <p role="alert">{debug.error}</p>
        <Button onClick={() => void debug.refresh()}>重试</Button>
      </div>
    );
  else
    body = (
      <p className={styles.state} role="status">
        正在读取图谱…
      </p>
    );

  return (
    <section className={styles.view} aria-label="助理调试">
      <header className={styles.header} data-tauri-drag-region="deep">
        {!root.navigation.effective_left_sidebar_open && (
          <SessionNavigation assistant_mode sidebar_open={false} on_toggle={() => root.toggleLeftSidebar()} />
        )}
        <h1 title={item?.name}>调试 · {item?.name ?? '助理'}</h1>
        {graph && debug.error && (
          <small role="alert" title={debug.error}>
            刷新失败
          </small>
        )}
        <div className={styles.spacer} />
        <Button
          variant="text"
          iconOnly
          aria-label="刷新"
          title="刷新"
          disabled={!online || debug.loading}
          onClick={() => void debug.refresh()}
        >
          <Icon name="refresh" size={16} />
        </Button>
        <Button variant="text" onClick={() => assistants.closeDebug()}>
          返回私聊
        </Button>
        {item && (
          <Button
            aria-label={assistants.panel_open ? '收起助理信息' : '展开助理信息'}
            title={assistants.panel_open ? '收起助理信息' : '展开助理信息'}
            aria-pressed={assistants.panel_open}
            variant="text"
            iconOnly
            data-assistant-panel-toggle
            onClick={() => assistants.setPanelOpen(!assistants.panel_open)}
          >
            <Icon name="sidebar-right" size={16} />
          </Button>
        )}
      </header>
      {!online && (
        <ConnectionNotice>
          Runtime 连接不可用，当前内容为上次读取的结果。<button onClick={() => root.retryLocalConnection()}>重新连接</button>
        </ConnectionNotice>
      )}
      {body}
    </section>
  );
});
