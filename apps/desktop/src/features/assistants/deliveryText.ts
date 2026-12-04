import type { AssistantChatDelivery, AssistantChatDeliveryState, AssistantChatMessage } from '@ez-assistant/protocol';
import { platformName } from './AssistantInfoPanel/ChannelsSection/display';

const stateText: Record<AssistantChatDeliveryState, string> = {
  pending: '正在发往',
  accepted: '已发往',
  partial: '部分未送达',
  failed: '未能发往',
  unknown: '结果未知',
};

const issueText: Record<string, string> = {
  file_too_large: '文件超过平台大小限制',
  file_empty: '文件为空',
  channel_removed: '渠道已断开',
  recipient_rejected: '平台拒收',
  rate_limited: '发送过于频繁',
  unknown: '已发出但未拿到结果',
};

/** 气泡下的投递说明：去向与汇总状态。 */
export function deliveryLabel(message: AssistantChatMessage) {
  if (!message.channel) return '';
  const platform = platformName[message.channel];
  const state = message.delivery?.state ?? 'pending';
  if (state === 'pending' || state === 'accepted' || state === 'failed') return stateText[state] + platform;
  return platform + stateText[state];
}

/** 未送达内容的原因，一项一行；没有问题时为空。 */
export function deliveryIssues(delivery: AssistantChatDelivery | undefined) {
  return (delivery?.issues ?? []).map(
    (issue) => '第 ' + (issue.part_index + 1) + ' 项：' + (issueText[issue.code] ?? '发送失败（' + issue.code + '）'),
  );
}
