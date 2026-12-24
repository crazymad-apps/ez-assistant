import {
  AppBridge,
  type McpUiHostContext,
  type McpUiToolResultNotification,
} from '@modelcontextprotocol/ext-apps/app-bridge';
import type {
  McpUiResource,
  MessageCardSnapshot,
  SaveMessageCardSnapshotResult,
  UiAppActStatus,
  UiAppActStep,
  UiAppActStepResult,
  UiAppDeclaredAction,
  UiAppDomSnapshot,
} from '@ez-assistant/protocol';
import { AppWindowTransport } from './windowTransport';
import { canSendMessageCapability, type AppLinkEndpoint } from './appLinks';
import type { AppToolBridge } from './appTools';
import { pickFilesForApp, saveFileFromApp } from './nativeFileBridge';

export type AppPageSource =
  | Readonly<{ kind: 'resource'; resource: McpUiResource; proxy_url: string }>
  | Readonly<{
      kind: 'external';
      url: string;
      approved_origin: string;
      host_origins: readonly string[];
    }>;

export type AppPageState = Readonly<{ status: 'connecting' | 'connected' | 'error'; message?: string }>;

export type CardSnapshotBridge = Readonly<{
  revision: number;
  snapshot: MessageCardSnapshot | null;
  schema: string | null;
  save: (revision: number, snapshot: MessageCardSnapshot) => Promise<SaveMessageCardSnapshotResult>;
  retire: () => void;
}>;

export type CardInteractionBridge = Readonly<{
  complete: (result: unknown) => Promise<{ resolved: boolean }>;
  cancel: () => Promise<{ resolved: boolean }>;
}>;

export type AppModelContextUpdate = Readonly<{
  content?: Array<Record<string, unknown>>;
  structured_content?: Record<string, unknown>;
}>;

export type AppDomActResult = Readonly<{
  status: UiAppActStatus;
  step_results?: UiAppActStepResult[];
  snapshot?: UiAppDomSnapshot;
  error?: string;
}>;

export type AppSemanticActionResult = Readonly<{
  ok: boolean;
  result?: Record<string, unknown>;
  error?: string;
}>;

export type AppPageActuator = Readonly<{
  actDom: (params: Readonly<{ snapshot_seq?: number; steps: UiAppActStep[] }>) => Promise<AppDomActResult>;
  invokeAction: (name: string, args: Record<string, unknown>) => Promise<AppSemanticActionResult>;
}>;

const MODEL_CONTEXT_THROTTLE_MS = 350;
const MAX_MODEL_CONTEXT_BYTES = 64 * 1024;
const MAX_DECLARED_ACTIONS = 32;

function sanitizeDeclaredActions(raw: unknown): UiAppDeclaredAction[] {
  if (!Array.isArray(raw)) return [];
  const actions: UiAppDeclaredAction[] = [];
  const seen = new Set<string>();
  for (const item of raw) {
    if (actions.length >= MAX_DECLARED_ACTIONS) break;
    if (!item || typeof item !== 'object' || Array.isArray(item)) continue;
    const rec = item as Record<string, unknown>;
    const name = typeof rec.name === 'string' ? rec.name.trim() : '';
    const description = typeof rec.description === 'string' ? rec.description.trim() : '';
    if (!name || name.length > 64 || seen.has(name)) continue;
    seen.add(name);
    const input_schema =
      rec.input_schema && typeof rec.input_schema === 'object' && !Array.isArray(rec.input_schema)
        ? (rec.input_schema as Record<string, unknown>)
        : rec.inputSchema && typeof rec.inputSchema === 'object' && !Array.isArray(rec.inputSchema)
          ? (rec.inputSchema as Record<string, unknown>)
          : undefined;
    actions.push({
      name,
      description: description.slice(0, 256),
      ...(input_schema ? { input_schema } : {}),
      destructive: Boolean(rec.destructive),
    });
  }
  return actions;
}

/** 页面生命周期 owner；不持有 Runtime 权限、登录凭据或 MCP client。 */
export class AppPageConnection {
  readonly frame = document.createElement('iframe');
  readonly #bridge: AppBridge;
  readonly #transport: AppWindowTransport;
  #closed = false;
  #loaded = false;
  #ready = false;
  #timeout: ReturnType<typeof setTimeout>;
  #initial_size_timer?: ReturnType<typeof setTimeout>;
  #model_context_timer?: ReturnType<typeof setTimeout>;
  #pending_model_context?: AppModelContextUpdate;
  #last_model_context_json = '';
  #inspect_seq = 0;
  readonly #pending_inspects = new Map<
    string,
    { resolve: (snapshot: UiAppDomSnapshot) => void; reject: (error: Error) => void; timer: ReturnType<typeof setTimeout> }
  >();
  readonly #pending_acts = new Map<
    string,
    { resolve: (result: AppDomActResult) => void; reject: (error: Error) => void; timer: ReturnType<typeof setTimeout> }
  >();
  readonly #pending_semantic_actions = new Map<
    string,
    {
      resolve: (result: AppSemanticActionResult) => void;
      reject: (error: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >();
  readonly #source_kind: AppPageSource['kind'];

  constructor(
    parent: HTMLElement,
    source: AppPageSource,
    context: McpUiHostContext,
    private readonly on_state: (state: AppPageState) => void,
    input?: Record<string, unknown>,
    result?: McpUiToolResultNotification['params'],
    private readonly card?: CardSnapshotBridge,
    private readonly links?: AppLinkEndpoint,
    private readonly tools?: AppToolBridge,
    initial_height?: number,
    private readonly interaction?: CardInteractionBridge,
    private readonly on_height_change?: (height: number) => void,
    private readonly on_model_context?: (update: AppModelContextUpdate) => void,
    private readonly on_declared_actions?: (actions: UiAppDeclaredAction[]) => void,
  ) {
    this.#source_kind = source.kind;
    const url = new URL(source.kind === 'resource' ? source.proxy_url : source.url);
    let origin = 'null';
    if (source.kind === 'external') {
      if (
        !['http:', 'https:'].includes(url.protocol) ||
        url.username ||
        url.password ||
        url.origin !== source.approved_origin ||
        source.host_origins.includes(url.origin) ||
        url.origin === location.origin
      )
        throw new Error('应用来源未获授权');
      origin = url.origin;
    } else if (
      !['https:', 'http:'].includes(url.protocol) ||
      url.pathname !== '/ui/sandbox-proxy' ||
      url.search ||
      url.hash ||
      url.username ||
      url.password
    ) {
      throw new Error('应用沙箱地址无效');
    }
    this.frame.title = '应用界面';
    this.frame.sandbox.add('allow-scripts', 'allow-same-origin');
    this.frame.referrerPolicy = 'no-referrer';
    this.frame.allow = "camera 'none'; microphone 'none'; geolocation 'none'; clipboard-write 'none'";
    if (initial_height !== undefined) this.frame.style.height = `${initial_height}px`;
    // 带目标地址接入以避免 about:blank 的异步 load 被误判为首次业务加载。
    this.frame.src = url.href;
    parent.append(this.frame);
    if (!this.frame.contentWindow) throw new Error('无法创建应用页面');
    const can_send_message = canSendMessageCapability(links?.capabilities);
    this.#transport = new AppWindowTransport(
      this.frame.contentWindow,
      origin,
      () => this.#fail('页面已导航或连接已失效，请重新加载'),
      source.kind === 'resource' && (!!tools || can_send_message),
    );
    this.#bridge = new AppBridge(
      null,
      { name: 'EZ Assistant', version: __APP_VERSION__ },
      {
        ...(tools ? { serverTools: {} } : {}),
        ...(on_model_context ? { updateModelContext: { text: {}, image: {} } } : {}),
        ...(can_send_message ? { message: { text: {} } } : {}),
        ...(card || links || interaction || on_declared_actions ? {
            experimental: {
              'ez-assistant': {
                ...(card
                  ? { cardState: { version: 1 }, ...(card.schema ? { saveSnapshot: { version: 1 } } : {}) }
                  : {}),
                ...(interaction ? { cardInteraction: { version: 1 } } : {}),
                ...(on_declared_actions ? { workbenchActions: { version: 1 } } : {}),
                ...(links?.capabilities.includes('open-app') ? { openApp: { version: 1 } } : {}),
                ...(links?.capabilities.includes('post-message') ? { postMessage: { version: 1 } } : {}),
                ...(links?.capabilities.includes('set-composer-draft') ? { setComposerDraft: { version: 1 } } : {}),
                ...(can_send_message ? { sendMessage: { version: 1 } } : {}),
                pickFiles: { version: 1 },
                saveFile: { version: 1 },
              },
            },
          } : {}),
      },
      { hostContext: context },
    );
    if (tools) this.#bridge.oncalltool = (params, context) => {
      if (!this.#ready || this.#closed) throw new Error('应用未连接');
      return tools.call(params, context, this.#transport.consumeToolGesture(context.mcpReq.id));
    };
    if (links && can_send_message) {
      this.#bridge.onmessage = async (params, context) => {
        if (!this.#ready || this.#closed) {
          return { isError: true, error: '应用未连接' };
        }
        if (this.#source_kind === 'resource' && !this.#transport.consumeRequestGesture(context.mcpReq.id)) {
          return { isError: true, error: '一键发送仅允许由用户在工作台内点击触发' };
        }
        if (params.role !== 'user' || !Array.isArray(params.content)) {
          return { isError: true, error: '仅支持发送用户文本消息' };
        }
        const text = params.content
          .filter((block): block is { type: 'text'; text: string } => block.type === 'text' && typeof block.text === 'string')
          .map((block) => block.text)
          .join('\n')
          .trim();
        if (!text) {
          return { isError: true, error: '消息内容不能为空' };
        }
        try {
          const outcome = await links.request('ez-assistant/send-message', { text });
          return { ...(outcome as Record<string, unknown>) };
        } catch (cause: unknown) {
          return {
            isError: true,
            error: cause instanceof Error ? cause.message : '消息发送失败',
          };
        }
      };
    }
    if (on_model_context) {
      this.#bridge.onupdatemodelcontext = async (params) => {
        if (!this.#ready || this.#closed) return {};
        const content = Array.isArray(params.content)
          ? (params.content as Array<Record<string, unknown>>)
          : undefined;
        const structured_content =
          params.structuredContent && typeof params.structuredContent === 'object' && !Array.isArray(params.structuredContent)
            ? (params.structuredContent as Record<string, unknown>)
            : undefined;
        const update: AppModelContextUpdate = {
          ...(content ? { content } : {}),
          ...(structured_content ? { structured_content } : {}),
        };
        const encoded = JSON.stringify(update);
        if (new TextEncoder().encode(encoded).length > MAX_MODEL_CONTEXT_BYTES) {
          throw new Error('模型上下文超出大小限制');
        }
        this.#pending_model_context = update;
        if (!this.#model_context_timer) {
          this.#model_context_timer = setTimeout(() => {
            this.#model_context_timer = undefined;
            if (this.#closed || !this.#pending_model_context) return;
            const latest_update = this.#pending_model_context;
            this.#pending_model_context = undefined;
            const latest_json = JSON.stringify(latest_update);
            if (latest_json === this.#last_model_context_json) return;
            this.#last_model_context_json = latest_json;
            this.on_model_context?.(latest_update);
          }, MODEL_CONTEXT_THROTTLE_MS);
        }
        return {};
      };
    }
    this.#transport.onresponse = (response) => {
      if (typeof response.id !== 'string') return false;
      const pending = this.#pending_inspects.get(response.id);
      if (pending) {
        this.#pending_inspects.delete(response.id);
        clearTimeout(pending.timer);
        if (response.error) {
          pending.reject(new Error(response.error.message ?? 'inspect_failed'));
        } else {
          const result_obj = response.result as { snapshot?: UiAppDomSnapshot } | undefined;
          if (result_obj?.snapshot) pending.resolve(result_obj.snapshot);
          else pending.reject(new Error('invalid_inspect_snapshot'));
        }
        return true;
      }
      const pending_act = this.#pending_acts.get(response.id);
      if (pending_act) {
        this.#pending_acts.delete(response.id);
        clearTimeout(pending_act.timer);
        if (response.error) {
          pending_act.reject(new Error(response.error.message ?? 'act_failed'));
        } else {
          const res = (response.result ?? {}) as Partial<AppDomActResult>;
          pending_act.resolve({
            status: res.status ?? 'error',
            ...(res.step_results ? { step_results: res.step_results } : {}),
            ...(res.snapshot ? { snapshot: res.snapshot } : {}),
            ...(res.error ? { error: res.error } : {}),
          });
        }
        return true;
      }
      const pending_semantic = this.#pending_semantic_actions.get(response.id);
      if (pending_semantic) {
        this.#pending_semantic_actions.delete(response.id);
        clearTimeout(pending_semantic.timer);
        if (response.error) {
          pending_semantic.resolve({
            ok: false,
            error: response.error.message ?? 'action_failed',
          });
        } else {
          const raw =
            response.result && typeof response.result === 'object' && !Array.isArray(response.result)
              ? (response.result as Record<string, unknown>)
              : {};
          pending_semantic.resolve({
            ok: raw.ok !== false,
            result: raw,
            ...(typeof raw.error === 'string' ? { error: raw.error } : {}),
          });
        }
        return true;
      }
      return false;
    };
    this.#transport.onrequest = (request) => {
      if (on_declared_actions && request.method === 'ez-assistant/register-actions') {
        void (async () => {
          try {
            if (!this.#ready || this.#closed || !request.params) throw new Error();
            const actions = sanitizeDeclaredActions(request.params.actions);
            this.on_declared_actions?.(actions);
            if (!this.#closed) {
              await this.#transport.send({
                jsonrpc: '2.0',
                id: request.id,
                result: { registered: actions.length },
              });
            }
          } catch {
            if (!this.#closed) {
              await this.#transport.send({
                jsonrpc: '2.0',
                id: request.id,
                error: { code: -32000, message: '无法注册工作台语义动作' },
              });
            }
          }
        })().catch(() => undefined);
        return true;
      }
      if (request.method === 'ez-assistant/pick-files' || request.method === 'ez-assistant/save-file') {
        void (async () => {
          try {
            if (!this.#ready || this.#closed) throw new Error('应用未连接');
            const params = request.params ?? {};
            const result =
              request.method === 'ez-assistant/pick-files'
                ? await pickFilesForApp(params)
                : saveFileFromApp(params);
            if (!this.#closed) {
              await this.#transport.send({ jsonrpc: '2.0', id: request.id, result: result as Record<string, unknown> });
            }
          } catch (cause: unknown) {
            if (!this.#closed) {
              await this.#transport.send({
                jsonrpc: '2.0',
                id: request.id,
                error: { code: -32000, message: cause instanceof Error ? cause.message : '文件操作未完成' },
              });
            }
          }
        })().catch(() => undefined);
        return true;
      }
      if (
        links &&
        [
          'ez-assistant/open-app',
          'ez-assistant/post-message',
          'ez-assistant/set-composer-draft',
          'ez-assistant/send-message',
        ].includes(request.method)
      ) {
        void (async () => {
          try {
            if (!this.#ready || this.#closed || !request.params) throw new Error('应用未连接');
            if (
              request.method === 'ez-assistant/send-message' &&
              this.#source_kind === 'resource' &&
              !this.#transport.consumeRequestGesture(request.id)
            ) {
              throw new Error('一键发送仅允许由用户在工作台内点击触发');
            }
            const result = await links.request(request.method, request.params);
            if (!this.#closed)
              await this.#transport.send({ jsonrpc: '2.0', id: request.id, result: result as Record<string, unknown> });
          } catch (cause: unknown) {
            if (!this.#closed)
              await this.#transport.send({
                jsonrpc: '2.0',
                id: request.id,
                error: {
                  code: -32000,
                  message:
                    cause instanceof Error && cause.message
                      ? cause.message
                      : '应用请求未完成，请核对入口、关联或用户确认',
                },
              });
          }
        })().catch(() => undefined);
        return true;
      }
      if (
        interaction &&
        (request.method === 'ez-assistant/complete-interaction' ||
          request.method === 'ez-assistant/cancel-interaction')
      ) {
        void (async () => {
          try {
            if (!this.#ready || this.#closed) throw new Error();
            const outcome =
              request.method === 'ez-assistant/cancel-interaction'
                ? await interaction.cancel()
                : await interaction.complete(
                    request.params && 'result' in request.params ? request.params.result : request.params ?? {},
                  );
            if (!this.#closed) {
              await this.#transport.send({ jsonrpc: '2.0', id: request.id, result: outcome });
            }
          } catch {
            if (!this.#closed) {
              await this.#transport.send({
                jsonrpc: '2.0',
                id: request.id,
                error: { code: -32000, message: '无法完成卡片交互，请重试' },
              });
            }
          }
        })().catch(() => undefined);
        return true;
      }
      if (!card?.schema || request.method !== 'ez-assistant/save-snapshot') return false;
      void (async () => {
        try {
          const params = request.params;
          if (
            !this.#ready ||
            !params ||
            !Number.isSafeInteger(params.expected_revision) ||
            Number(params.expected_revision) < 0 ||
            params.schema !== card.schema ||
            !('snapshot' in params)
          )
            throw new Error();
          const saved = await card.save(Number(params.expected_revision), {
            schema: card.schema!,
            value: params.snapshot,
          });
          if (!this.#closed) await this.#transport.send({ jsonrpc: '2.0', id: request.id, result: saved });
        } catch {
          if (!this.#closed)
            await this.#transport.send({
              jsonrpc: '2.0',
              id: request.id,
              error: { code: -32000, message: '快照未保存，请读取当前状态后重试' },
            });
        }
      })().catch(() => undefined);
      return true;
    };
    this.#bridge.addEventListener('sandboxready', () => {
      if (this.#closed || source.kind !== 'resource') return;
      void this.#bridge
        .sendSandboxResourceReady({
          html: source.resource.html,
          csp: source.resource.ui?.csp ?? undefined,
          sandbox: 'allow-scripts',
        })
        .catch(() => this.#fail('应用资源加载失败'));
    });
    let settling_size = initial_height !== undefined;
    let initial_reported_height: number | undefined;
    this.#bridge.addEventListener('initialized', () => {
      if (this.#closed) return;
      this.#ready = true;
      clearTimeout(this.#timeout);
      this.on_state({ status: 'connected' });
      // 所有业务数据均在初始化完成后发送；只为已挂载卡片公布快照扩展。
      void (async () => {
        if (input) await this.#bridge.sendToolInput({ arguments: input });
        if (result) await this.#bridge.sendToolResult(result);
        if (card)
          await this.#transport.send({
            jsonrpc: '2.0',
            method: 'ez-assistant/notifications/card-state',
            params: { snapshot: card.snapshot, revision: card.revision, schema: card.schema },
          });
        if (this.#closed) return;
        links?.connect((method, params) => this.#transport.send({ jsonrpc: '2.0', method, params }));
        if (settling_size) {
          // 重新挂载时，插件可能先上报加载占位的较小尺寸；延长稳定窗口避免中途骤缩再撑开。
          this.#initial_size_timer = setTimeout(() => {
            this.#initial_size_timer = undefined;
            settling_size = false;
            if (initial_reported_height !== undefined) {
              this.frame.style.height = `${initial_reported_height}px`;
              this.on_height_change?.(initial_reported_height);
            }
          }, 350);
        }
      })().catch(() => this.#fail('应用数据传递失败'));
    });
    this.#bridge.addEventListener('sizechange', ({ height }) => {
      if (this.#closed || typeof height !== 'number' || !Number.isFinite(height)) return;
      const bounded_height = Math.round(Math.max(120, Math.min(height, 600)));
      if (settling_size) {
        initial_reported_height = bounded_height;
        // 若新上报高度已达到或超过已知高度，立即放行，仅延迟可能导致骤缩的较小占位高度。
        if (initial_height !== undefined && bounded_height >= initial_height) {
          clearTimeout(this.#initial_size_timer);
          this.#initial_size_timer = undefined;
          settling_size = false;
          this.frame.style.height = `${bounded_height}px`;
          this.on_height_change?.(bounded_height);
        }
      } else {
        this.frame.style.height = `${bounded_height}px`;
        this.on_height_change?.(bounded_height);
      }
    });
    this.#bridge.onerror = () => this.#fail('应用通信失败');
    this.frame.addEventListener('load', this.#load);
    this.#timeout = setTimeout(() => this.#fail('页面未完成应用连接，可能不支持通信或限制嵌入'), 12_000);
    void this.#bridge.connect(this.#transport).catch(() => this.#fail('应用连接失败'));
    this.on_state({ status: 'connecting' });
  }

  updateContext(context: McpUiHostContext): void {
    if (!this.#closed) this.#bridge.setHostContext(context);
  }

  inspectPage(timeout_ms = 2500): Promise<UiAppDomSnapshot> {
    if (this.#closed || !this.#ready) {
      return Promise.reject(new Error('page_not_ready'));
    }
    if (this.#source_kind !== 'resource') {
      return Promise.reject(new Error('external_app'));
    }
    const id = `ez-inspect-${++this.#inspect_seq}`;
    return new Promise<UiAppDomSnapshot>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#pending_inspects.delete(id);
        reject(new Error('inspect_timeout'));
      }, timeout_ms);
      this.#pending_inspects.set(id, { resolve, reject, timer });
      void this.#transport
        .send({ jsonrpc: '2.0', id, method: 'ez-assistant/inspect-page', params: {} } as Parameters<AppWindowTransport['send']>[0])
        .catch((error: unknown) => {
          const pending = this.#pending_inspects.get(id);
          if (!pending) return;
          this.#pending_inspects.delete(id);
          clearTimeout(pending.timer);
          pending.reject(error instanceof Error ? error : new Error('inspect_send_failed'));
        });
    });
  }

  actPage(
    params: Readonly<{ snapshot_seq?: number; steps: UiAppActStep[] }>,
    timeout_ms = 4500,
  ): Promise<AppDomActResult> {
    if (this.#closed || !this.#ready) {
      return Promise.reject(new Error('page_not_ready'));
    }
    if (this.#source_kind !== 'resource') {
      return Promise.reject(new Error('external_app'));
    }
    const id = `ez-act-${++this.#inspect_seq}`;
    return new Promise<AppDomActResult>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#pending_acts.delete(id);
        reject(new Error('act_timeout'));
      }, timeout_ms);
      this.#pending_acts.set(id, { resolve, reject, timer });
      void this.#transport
        .send({
          jsonrpc: '2.0',
          id,
          method: 'ez-assistant/act-page',
          params: {
            ...(params.snapshot_seq !== undefined ? { snapshot_seq: params.snapshot_seq } : {}),
            steps: params.steps,
          },
        } as Parameters<AppWindowTransport['send']>[0])
        .catch((error: unknown) => {
          const pending = this.#pending_acts.get(id);
          if (!pending) return;
          this.#pending_acts.delete(id);
          clearTimeout(pending.timer);
          pending.reject(error instanceof Error ? error : new Error('act_send_failed'));
        });
    });
  }

  invokeAppAction(
    name: string,
    args: Record<string, unknown>,
    timeout_ms = 4500,
  ): Promise<AppSemanticActionResult> {
    if (this.#closed || !this.#ready) {
      return Promise.reject(new Error('page_not_ready'));
    }
    const id = `ez-action-${++this.#inspect_seq}`;
    return new Promise<AppSemanticActionResult>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#pending_semantic_actions.delete(id);
        reject(new Error('action_timeout'));
      }, timeout_ms);
      this.#pending_semantic_actions.set(id, { resolve, reject, timer });
      void this.#transport
        .send({
          jsonrpc: '2.0',
          id,
          method: 'ez-assistant/invoke-action',
          params: { name, arguments: args },
        } as Parameters<AppWindowTransport['send']>[0])
        .catch((error: unknown) => {
          const pending = this.#pending_semantic_actions.get(id);
          if (!pending) return;
          this.#pending_semantic_actions.delete(id);
          clearTimeout(pending.timer);
          pending.reject(error instanceof Error ? error : new Error('action_send_failed'));
        });
    });
  }

  dispose(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.card?.retire();
    this.links?.retire();
    this.tools?.retire();
    clearTimeout(this.#timeout);
    clearTimeout(this.#initial_size_timer);
    clearTimeout(this.#model_context_timer);
    this.#model_context_timer = undefined;
    this.#pending_model_context = undefined;
    for (const [id, pending] of this.#pending_inspects) {
      clearTimeout(pending.timer);
      pending.reject(new Error('page_disposed'));
      this.#pending_inspects.delete(id);
    }
    for (const [id, pending] of this.#pending_acts) {
      clearTimeout(pending.timer);
      pending.reject(new Error('page_disposed'));
      this.#pending_acts.delete(id);
    }
    for (const [id, pending] of this.#pending_semantic_actions) {
      clearTimeout(pending.timer);
      pending.reject(new Error('page_disposed'));
      this.#pending_semantic_actions.delete(id);
    }
    this.frame.removeEventListener('load', this.#load);
    // 撤销本地端点不依赖页面答复；优雅 teardown 只给予通知机会，不能阻塞 owner 退出。
    if (this.#ready) void this.#bridge.teardownResource({}, { timeout: 300 }).catch(() => undefined);
    void this.#bridge.close();
    this.frame.remove();
  }

  #load = (): void => {
    if (this.frame.src === '') return;
    if (this.#loaded) this.#fail('页面已导航，请重新加载');
    else this.#loaded = true;
  };

  #fail(message: string): void {
    if (this.#closed) return;
    this.dispose();
    this.on_state({ status: 'error', message });
  }
}
