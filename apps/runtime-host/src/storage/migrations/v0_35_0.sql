-- v0.35.0：助理外部渠道连接、联系人接待、IM 消息的来源／目标渠道与外部投递分段，
-- 以及助理能力白名单拆分。旧消息 channel_platform、contact_id 为 NULL 即内置 IM 的主人私聊。

CREATE TABLE assistant_channels (
  channel_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(channel_id)) > 0),
  assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id),
  platform TEXT NOT NULL CHECK(platform IN ('dingtalk')),
  app_id TEXT NOT NULL CHECK(length(trim(app_id)) > 0),        -- 钉钉 Client ID
  app_secret TEXT NOT NULL CHECK(length(app_secret) > 0),       -- 只进不出
  owner_account TEXT,                                           -- 钉钉 senderStaffId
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

-- 联系人：某助理在某渠道连接上的一个本组织账号。断开连接只停用，联系人随删除助理清理。
CREATE TABLE assistant_contacts (
  contact_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(contact_id)) > 0),
  channel_id TEXT NOT NULL REFERENCES assistant_channels(channel_id),
  assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id),
  account TEXT NOT NULL CHECK(length(trim(account)) > 0),       -- 钉钉 senderStaffId
  display_name TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL,
  UNIQUE(channel_id, account)
) STRICT;
CREATE INDEX assistant_contacts_assistant ON assistant_contacts(assistant_id);

-- 接待会话是带联系人的主控；其工作会话同样带联系人。主人的主控即联系人为空的那一个。
ALTER TABLE sessions ADD COLUMN contact_id TEXT REFERENCES assistant_contacts(contact_id);
DROP INDEX sessions_assistant_controller;
CREATE UNIQUE INDEX sessions_assistant_controller
  ON sessions(assistant_id, IFNULL(contact_id, '')) WHERE role = 'controller' AND assistant_id IS NOT NULL;

-- 重建 IM 消息表：发送方增加联系人，记录所属联系人；同时并入外部渠道列。
-- 主人来信表示来源平台，助理发布表示冻结的目标平台；平台消息 ID 只用于外部来信与引用映射。
CREATE TABLE assistant_chat_messages_v035 (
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
  channel_platform TEXT CHECK(channel_platform IS NULL OR channel_platform IN ('dingtalk')),
  channel_message_id TEXT,
  CHECK ((sender IN ('owner', 'contact')) = (client_idempotency_key IS NOT NULL)),
  CHECK ((sender = 'assistant') = (source_tool_call_id IS NOT NULL)),
  CHECK (sender <> 'contact' OR contact_id IS NOT NULL),
  CHECK (sender <> 'owner' OR contact_id IS NULL),
  CHECK (owner_failed = 0 OR sender IN ('owner', 'contact')),
  UNIQUE(assistant_id, client_idempotency_key),
  UNIQUE(assistant_id, source_tool_call_id)
) STRICT;
INSERT INTO assistant_chat_messages_v035(
  sequence, message_id, assistant_id, sender, contact_id, body_text, reply_to_message_id,
  client_idempotency_key, controller_input_id, source_tool_call_id, created_at_ms,
  owner_failed, parts_json, channel_platform, channel_message_id)
SELECT sequence, message_id, assistant_id, sender, NULL, body_text, reply_to_message_id,
  client_idempotency_key, controller_input_id, source_tool_call_id, created_at_ms,
  owner_failed, parts_json, NULL, NULL
FROM assistant_chat_messages;
DROP TABLE assistant_chat_messages;
ALTER TABLE assistant_chat_messages_v035 RENAME TO assistant_chat_messages;
CREATE INDEX assistant_chat_messages_page ON assistant_chat_messages(assistant_id, sequence);
CREATE INDEX assistant_chat_pending ON assistant_chat_messages(assistant_id, sequence)
  WHERE sender = 'owner' AND controller_input_id IS NULL;
CREATE INDEX assistant_chat_contact_pending ON assistant_chat_messages(assistant_id, sequence)
  WHERE sender = 'contact' AND controller_input_id IS NULL;
CREATE INDEX assistant_chat_contact_page ON assistant_chat_messages(assistant_id, contact_id, sequence);
CREATE INDEX assistant_chat_channel_message
  ON assistant_chat_messages(assistant_id, channel_platform, channel_message_id)
  WHERE channel_message_id IS NOT NULL;

-- 外部投递分段：发布事务中冻结，此后只更新状态与回执。
CREATE TABLE assistant_chat_deliveries (
  message_id TEXT NOT NULL REFERENCES assistant_chat_messages(message_id),
  fragment_index INTEGER NOT NULL CHECK(fragment_index >= 0),
  part_start INTEGER NOT NULL CHECK(part_start >= 0),
  part_end INTEGER NOT NULL CHECK(part_end > part_start),
  kind TEXT NOT NULL CHECK(kind IN ('text','image','markdown','file')),
  state TEXT NOT NULL CHECK(state IN ('pending','attempting','accepted','failed','unknown')),
  attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
  error_code TEXT,
  remote_receipt TEXT,
  updated_at_ms INTEGER NOT NULL,
  PRIMARY KEY(message_id, fragment_index)
) STRICT;
CREATE INDEX assistant_chat_deliveries_open
  ON assistant_chat_deliveries(state) WHERE state IN ('pending','attempting');

-- 能力白名单按协作模式拆为独立 MCP、独立 Skill、插件三项：原引用中无插件的进 MCP 白名单，
-- 带插件的按插件整体放行。v0.34.0 中 Skill 与卡片不受限，补全需要当前 Skill 与插件目录，
-- 由 Runtime 首次启动时按标记一次性完成。
UPDATE assistants SET capabilities_json = json_set(
  json_remove(capabilities_json, '$.mcp_allowlist'),
  '$.mcp_allowlist', json((
    SELECT json_group_array(json_extract(value, '$.name'))
    FROM json_each(assistants.capabilities_json, '$.mcp_allowlist')
    WHERE json_extract(value, '$.plugin') IS NULL)),
  '$.skill_allowlist', json('[]'),
  '$.plugin_allowlist', json((
    SELECT json_group_array(DISTINCT json_extract(value, '$.plugin'))
    FROM json_each(assistants.capabilities_json, '$.mcp_allowlist')
    WHERE json_extract(value, '$.plugin') IS NOT NULL)));
CREATE TABLE assistant_capability_backfill (
  assistant_id TEXT PRIMARY KEY NOT NULL REFERENCES assistants(assistant_id)
) STRICT;
INSERT INTO assistant_capability_backfill(assistant_id) SELECT assistant_id FROM assistants;
