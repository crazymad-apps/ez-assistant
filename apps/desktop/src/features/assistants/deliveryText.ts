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
  unsupported_on_device: '终端只能播报文字',
  device_offline: '终端离线',
  device_removed: '终端已移出',
  device_busy: '终端繁忙',
  device_output_unavailable: '终端不能显示或播报',
  rate_limited: '发送过于频繁',
  unknown: '已发出但未拿到结果',
};

/** 消息所在渠道的名称：语音终端显示终端当前名称（找不到时用“语音终端”）。 */
export function channelName(message: AssistantChatMessage, terminals: ReadonlyMap<string, string>) {
  if (!message.channel) return '';
  if (message.channel === 'device' && message.channel_device_id) {
    return terminals.get(message.channel_device_id) ?? platformName.device;
  }
  return platformName[message.channel];
}

/** 气泡下的投递说明：去向与汇总状态。 */
export function deliveryLabel(message: AssistantChatMessage, platform = channelName(message, new Map())) {
  if (!message.channel) return '';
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
