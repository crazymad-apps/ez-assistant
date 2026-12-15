import type { AssistantChannelPlatform, AssistantChannelSnapshot, AssistantChannelStatus } from '@ez-assistant/protocol';

/** 平台展示名；新增平台时在此补充。`device` 只出现在消息标注中，不能连接。 */
export const platformName: Record<AssistantChannelPlatform, string> = { dingtalk: '钉钉', feishu: '飞书', device: '语音终端' };

/** 可以用应用凭据连接的平台。 */
export type ConnectablePlatform = Exclude<AssistantChannelPlatform, 'device'>;
export const connectablePlatforms: ConnectablePlatform[] = ['dingtalk', 'feishu'];

export type ChannelTone = 'success' | 'active' | 'danger' | 'muted';

export const channelStatus: Record<AssistantChannelStatus, { label: string; tone: ChannelTone }> = {
  connected: { label: '已连接', tone: 'success' },
  connecting: { label: '连接中', tone: 'active' },
  network_error: { label: '网络异常，重连中', tone: 'danger' },
  credentials_invalid: { label: '凭据失效，请断开后更新凭据', tone: 'danger' },
  stopped: { label: '已断开', tone: 'muted' },
};

/** 手动连接所需的后台入口与操作说明。 */
export const platformSetup: Record<
  ConnectablePlatform,
  { console_url: string; guide: string; id_label: string; secret_label: string }
> = {
  dingtalk: {
    console_url: 'https://open-dev.dingtalk.com/',
    guide: '创建企业内部应用，添加机器人并选择 Stream 模式，然后填入应用凭证。',
    id_label: 'Client ID',
    secret_label: 'Client Secret',
  },
  feishu: {
    console_url: 'https://open.feishu.cn/app',
    guide: '创建企业自建应用并添加机器人，开通私聊消息、群聊 @ 消息、群信息、发送消息、消息资源和用户基本信息权限，填入应用凭证。连接后回到后台，把事件订阅方式设为长连接，并订阅接收消息事件。',
    id_label: 'App ID',
    secret_label: 'App Secret',
  },
};

function clock(ms: number) {
  const at = new Date(ms);
  const today = new Date();
  const time = String(at.getHours()).padStart(2, '0') + ':' + String(at.getMinutes()).padStart(2, '0');
  if (at.toDateString() === today.toDateString()) return '今天 ' + time;
  return at.getMonth() + 1 + '月' + at.getDate() + '日 ' + time;
}

/** 最近一次断开与恢复；从未断开时不展示，帮助主人判断断线期间是否可能漏收来信。 */
export function connectionHistory(channel: AssistantChannelSnapshot) {
  if (channel.last_disconnected_at_ms === null) return '';
  const lost = '最近断开 ' + clock(channel.last_disconnected_at_ms);
  const restored = channel.last_connected_at_ms;
  return restored !== null && restored >= channel.last_disconnected_at_ms
    ? lost + '，' + clock(restored) + ' 恢复'
    : lost;
}
