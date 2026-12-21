import { useEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import { getAppBrand } from '../../../brand';
import { Button } from '../../../components/Button';
import { InlineIconButton } from '../../../components/InlineIconButton';
import { captureMainWebviewRect } from '../../../native-bridge/resourceBrowser';
import { McpAppView } from '../../mcp-apps';
import { useAppLinks } from '../../mcp-apps/useAppLinks';
import { useRootStore } from '../../../stores/RootStoreContext';
import type { AppController } from '../AppController';
import type { ResourceTabGroup, ResourceWorkspaceStore } from '../ResourceWorkspaceStore';
import styles from './index.module.scss';

export const ResourceApp = observer(function ResourceApp({
  controller,
  workspace,
  group,
}: {
  controller: AppController;
  workspace: ResourceWorkspaceStore;
  group: ResourceTabGroup;
}) {
  const root = useRootStore();
  const [connection_state, setConnectionState] = useState('connecting');
  const [fullscreen, setFullscreen] = useState(false);
  const surface_ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!fullscreen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        setFullscreen(false);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [fullscreen]);
  const revision = root.reading_projection.card_sources_changed;
  const stale = root.reading_projection.is_stale;
  const client = workspace.client;
  const scope = group.scope_key;
  const active_tab = group.tabs.find((tab) => tab.type === 'app' && workspace.apps.get(tab.appId) === controller);
  const show_tool_approval = workspace.active_group === group && active_tab?.type === 'app' &&
    group.active_tab_key === `app:${active_tab.appId}` && root.navigation.right_sidebar_open;
  useEffect(() => {
    if (!stale) void controller.load(false, scope.startsWith('session:')
      ? { type: 'session', session_id: scope.slice(8) }
      : { type: 'draft' });
    return () => controller.disconnect();
  }, [controller, client, revision, stale, scope]);
  const links = useAppLinks(workspace, group, controller.capabilities, controller.source);
  useEffect(() => {
    if (links) controller.attach(links);
  }, [links, controller]);
  useEffect(() => {
    controller.setScreenshotCapturer(async () => {
      const node = surface_ref.current;
      const current_tab = group.tabs.find(
        (tab) => tab.type === 'app' && workspace.apps.get(tab.appId) === controller,
      );
      const is_visible =
        workspace.active_group === group &&
        current_tab?.type === 'app' &&
        group.active_tab_key === `app:${current_tab.appId}` &&
        root.navigation.right_sidebar_open;
      if (!node || !is_visible) return null;
      const rect = node.getBoundingClientRect();
      if (rect.width < 16 || rect.height < 16) return null;
      return captureMainWebviewRect({
        x: rect.left,
        y: rect.top,
        width: rect.width,
        height: rect.height,
      });
    });
    return () => controller.setScreenshotCapturer(null);
  }, [controller, group, workspace, root]);
  let status = '未连接';
  if (controller.source && connection_state === 'connected') status = '已连接';
  else if (controller.source && connection_state !== 'error') status = '连接中';
  const brand_title = getAppBrand().title;
  const access_ui =
    controller.access_mode === 'interactive'
      ? {
          icon: 'sparkles' as const,
          label: `可读可操：${brand_title} 可查看并操作此工作台（点击切换为仅可读）`,
          className: styles.access_interactive,
          pressed: true,
        }
      : controller.access_mode === 'read_only'
        ? {
            icon: 'eye' as const,
            label: `仅可读：${brand_title} 仅可查看此工作台，禁止操控（点击暂停共享）`,
            className: styles.access_readonly,
            pressed: true,
          }
        : {
            icon: 'eye-off' as const,
            label: `已暂停共享：${brand_title} 无法查看或操作此工作台（点击恢复可读可操）`,
            className: styles.access_off,
            pressed: false,
          };
  return (
    <div className={fullscreen ? `${styles.app} ${styles.app_fullscreen}` : styles.app} aria-label={`应用：${controller.title}`}>
      <header className={styles.toolbar}>
        <span>{controller.title}</span>
        <small>{controller.origin}</small>
        <small aria-label="应用连接状态">{status}</small>
        <Button size="small" variant="text" onClick={() => setFullscreen((value) => !value)}>
          {fullscreen ? '退出全屏' : '全屏'}
        </Button>
        <InlineIconButton
          icon={access_ui.icon}
          label={access_ui.label}
          aria-pressed={access_ui.pressed}
          className={access_ui.className}
          onClick={() => controller.cycleAccessMode()}
        />
        <InlineIconButton icon="refresh" label="重新连接应用" onClick={() => void controller.load()} />
      </header>
      {controller.active_operation && (
        <div className={styles.agent_activity} role="status" aria-live="polite">
          <span className={styles.agent_activity_dot} aria-hidden="true" />
          <span>{controller.active_operation}</span>
        </div>
      )}
      {controller.pending && <p role="status">正在读取应用…</p>}
      {(controller.error || stale) && <p role="alert">{controller.error ?? '连接恢复后可重新连接应用'}</p>}
      {controller.target.type === 'external' && !controller.source && !stale && (
        <div className={styles.approval}>
          <p>连接外部应用</p>
          <p>{controller.origin}</p>
          <p>连接后可请求打开应用、向关联页面传递消息和填写输入草稿；草稿由你发送。</p>
          <Button onClick={() => void controller.load(true)}>连接</Button>
          <Button
            variant="text"
            onClick={() => {
              const tab = group.tabs.find((tab) => tab.type === 'app' && workspace.apps.get(tab.appId) === controller);
              if (tab?.type === 'app') workspace.closeTab(`app:${tab.appId}`, group);
            }}
          >
            取消
          </Button>
        </div>
      )}
      {controller.source && links && (
        <div className={styles.surface} ref={surface_ref}>
          <McpAppView
            on_state_change={(state) => {
              setConnectionState(state.status);
              controller.setConnectionState(state.status);
            }}
            on_model_context={(update) => controller.reportModelContext(update)}
            on_declared_actions={(actions) => controller.reportDeclaredActions(actions)}
            inspect_ref={(inspect) => controller.setInspector(inspect)}
            act_ref={(actuator) => controller.setActuator(actuator)}
            source={controller.source}
            links={links}
            tool_page={controller.tool_page}
            tool_page_current={() => links.live && group.scope_key === scope}
            show_tool_approval={show_tool_approval}
            input={controller.arguments_value}
            context={{
              displayMode: 'inline',
              availableDisplayModes: ['inline'],
              platform: root.local_files.desktop ? 'desktop' : 'web',
            }}
          />
        </div>
      )}
    </div>
  );
});
