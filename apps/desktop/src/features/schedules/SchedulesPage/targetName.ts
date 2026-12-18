import type { ScheduleReportTarget } from "@ez-assistant/protocol";
import { useRootStore } from "../../../stores/RootStoreContext";
import { isKnownReportTarget } from "./display";

/** 汇报目标的显示名：助理取助理列表中的名称，协作会话取会话标题；查不到时给出类别名。 */
export function useReportTargetName(): (target: ScheduleReportTarget | undefined) => string | null {
  const store = useRootStore();
  return (target) => {
    if (!isKnownReportTarget(target) || !target || target.kind === "none") return null;
    if (target.kind === "assistant") {
      return store.assistants.items.find((item) => item.assistant_id === target.assistant_id)?.name ?? "助理";
    }
    if (target.kind === "contact") return "联系人的接待";
    const title = store.projection.sessionSummary(target.session_id)?.title;
    return title ? "会话「" + title + "」" : "协作会话";
  };
}
