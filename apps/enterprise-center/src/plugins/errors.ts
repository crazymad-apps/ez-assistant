import { CenterError } from '../errors.js';
import type { PackageDiagnostic } from '../contracts/error.js';

const MAX_DIAGNOSTICS = 20;

const messages = {
  PLUGIN_NOT_FOUND: '插件不存在。',
  PLUGIN_UNPUBLISHED: '插件尚未上架。',
  PLUGIN_DEPRECATED: '插件已下架。',
  PLUGIN_NAME_CONFLICTS_WITH_SHARED: '该插件编码与平台共享插件重名，请更换编码或使用平台共享版本。',
  PLUGIN_NAME_CONFLICTS_WITH_PRIVATE: '目标组织已存在同名私有插件，无法直接覆盖授权。',
  PLUGIN_VERSION_IMMUTABLE: '已发布或已撤回的版本禁止同版本号覆盖，请递增版本号后上传。',
  PLUGIN_VERSION_NOT_FOUND: '插件版本不存在。',
  PLUGIN_VERSION_STATE_INVALID: '当前版本状态不支持该操作。',
  PLUGIN_DELETE_BLOCKED: '插件仍被智能体或组织引用，无法删除。',
  PLUGIN_ICON_NOT_FOUND: '插件图标不存在。',
  PLUGIN_ICON_INVALID: '插件图标格式无效或不满足安全要求。',
  PLUGIN_PINNED_VERSION_UNAVAILABLE: '本组织锁定的插件版本当前不可用，请联系管理员调整版本策略。',
  PUBLISH_TOKEN_NOT_FOUND: '发布凭据不存在。',
  PUBLISH_TOKEN_SCOPE_DENIED: '发布凭据无权操作该插件或作用域。',
  PRECONDITION_REQUIRED: '请先读取最新插件信息后再提交。',
  CONFIG_CHANGED: '插件信息已变化，请重新读取后对照修改。',
  PACKAGE_CHANGED: '插件版本的当前包已变化，请重新选择。',
  PLATFORM_UNSUPPORTED: '没有支持目标平台的版本。',
  HOST_VERSION_UNSUPPORTED: '没有兼容目标 Host 版本的插件包。',
  CAPABILITY_MISSING: '没有包含所需能力的插件包。',
  PACKAGE_INVALID: '插件包结构或内容无效。',
  PACKAGE_TOO_LARGE: '插件包超过大小或条目限制。',
  PACKAGE_BUSY: '同时处理的插件包过多，请稍后重试。',
  PACKAGE_STORAGE_UNAVAILABLE: '插件包存储暂时不可用。',
  PACKAGE_UNAVAILABLE: '插件包文件不可用。',
  PACKAGE_RESULT_UNKNOWN: '发布结果无法确认，请重新读取插件版本。',
  PACKAGE_TIMEOUT: '插件包传输或校验超时。',
  PACKAGE_CANCELLED: '插件包上传已中断。',
} as const;

export type PluginErrorCode = keyof typeof messages;

function sanitizeLine(value: string, max: number): string {
  const clean = Array.from(value)
    .filter(ch => {
      const code = ch.codePointAt(0) ?? 0;
      return code >= 32 && code !== 127;
    })
    .join('')
    .trim();
  return [...clean].slice(0, max).join('');
}

function normalizeDiagnostics(items?: readonly PackageDiagnostic[]): PackageDiagnostic[] | undefined {
  if (!items || items.length === 0) return undefined;
  return items.slice(0, MAX_DIAGNOSTICS).map(item => ({
    code: sanitizeLine(item.code, 64) || 'PACKAGE_INVALID',
    ...(item.path ? { path: sanitizeLine(item.path, 256) } : {}),
    message: sanitizeLine(item.message, 512) || '插件包校验失败。',
  }));
}

export class PluginError extends CenterError {
  readonly diagnostics?: PackageDiagnostic[];

  constructor(readonly status: number, code: PluginErrorCode, diagnostics?: readonly PackageDiagnostic[]) {
    super(code, messages[code]);
    this.diagnostics = normalizeDiagnostics(diagnostics);
  }
}

export class DiagnosticCollector {
  private readonly items: PackageDiagnostic[] = [];

  add(code: string, message: string, path?: string): void {
    if (this.items.length >= MAX_DIAGNOSTICS) return;
    this.items.push(path ? { code, path, message } : { code, message });
  }

  get hasErrors(): boolean {
    return this.items.length > 0;
  }

  list(): PackageDiagnostic[] {
    return [...this.items];
  }

  throwIfAny(): void {
    if (this.items.length > 0) throw invalidPackage(this.items);
  }
}

export const invalidPackage = (diagnostics?: readonly PackageDiagnostic[]) =>
  new PluginError(400, 'PACKAGE_INVALID', diagnostics);

export const invalidAt = (code: string, message: string, path?: string) =>
  invalidPackage([path ? { code, path, message } : { code, message }]);

export const oversizedPackage = (diagnostics?: readonly PackageDiagnostic[]) =>
  new PluginError(413, 'PACKAGE_TOO_LARGE', diagnostics);
