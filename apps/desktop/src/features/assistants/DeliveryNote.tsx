import type { AssistantChatMessage } from '@ez-assistant/protocol';
import { Tooltip } from '../../components/Tooltip';
import { deliveryIssues, deliveryLabel } from './deliveryText';

/**
 * 发往外部渠道的助理消息：标注去向与投递结果。内置 IM 只是静默留档，
 * 结果来自 Runtime 的投递汇总，前端不推断成功。
 */
export function DeliveryNote({ message, channel }: { readonly message: AssistantChatMessage; readonly channel: string }) {
  const label = deliveryLabel(message, channel);
  const issues = deliveryIssues(message.delivery);
  if (!issues.length) return <small>{label}</small>;
  return (
    <Tooltip content={issues.join('\n')}>
      <small tabIndex={0} data-tone="danger">
        {label}
      </small>
    </Tooltip>
  );
}
