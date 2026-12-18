import { useEffect, useState } from 'react';
import type {
  ModelParameters,
  ModelSelection,
  ReasoningEffortKey,
  ReasoningEffortOptionSnapshot,
} from '@ez-assistant/protocol';
import type { SettingsCascadeCategory } from '../../../components/SettingsCascadePopover';
import type { RuntimeClient } from '../../../runtime-client/RuntimeClient';
import { useRootStore } from '../../../stores/RootStoreContext';

const effort_keys: readonly ReasoningEffortKey[] = ['low', 'medium', 'high', 'xhigh', 'max'];

/** 草稿与助理没有 SessionView，菜单从 Runtime 的生效配置读取档位，复用模板与固定配置优先级。 */
export function useModelEfforts(
  selection: ModelSelection | null,
  open: boolean,
  /** 省略时使用当前会话所在的 Runtime；助理固定使用本机 Runtime。 */
  target?: Readonly<{ client: RuntimeClient | null; connected: boolean }>,
): readonly ReasoningEffortOptionSnapshot[] {
  const store = useRootStore();
  const client = target ? target.client : store.runtime_client;
  const provider_id = selection?.provider_instance_id;
  const model_id = selection?.model_id;
  const source = selection?.source ?? "local";
  const model_key = JSON.stringify([client?.target_device, source, provider_id, model_id]);
  const [loaded, setLoaded] = useState<{ key: string; options: ReasoningEffortOptionSnapshot[] } | null>(null);
  const connected = target ? target.connected : store.connection.state === 'connected';

  useEffect(() => {
    if (!open || !provider_id || !model_id || !connected) return;
    const controller = new AbortController();
    setLoaded(null);
    if (!client) return;
    void client.command({ type: "get_model_configuration", payload: { source, provider_instance_id: provider_id, model_id, origin: "online" } }, { signal: controller.signal })
      .then(({ payload: { parameters } }) => {
        if (controller.signal.aborted) return;
        const options = effortOptions(parameters);
        setLoaded({ key: model_key, options });
      })
      .catch((error: unknown) => {
        if (!controller.signal.aborted)
          store.showInteractionError(error instanceof Error ? error.message : '读取模型强度失败，请重新打开菜单重试。');
      });
    return () => controller.abort();
  }, [store, client, open, source, provider_id, model_id, model_key, connected]);

  return loaded?.key === model_key && connected ? loaded.options : [];
}

function effortOptions(parameters: ModelParameters): ReasoningEffortOptionSnapshot[] {
  const enabled =
    parameters.reasoning === 'supported' &&
    (parameters.reasoning_mode === 'optional' || parameters.reasoning_mode === 'always');
  return enabled
    ? effort_keys
        .filter((key) => Boolean(parameters.reasoning_efforts?.[key]?.trim()))
        .map((key) => ({ key, label: key }))
    : [];
}

/** 模型菜单里的“推理强度”分类；模型没有可选档位时不显示。 */
export function effortCategories(
  effort: ReasoningEffortKey | null,
  options: readonly ReasoningEffortOptionSnapshot[],
  on_change: (effort: ReasoningEffortKey | null) => Promise<boolean>,
): SettingsCascadeCategory[] {
  if (options.length === 0) return [];
  return [{
    id: 'effort',
    separator_before: true,
    label: '推理强度',
    selected: effort ?? 'default',
    value_label: effort ? (options.find((option) => option.key === effort)?.label ?? effort) : '默认',
    options: [
      { value: 'default', label: '默认' },
      ...options.map((option) => ({ value: option.key, label: option.label })),
    ],
    on_select: (value) => on_change(value === 'default' ? null : (value as ReasoningEffortKey)),
  }];
}
