import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { RuntimeBootstrap } from "./runtimeBootstrap";

export type DesktopPlatform = "macos" | "linux" | "windows" | "unsupported";
export type DesktopLifecycleIntent = "quit_desktop" | "stop_runtime" | "restart_runtime";
export type NativeRuntimeState =
  | "connecting"
  | "connected"
  | "reconnecting"
  | "disconnected"
  | "stopping"
  | "restarting"
  | "stopped";
export type NativeRuntimeMutationEvent =
  | Readonly<{ phase: "preparing"; kind: "stop" | "restart" }>
  | Readonly<{ phase: "finished"; kind: "stop" | "restart"; succeeded: boolean }>;

export async function getDesktopPlatform(): Promise<DesktopPlatform> {
  if (!isTauri()) return "unsupported";
  return invoke<DesktopPlatform>("desktop_platform");
}

export async function listenDesktopLifecycleIntents(
  listener: (intent: DesktopLifecycleIntent) => void,
): Promise<UnlistenFn> {
  if (!isTauri()) return () => undefined;
  return listen<DesktopLifecycleIntent>("desktop://lifecycle-intent", (event) => listener(event.payload));
}

export async function listenNativeRuntimeMutations(
  listener: (event: NativeRuntimeMutationEvent) => void,
): Promise<UnlistenFn> {
  if (!isTauri()) return () => undefined;
  return listen<NativeRuntimeMutationEvent>("desktop://native-runtime-mutation", (event) => {
    listener(event.payload);
  });
}

export async function takePendingDesktopLifecycleIntent(): Promise<DesktopLifecycleIntent | null> {
  if (!isTauri()) return null;
  return invoke<DesktopLifecycleIntent | null>("take_pending_desktop_lifecycle_intent");
}

export async function updateNativeRuntimeState(
  state: NativeRuntimeState,
): Promise<void> {
  if (!isTauri()) return;
  await invoke("update_native_runtime_state", { state });
}

export async function stopNativeRuntime(): Promise<void> {
  if (!isTauri()) return;
  await invoke("stop_runtime");
}

/** 已确认的 Host 保存事实；普通生命周期重启省略此项。 */
export type ExpectedHostConfiguration = { instance_id: string; revision: string | null };
export async function restartNativeRuntime(expected?: ExpectedHostConfiguration): Promise<RuntimeBootstrap | null> {
  if (!isTauri()) return null;
  return expected
    ? invoke<RuntimeBootstrap>("restart_runtime", { expected })
    : invoke<RuntimeBootstrap>("restart_runtime");
}

export async function quitDesktopClient(): Promise<void> {
  if (!isTauri()) return;
  await invoke("quit_desktop");
}

export async function minimizeDesktopWindow(): Promise<void> {
  if (!isTauri()) return;
  await invoke("minimize_desktop_window");
}

export async function toggleMaximizeDesktopWindow(): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>("toggle_maximize_desktop_window");
}

export async function isDesktopWindowMaximized(): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>("is_desktop_window_maximized");
}

export async function listenDesktopWindowMaximized(
  listener: (maximized: boolean) => void,
): Promise<UnlistenFn> {
  if (!isTauri()) return () => undefined;
  return listen<boolean>("desktop://window-maximized", (event) => listener(event.payload));
}

export async function isDesktopWindowFullscreen(): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>("is_desktop_window_fullscreen");
}

export async function listenDesktopWindowFullscreen(
  listener: (fullscreen: boolean) => void,
): Promise<UnlistenFn> {
  if (!isTauri()) return () => undefined;
  return listen<boolean>("desktop://window-fullscreen", (event) => listener(event.payload));
}

export async function requestDesktopClose(): Promise<void> {
  if (!isTauri()) return;
  await invoke("request_desktop_close");
}
