import type {
  ModelSelection,
  ProviderSummary,
  ReasoningEffortKey,
  ReasoningEffortOptionSnapshot,
} from "@ez-assistant/protocol";
import { effortCategories, ModelPicker } from "../../settings";

type ModelSettingsPopoverProps = Readonly<{
  disabled: boolean;
  effort: ReasoningEffortKey | null;
  effort_options: readonly ReasoningEffortOptionSnapshot[];
  initial_category: "model" | "effort" | null;
  model_display_name: string;
  selection: ModelSelection | null;
  providers: readonly ProviderSummary[];
  model_switch_disabled_reason?: string;
  on_effort_change: (effort: ReasoningEffortKey | null) => Promise<boolean>;
  on_model_change: (selection: ModelSelection | null) => Promise<boolean>;
  on_open_change: (open: boolean) => void;
  open: boolean;
  trigger_class_name: string;
}>;

export function ModelSettingsPopover(props: ModelSettingsPopoverProps) {
  return (
    <ModelPicker source="conversation"
      title="模型设置" label={props.model_display_name}
      providers={props.providers} selection={props.selection} follow_default
      additional_categories={effortCategories(props.effort, props.effort_options, props.on_effort_change)}
      disabled={props.disabled} disabled_reason={props.model_switch_disabled_reason}
      initial_category={props.initial_category === "effort" ? "effort" : null}
      onOpenChange={props.on_open_change} onSelect={props.on_model_change}
      open={props.open} trigger_class_name={props.trigger_class_name}
    />
  );
}
