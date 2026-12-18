import { useCallback, useState } from "react";
import type { ScheduleReportTarget } from "@ez-assistant/protocol";
import { SelectionPopover, type SelectionOption } from "../../../components/SelectionPopover";
import type { RuntimeClient } from "../../../runtime-client/RuntimeClient";
import { isKnownReportTarget } from "./display";
import { useScheduleRead } from "./useScheduleRead";
import styles from "./index.module.scss";

type TargetKey = string;

function keyOf(target: ScheduleReportTarget): TargetKey {
  switch (target.kind) {
    case "none": return "none";
    case "session": return "session:" + target.session_id;
    case "assistant": return "assistant:" + target.assistant_id;
    case "contact": return "contact:" + target.assistant_id + ":" + target.contact_id;
  }
}

function targetOf(key: TargetKey): ScheduleReportTarget {
  if (key.startsWith("session:")) return { kind: "session", session_id: key.slice(8) };
  if (key.startsWith("assistant:")) return { kind: "assistant", assistant_id: key.slice(10) };
  return { kind: "none" };
}

const explanation: Record<ScheduleReportTarget["kind"], string> = {
  none: "结果只保存在定时任务页。",
  assistant: "结果交给该助理，由它判断是否继续处理或告诉你。",
  session: "结果会在该会话中整理成一条说明，不会执行工具。",
  contact: "结果交给接待该联系人的助理，由它判断是否告诉联系人。",
};

/**
 * 计划的汇报目标。两种模式下列出相同选项，只按当前模式调整分组顺序；
 * 不认识的目标类型（来自更新版本）只读展示，表单不可提交。
 */
export function ReportTargetField(props: Readonly<{
  client: RuntimeClient;
  value: ScheduleReportTarget;
  invalidated: boolean;
  assistant_first: boolean;
  on_change: (target: ScheduleReportTarget) => void;
}>) {
  const { client } = props;
  const [open, setOpen] = useState(false);
  const read = useCallback(async (signal: AbortSignal) => {
    const [assistants, sessions] = await Promise.all([
      client.command({ type: "list_assistants", payload: {} }, { signal }),
      client.command({ type: "list_sessions", payload: { filter: "active", offset: 0, limit: 50, query: null } }, { signal }),
    ]);
    return { assistants: assistants.payload.assistants, sessions: sessions.payload.sessions };
  }, [client]);
  const targets = useScheduleRead(read, 0, 0);
  if (!isKnownReportTarget(props.value)) {
    return <div className={styles.report_field}>
      <span className={styles.report_label}>汇报目标</span>
      <p className={styles.report_unknown}>此汇报目标需要更新客户端</p>
    </div>;
  }
  const assistant_options: SelectionOption<TargetKey>[] = (targets.value?.assistants ?? []).map((item) => ({
    value: "assistant:" + item.assistant_id, label: item.name, description: "助理",
  }));
  const session_options: SelectionOption<TargetKey>[] = (targets.value?.sessions ?? [])
    .filter((session) => session.role === "standard")
    .map((session) => ({ value: "session:" + session.session_id, label: session.title, description: "协作会话" }));
  const options: SelectionOption<TargetKey>[] = [
    { value: "none", label: "不汇报" },
    ...(props.assistant_first ? [...assistant_options, ...session_options] : [...session_options, ...assistant_options]),
  ];
  const selected = keyOf(props.value);
  if (!options.some((option) => option.value === selected)) {
    options.push({
      value: selected,
      label: props.value.kind === "assistant" ? "助理（当前不可用）" : "协作会话（不在最近列表中）",
    });
  }
  return <div className={styles.report_field} data-invalidated={props.invalidated || undefined}>
    <span className={styles.report_label}>汇报目标</span>
    <SelectionPopover aria_label="汇报目标" trigger_variant="field" content_width="trigger" selected={selected}
      options={options} open={open} on_open_change={setOpen} on_select={(key) => props.on_change(targetOf(key))} />
    {props.invalidated
      ? <p className={styles.report_warning} role="status">原汇报目标已失效，请重新选择。</p>
      : <p className={styles.hint}>{explanation[props.value.kind]}</p>}
    {targets.error && <p className={styles.hint} role="alert">读取可选目标失败：{targets.error}</p>}
  </div>;
}
