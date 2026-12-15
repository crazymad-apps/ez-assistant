-- 去掉两张表对平台取值的限制：平台由 Rust 解析时校验，以后增加平台不必再重建表。其余结构与数据不变。

CREATE TABLE assistant_channels_v2 (
  channel_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(channel_id)) > 0),
  assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id),
  platform TEXT NOT NULL,
  app_id TEXT NOT NULL CHECK(length(trim(app_id)) > 0),        -- 平台应用标识
  app_secret TEXT NOT NULL CHECK(length(app_secret) > 0),       -- 只进不出
  owner_account TEXT,                                           -- 平台用户标识
  owner_display_name TEXT,
  owner_bound_at_ms INTEGER,
  reception_json TEXT CHECK(reception_json IS NULL OR json_valid(reception_json)),  -- NULL 为默认（关闭接待）
  stopped_at_ms INTEGER,                                        -- 非 NULL 表示已断开（停用），行与凭据保留
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL,
  CHECK ((owner_account IS NULL) = (owner_bound_at_ms IS NULL)),
  CHECK ((owner_account IS NULL) = (owner_display_name IS NULL)),
  UNIQUE(assistant_id, platform),
  UNIQUE(platform, app_id)
) STRICT;
INSERT INTO assistant_channels_v2(
  channel_id, assistant_id, platform, app_id, app_secret, owner_account, owner_display_name,
  owner_bound_at_ms, reception_json, stopped_at_ms, created_at_ms, updated_at_ms)
SELECT channel_id, assistant_id, platform, app_id, app_secret, owner_account, owner_display_name,
  owner_bound_at_ms, reception_json, stopped_at_ms, created_at_ms, updated_at_ms
FROM assistant_channels;
DROP TABLE assistant_channels;
ALTER TABLE assistant_channels_v2 RENAME TO assistant_channels;

CREATE TABLE assistant_chat_messages_v2 (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  message_id TEXT NOT NULL UNIQUE CHECK(length(trim(message_id)) > 0),
  assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id),
  sender TEXT NOT NULL CHECK(sender IN ('owner', 'contact', 'assistant')),
  contact_id TEXT REFERENCES assistant_contacts(contact_id),   -- NULL 为主人私聊
  body_text TEXT NOT NULL,
  reply_to_message_id TEXT REFERENCES assistant_chat_messages(message_id),
  client_idempotency_key TEXT,     -- 人类一侧来信：客户端提交 key 或平台消息去重键
  controller_input_id TEXT,        -- 人类一侧来信：转交主控后的输入 ID
  source_tool_call_id TEXT,        -- 助理发布：发布工具调用 ID
  created_at_ms INTEGER NOT NULL,
  owner_failed INTEGER NOT NULL DEFAULT 0 CHECK(owner_failed IN (0,1)),
  parts_json TEXT,
  channel_platform TEXT,
  channel_message_id TEXT,
  CHECK ((sender IN ('owner', 'contact')) = (client_idempotency_key IS NOT NULL)),
  CHECK ((sender = 'assistant') = (source_tool_call_id IS NOT NULL)),
  CHECK (sender <> 'contact' OR contact_id IS NOT NULL),
  CHECK (sender <> 'owner' OR contact_id IS NULL),
  CHECK (owner_failed = 0 OR sender IN ('owner', 'contact')),
  UNIQUE(assistant_id, client_idempotency_key),
  UNIQUE(assistant_id, source_tool_call_id)
) STRICT;
INSERT INTO assistant_chat_messages_v2(
  sequence, message_id, assistant_id, sender, contact_id, body_text, reply_to_message_id,
  client_idempotency_key, controller_input_id, source_tool_call_id, created_at_ms,
  owner_failed, parts_json, channel_platform, channel_message_id)
SELECT sequence, message_id, assistant_id, sender, contact_id, body_text, reply_to_message_id,
  client_idempotency_key, controller_input_id, source_tool_call_id, created_at_ms,
  owner_failed, parts_json, channel_platform, channel_message_id
FROM assistant_chat_messages;
DROP TABLE assistant_chat_messages;
ALTER TABLE assistant_chat_messages_v2 RENAME TO assistant_chat_messages;
CREATE INDEX assistant_chat_messages_page ON assistant_chat_messages(assistant_id, sequence);
CREATE INDEX assistant_chat_pending ON assistant_chat_messages(assistant_id, sequence)
  WHERE sender = 'owner' AND controller_input_id IS NULL;
CREATE INDEX assistant_chat_contact_pending ON assistant_chat_messages(assistant_id, sequence)
  WHERE sender = 'contact' AND controller_input_id IS NULL;
CREATE INDEX assistant_chat_contact_page ON assistant_chat_messages(assistant_id, contact_id, sequence);
CREATE INDEX assistant_chat_channel_message
  ON assistant_chat_messages(assistant_id, channel_platform, channel_message_id)
  WHERE channel_message_id IS NOT NULL;
