import { action, makeObservable, observable, observableRef, runInAction } from 'mobx';
import { getAppBrand } from '../../brand';
import type { RuntimeClient } from '../../runtime-client/RuntimeClient';
import type {
  PluginUiCapability,
  ReadUiAppResult,
  SessionUiAppConnectionState,
  UiAppAccessMode,
  UiAppActPayload,
  UiAppActStatus,
  UiAppActStep,
  UiAppActStepResult,
  UiAppDeclaredAction,
  UiAppDomSnapshot,
  UiAppInspectStatus,
  UiAppScope,
} from '@ez-assistant/protocol';
import type { AppPageSource } from '../mcp-apps';
import type { AppModelContextUpdate, AppPageActuator } from '../mcp-apps/appConnection';
import { type AppTarget, AppLinkEndpoint } from '../mcp-apps/appLinks';
import { releaseAppToolPage, type AppToolPage } from '../mcp-apps/appTools';
import type { CapturedRectImage } from '../../native-bridge/resourceBrowser';

export type AppInspectOutcome = Readonly<{
  status: UiAppInspectStatus;
  snapshot?: UiAppDomSnapshot;
  screenshot_media_type?: string;
  screenshot_base64?: string;
  error?: string;
}>;

export type AppActOutcome = Readonly<{
  status: UiAppActStatus;
  step_results?: UiAppActStepResult[];
  action_result?: Record<string, unknown>;
  snapshot?: UiAppDomSnapshot;
  error?: string;
}>;

function describeActPayload(payload: UiAppActPayload): string {
  const brand_title = getAppBrand().title;
  if (payload.kind === 'app_action') {
    return `${brand_title} 正在执行：${payload.name}`;
  }
  const labels = payload.steps.map((step: UiAppActStep) => {
    switch (step.op) {
      case 'click':
        return `点击 ${step.ref}`;
      case 'fill':
        return `填写 ${step.ref}`;
      case 'clear':
        return `清空 ${step.ref}`;
      case 'select':
        return `选择 ${step.ref}`;
      case 'toggle':
        return `切换 ${step.ref}`;
      case 'press_key':
        return `按键 ${step.key}`;
      case 'scroll':
        return step.ref ? `滚动至 ${step.ref}` : `滚动页面`;
    }
  });
  return `${brand_title} 正在操作：${labels.slice(0, 3).join(' → ')}${labels.length > 3 ? '…' : ''}`;
}

/** 单标签的短期页面投影；恢复只保存入口，不保存参数、代码、关联或外部来源许可。 */
export class AppController {
  source: AppPageSource | null = null;
  title: string;
  icon_data_url: string | null = null;
  error: string | null = null;
  pending = false;
  capabilities: PluginUiCapability[] = [];
  tool_page: AppToolPage | undefined;
  access_mode: UiAppAccessMode = 'interactive';
  active_operation: string | null = null;
  connection_state: SessionUiAppConnectionState = 'disconnected';
  #scope: UiAppScope = { type: 'draft' };
  #generation = 0;
  #identity = '';
  #request: AbortController | null = null;
  #endpoint: AppLinkEndpoint | null = null;
  #inspector: (() => Promise<UiAppDomSnapshot>) | null = null;
  #actuator: AppPageActuator | null = null;
  #screenshot_capturer: (() => Promise<CapturedRectImage | null>) | null = null;
  #operation_timer: ReturnType<typeof setTimeout> | null = null;
  readonly #waiters = new Set<(endpoint: AppLinkEndpoint | null) => void>();
  readonly #ready_waiters = new Set<() => void>();
  constructor(
    readonly target: AppTarget,
    readonly instance_key: string | undefined,
    public arguments_value: Record<string, unknown>,
    private readonly getClient: () => RuntimeClient | null,
    readonly tab_id = '',
    private readonly onDirectoryChange?: () => void,
  ) {
    this.title = target.type === 'external' ? new URL(target.url).hostname : target.entry_id;
    makeObservable(this, {
      source: observableRef,
      title: observable,
      icon_data_url: observable,
      error: observable,
      pending: observable,
      capabilities: observableRef,
      tool_page: observableRef,
      access_mode: observable,
      active_operation: observable,
      connection_state: observable,
      load: action,
      disconnect: action,
      setAccessMode: action,
      cycleAccessMode: action,
      setReadable: action,
      toggleReadable: action,
      setConnectionState: action,
    });
  }
  get generation(): number {
    return this.#generation;
  }
  get scope(): UiAppScope {
    return this.#scope;
  }
  get readable(): boolean {
    return this.access_mode !== 'off';
  }
  #currentAccessMode(): UiAppAccessMode {
    return this.access_mode;
  }
  setAccessMode(mode: UiAppAccessMode): void {
    if (this.access_mode === mode) return;
    this.access_mode = mode;
    this.onDirectoryChange?.();
  }
  cycleAccessMode(): void {
    const next: UiAppAccessMode =
      this.access_mode === 'interactive'
        ? 'read_only'
        : this.access_mode === 'read_only'
          ? 'off'
          : 'interactive';
    this.setAccessMode(next);
  }
  setReadable(readable: boolean): void {
    this.setAccessMode(readable ? 'interactive' : 'off');
  }
  toggleReadable(): void {
    this.setReadable(!this.readable);
  }
  setConnectionState(state: SessionUiAppConnectionState): void {
    if (this.connection_state === state) return;
    this.connection_state = state;
    if (state !== 'connecting') {
      for (const done of this.#ready_waiters) done();
      this.#ready_waiters.clear();
    }
    this.onDirectoryChange?.();
  }
  setInspector(inspector: (() => Promise<UiAppDomSnapshot>) | null): void {
    this.#inspector = inspector;
  }
  setActuator(actuator: AppPageActuator | null): void {
    this.#actuator = actuator;
  }
  setScreenshotCapturer(capturer: (() => Promise<CapturedRectImage | null>) | null): void {
    this.#screenshot_capturer = capturer;
  }
  #beginOperation(label: string): void {
    if (this.#operation_timer) {
      clearTimeout(this.#operation_timer);
      this.#operation_timer = null;
    }
    runInAction(() => {
      this.active_operation = label;
    });
  }
  #finishOperation(): void {
    if (this.#operation_timer) clearTimeout(this.#operation_timer);
    this.#operation_timer = setTimeout(() => {
      this.#operation_timer = null;
      runInAction(() => {
        this.active_operation = null;
      });
    }, 1500);
  }
  reportDeclaredActions(actions: UiAppDeclaredAction[]): void {
    if (!this.readable || !this.tab_id || this.#scope.type !== 'session') return;
    const client = this.getClient();
    if (!client) return;
    const generation = this.#generation;
    void client
      .command({
        type: 'register_ui_app_actions',
        payload: {
          session_id: this.#scope.session_id,
          tab_id: this.tab_id,
          generation,
          actions,
        },
      })
      .catch(() => undefined);
  }
  reportModelContext(update: AppModelContextUpdate): void {
    if (!this.readable || !this.tab_id || this.#scope.type !== 'session') return;
    const client = this.getClient();
    if (!client) return;
    const generation = this.#generation;
    void client
      .command({
        type: 'update_ui_app_model_context',
        payload: {
          session_id: this.#scope.session_id,
          tab_id: this.tab_id,
          generation,
          content: update.content,
          structured_content: update.structured_content,
        },
      })
      .catch(() => undefined);
  }
  async inspectDom(options: Readonly<{ ready_wait_ms?: number; include_screenshot?: boolean }> | number = {}): Promise<AppInspectOutcome> {
    const ready_wait_ms = typeof options === 'number' ? options : (options.ready_wait_ms ?? 2000);
    const include_screenshot = typeof options === 'number' ? false : Boolean(options.include_screenshot);
    if (!this.readable) return { status: 'unreadable' };
    if (this.pending || this.connection_state === 'connecting') {
      await new Promise<void>((resolve) => {
        const done = () => {
          clearTimeout(timer);
          this.#ready_waiters.delete(done);
          resolve();
        };
        const timer = setTimeout(done, ready_wait_ms);
        this.#ready_waiters.add(done);
      });
    }
    if (!this.readable) return { status: 'unreadable' };
    if (this.pending || this.connection_state === 'connecting') {
      return { status: 'reloading', error: '工作台正在刷新加载中，请稍后重试。' };
    }
    const expected_generation = this.#generation;
    const SCREENSHOT_CAPTURE_TIMEOUT_MS = 4500;
    const captureScreenshot = async (): Promise<CapturedRectImage | null> => {
      if (!include_screenshot || !this.#screenshot_capturer) return null;
      let timer: ReturnType<typeof setTimeout> | null = null;
      try {
        return await Promise.race([
          this.#screenshot_capturer(),
          new Promise<null>((resolve) => {
            timer = setTimeout(() => resolve(null), SCREENSHOT_CAPTURE_TIMEOUT_MS);
          }),
        ]);
      } catch {
        return null;
      } finally {
        if (timer) clearTimeout(timer);
      }
    };
    if (this.target.type === 'external') {
      if (!include_screenshot) {
        return { status: 'unavailable', error: 'external_app' };
      }
      const shot = await captureScreenshot();
      if (this.#generation !== expected_generation) {
        return { status: 'reloading', error: '工作台在读取期间已刷新，请重试。' };
      }
      if (!this.readable) return { status: 'unreadable' };
      if (shot) {
        return {
          status: 'ok',
          screenshot_media_type: shot.media_type,
          screenshot_base64: shot.base64,
        };
      }
      return { status: 'unavailable', error: 'external_app' };
    }
    if (this.connection_state !== 'connected' || !this.#inspector) {
      return { status: 'unavailable', error: this.error ?? '工作台当前未连接。' };
    }
    try {
      const [snapshot, shot] = await Promise.all([this.#inspector(), captureScreenshot()]);
      if (this.#generation !== expected_generation) {
        return { status: 'reloading', error: '工作台在读取期间已刷新，请重试。' };
      }
      if (!this.readable) return { status: 'unreadable' };
      return {
        status: 'ok',
        snapshot,
        ...(shot ? { screenshot_media_type: shot.media_type, screenshot_base64: shot.base64 } : {}),
      };
    } catch (error: unknown) {
      if (this.#generation !== expected_generation) {
        return { status: 'reloading', error: '工作台在读取期间已刷新，请重试。' };
      }
      return {
        status: 'error',
        error: error instanceof Error ? error.message : '无法读取工作台页面内容。',
      };
    }
  }
  async act(
    payload: UiAppActPayload,
    expected_generation: number,
    ready_wait_ms = 2000,
  ): Promise<AppActOutcome> {
    if (this.access_mode === 'off') return { status: 'unreadable' };
    if (this.access_mode === 'read_only') {
      return { status: 'read_only', error: '该工作台当前处于「仅可读」模式，禁止执行界面操控。' };
    }
    if (this.pending || this.connection_state === 'connecting') {
      await new Promise<void>((resolve) => {
        const done = () => {
          clearTimeout(timer);
          this.#ready_waiters.delete(done);
          resolve();
        };
        const timer = setTimeout(done, ready_wait_ms);
        this.#ready_waiters.add(done);
      });
    }
    const mode_after_wait = this.#currentAccessMode();
    if (mode_after_wait === 'off') return { status: 'unreadable' };
    if (mode_after_wait === 'read_only') {
      return { status: 'read_only', error: '该工作台当前处于「仅可读」模式，禁止执行界面操控。' };
    }
    if (this.pending || this.connection_state === 'connecting') {
      return { status: 'reloading', error: '工作台正在刷新加载中，请稍后重试。' };
    }
    if (this.#generation !== expected_generation) {
      const fresh_snapshot = this.#inspector ? await this.#inspector().catch(() => undefined) : undefined;
      return {
        status: 'stale_ref',
        ...(fresh_snapshot ? { snapshot: fresh_snapshot } : {}),
        error: '工作台在操作前已刷新，请基于最新页面快照重新操作。',
      };
    }
    if (this.connection_state !== 'connected' || !this.#actuator) {
      return { status: 'unavailable', error: this.error ?? '工作台当前未连接。' };
    }
    if (payload.kind === 'dom' && this.target.type === 'external') {
      return { status: 'unavailable', error: '外部网页不支持直接注入 DOM 操控。' };
    }
    const run_generation = this.#generation;
    this.#beginOperation(describeActPayload(payload));
    try {
      if (payload.kind === 'dom') {
        const outcome = await this.#actuator.actDom({
          snapshot_seq: payload.snapshot_seq,
          steps: payload.steps,
        });
        if (this.#generation !== run_generation) {
          return { status: 'reloading', error: '工作台在操作期间已刷新，请先确认最新状态。' };
        }
        return outcome;
      }
      const res = await this.#actuator.invokeAction(payload.name, payload.arguments ?? {});
      if (this.#generation !== run_generation) {
        return { status: 'reloading', error: '工作台在操作期间已刷新，请先确认最新状态。' };
      }
      let snapshot: UiAppDomSnapshot | undefined;
      if (this.#inspector && this.target.type !== 'external') {
        await new Promise((r) => setTimeout(r, 120));
        if (this.#generation === run_generation) {
          let refreshTimer: ReturnType<typeof setTimeout> | null = null;
          snapshot = await Promise.race([
            this.#inspector().catch(() => undefined),
            new Promise<undefined>((resolve) => {
              refreshTimer = setTimeout(() => resolve(undefined), 1500);
            }),
          ]);
          if (refreshTimer) clearTimeout(refreshTimer);
        }
      }
      return {
        status: res.ok ? 'ok' : 'error',
        ...(res.result ? { action_result: res.result } : {}),
        ...(snapshot ? { snapshot } : {}),
        ...(res.error ? { error: res.error } : {}),
      };
    } catch (error: unknown) {
      if (this.#generation !== run_generation) {
        return { status: 'reloading', error: '工作台在操作期间已刷新，请先确认最新状态。' };
      }
      return {
        status: 'error',
        error: error instanceof Error ? error.message : '工作台操作执行失败。',
      };
    } finally {
      this.#finishOperation();
    }
  }
  get origin(): string {
    if (this.target.type === 'external') return new URL(this.target.url).origin;
    if (this.target.type === 'plugin') return this.target.name;
    return this.target.target.server_key;
  }
  async load(approve_external = false, scope = this.#scope): Promise<void> {
    this.disconnect(true);
    this.#scope = scope;
    const generation = this.#generation;
    const client = this.getClient();
    if (!client) return;
    this.error = null;
    this.connection_state = 'connecting';
    this.onDirectoryChange?.();
    if (this.target.type === 'external') {
      if (!approve_external) return;
      this.capabilities = ['open-app', 'post-message', 'set-composer-draft', 'send-message'];
      this.source = {
        kind: 'external',
        url: this.target.url,
        approved_origin: new URL(this.target.url).origin,
        host_origins: [new URL(client.address).origin, location.origin],
      };
      return;
    }
    const request = new AbortController();
    this.#request = request;
    this.pending = true;
    try {
      const result = await client.command(
        { type: 'read_ui_app', payload: { target: this.target, arguments: this.arguments_value, mount: scope } },
        { signal: request.signal },
      );
      if (generation !== this.#generation || request.signal.aborted || this.getClient() !== client) {
        if (result.payload.tool_instance_id)
          releaseAppToolPage({ client, instance_id: result.payload.tool_instance_id });
        return;
      }
      this.apply(result.payload, client);
    } catch {
      if (generation === this.#generation)
        runInAction(() => {
          this.error = '应用不可用：入口缺失、已禁用、配置不全或参数不兼容。';
        });
    } finally {
      if (generation === this.#generation)
        runInAction(() => {
          this.pending = false;
        });
    }
  }
  /** 每次复用均由 Runtime 校验定位参数；身份变化才更换代码，正常定位保持原页面。 */
  async locate(arguments_value: Record<string, unknown>): Promise<void> {
    if (!this.source) {
      this.arguments_value = arguments_value;
      if (this.pending || this.error) {
        await this.load();
        if (this.error) throw new Error(this.error);
      }
      return;
    }
    if (this.target.type === 'external') {
      this.arguments_value = arguments_value;
      return;
    }
    const client = this.getClient();
    const generation = this.#generation;
    if (!client) throw new Error('应用连接已失效');
    const result = await client.command({
      type: 'read_ui_app',
      payload: { target: this.target, arguments: arguments_value },
    });
    if (generation !== this.#generation || client !== this.getClient()) throw new Error('应用连接已失效');
    this.arguments_value = arguments_value;
    const identity = `${result.payload.source_identity}:${JSON.stringify(result.payload.entry)}`;
    if (identity !== this.#identity) {
      await this.load();
      if (this.error) throw new Error(this.error);
    }
  }
  private apply(result: ReadUiAppResult, client: RuntimeClient): void {
    this.#identity = `${result.source_identity}:${JSON.stringify(result.entry)}`;
    runInAction(() => {
      this.title = result.entry.title;
      this.icon_data_url = result.icon_data_url ?? null;
      this.capabilities = result.entry.capabilities;
      this.tool_page = result.tool_instance_id ? { client, instance_id: result.tool_instance_id } : undefined;
      this.source = { kind: 'resource', resource: result.resource, proxy_url: `${client.address}/ui/sandbox-proxy` };
    });
    this.onDirectoryChange?.();
  }
  attach(endpoint: AppLinkEndpoint): void {
    this.#endpoint?.retire();
    this.#endpoint = endpoint;
    for (const done of this.#waiters) done(endpoint);
    this.#waiters.clear();
  }
  async endpoint(): Promise<AppLinkEndpoint> {
    if (this.#endpoint?.live) return this.#endpoint;
    return new Promise((resolve, reject) => {
      const done = (endpoint: AppLinkEndpoint | null) => {
        clearTimeout(timer);
        this.#waiters.delete(done);
        if (endpoint) resolve(endpoint);
        else reject(new Error('应用页面未连接'));
      };
      const timer = setTimeout(() => done(null), 60_000);
      this.#waiters.add(done);
    });
  }
  disconnect(keep_waiters = false): void {
    this.#generation++;
    this.#request?.abort();
    this.#request = null;
    this.#endpoint?.retire();
    this.#endpoint = null;
    if (!keep_waiters) {
      for (const done of this.#waiters) done(null);
      this.#waiters.clear();
    }
    this.source = null;
    this.icon_data_url = null;
    this.#inspector = null;
    this.#actuator = null;
    this.#screenshot_capturer = null;
    if (this.#operation_timer) {
      clearTimeout(this.#operation_timer);
      this.#operation_timer = null;
    }
    this.active_operation = null;
    if (this.tool_page) releaseAppToolPage(this.tool_page);
    this.tool_page = undefined;
    this.pending = false;
    this.connection_state = 'disconnected';
    for (const done of this.#ready_waiters) done();
    this.#ready_waiters.clear();
    this.onDirectoryChange?.();
  }
}
