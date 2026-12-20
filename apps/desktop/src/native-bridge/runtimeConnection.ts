import type { HostAccessCommand, HostAccessStatus, HostMode, HostOrganizationSelection, HostOrganizationSwitchRequest, HostOrganizationSwitchResult, RuntimeHostCapabilities } from "@ez-assistant/protocol";
import { invoke, type InvokeArgs, type InvokeOptions } from "@tauri-apps/api/core";
import type { RuntimeBootstrap } from "./runtimeBootstrap";

let binding_id: string | null = null;
let local_target = true;
export function isLocalRuntimeTarget(): boolean { return local_target; }
export function captureRuntimeBinding(): string | null { return binding_id; }
export function clearRuntimeBinding(): void { binding_id = null; }

/** 原生凭据不在 UI 中持久化；该不透明标识只用于拒绝旧请求。 */
export async function beginRuntimeConnection(options?: Readonly<{ clearSaved?: boolean }>): Promise<string> {
  binding_id = null;
  return options?.clearSaved
    ? invoke<string>("begin_runtime_connection", { clearSaved: true })
    : invoke<string>("begin_runtime_connection");
}
export async function connectRuntimeTarget(
  binding: string, origin: string | null, password: string, remember: boolean, username = "",
  selection?: { selectionToken: string; organizationId: string },
): Promise<{ bootstrap: RuntimeBootstrap | null; organization_selection?: HostOrganizationSelection | null; warning: string | null }> {
  const result = await invoke<{ bootstrap: RuntimeBootstrap | null; organization_selection?: HostOrganizationSelection | null; warning: string | null }>(
    "connect_runtime_target", { bindingId: binding, origin, password, remember, username, ...selection },
  );
  return { ...result, bootstrap: result.bootstrap && { ...result.bootstrap, binding_id: binding, target_kind: origin === null ? "local" : "remote" } };
}
export function activateRuntimeBinding(bootstrap: RuntimeBootstrap): void {
  binding_id = bootstrap.binding_id ?? null;
  local_target = bootstrap.target_kind !== "remote";
}
export async function refreshRuntimeConnection(bootstrap: RuntimeBootstrap): Promise<RuntimeBootstrap> {
  const result = await invoke<RuntimeBootstrap>("refresh_runtime_connection", { bindingId: bootstrap.binding_id });
  return { ...result, binding_id: bootstrap.binding_id, target_kind: bootstrap.target_kind };
}
export async function switchRuntimeOrganization(request: HostOrganizationSwitchRequest, source: RuntimeBootstrap) {
  const reply = await invokeRuntime<{ result: HostOrganizationSwitchResult; bootstrap: RuntimeBootstrap | null; binding_id: string | null }>(
    "switch_runtime_organization", { request }, undefined, source.binding_id ?? null,
  );
  return {
    result: reply.result,
    bootstrap: reply.bootstrap && reply.binding_id ? { ...reply.bootstrap, binding_id: reply.binding_id, target_kind: source.target_kind } : null,
  };
}
export function rememberedRuntimePassword(origin: string): Promise<string | null> {
  return invoke("remembered_runtime_password", { origin });
}
export function openRuntimeWeb(): Promise<void> { return invokeRuntime("open_runtime_web"); }

export async function invokeRuntime<T>(command: string, args?: InvokeArgs, options?: InvokeOptions, owner = binding_id): Promise<T> {
  if (owner !== binding_id) throw new Error("连接目标已切换，请重新操作。");
  const result = await invoke<T>(command, args, owner ? { ...options, headers: { ...options?.headers, "x-ez-runtime-binding": owner } } : options);
  if (owner !== binding_id) throw new Error("连接目标已切换，已丢弃旧操作结果。");
  return result;
}

export function probeRuntimeTarget(origin: string): Promise<RuntimeHostCapabilities> {
  return invoke("probe_runtime_target", { origin });
}

export function prepareDesktopUpdate(binding: string, origin: string | null): Promise<void> {
  return invoke("prepare_desktop_update", { bindingId: binding, origin });
}
export async function restoreRuntimeConnection(options?: Readonly<{ allowDiskRestore?: boolean }>): Promise<RuntimeBootstrap | null> {
  return options?.allowDiskRestore
    ? invoke("restore_runtime_connection", { allowDiskRestore: true })
    : invoke("restore_runtime_connection");
}

/** 本机 IPC 投影；保存值来自 HostAccessStatus，运行中身份不能用于覆盖编辑值。 */
export type LocalHostStatus = HostAccessStatus & {
  instance_id: string;
  current_mode: HostMode;
  current_center_url: string | null;
};
export function manageLocalHost(command: HostAccessCommand, expected_instance_id?: string): Promise<LocalHostStatus> {
  return invoke("manage_local_host", { command, expectedInstanceId: expected_instance_id });
}
