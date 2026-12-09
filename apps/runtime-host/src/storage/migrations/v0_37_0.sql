-- v0.37.0：语音终端归属助理；助理的托管渠道；私聊消息记录终端。
-- 终端归属：NULL 为未归属。一台终端只有一行，天然只属于一个助理。
ALTER TABLE devices ADD COLUMN assistant_id TEXT REFERENCES assistants(assistant_id);
CREATE INDEX devices_assistant ON devices(assistant_id) WHERE assistant_id IS NOT NULL;
-- 托管渠道：NULL 为内置私聊；其余为 dingtalk、feishu 或 device:<device_id>。
ALTER TABLE assistants ADD COLUMN default_channel TEXT;
-- 终端消息（channel_platform = 'device'）对应的终端；其他消息为 NULL。
ALTER TABLE assistant_chat_messages ADD COLUMN channel_device_id TEXT;
