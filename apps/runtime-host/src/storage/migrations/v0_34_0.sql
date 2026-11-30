CREATE TABLE assistants (
  assistant_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(assistant_id)) > 0),
  name TEXT NOT NULL CHECK(length(trim(name)) > 0),
  model_selection_json TEXT CHECK(model_selection_json IS NULL OR (json_valid(model_selection_json) AND json_type(model_selection_json) = 'object')),
  specialist_agents_json TEXT NOT NULL CHECK(json_valid(specialist_agents_json) AND json_type(specialist_agents_json) = 'array'),
  capabilities_json TEXT NOT NULL CHECK(json_valid(capabilities_json) AND json_type(capabilities_json) = 'object'),
  avatar_blob_hash TEXT REFERENCES attachment_blobs(blob_hash),
  create_idempotency_key TEXT UNIQUE,
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL,
  deleting_at_ms INTEGER
) STRICT;

ALTER TABLE sessions ADD COLUMN assistant_id TEXT REFERENCES assistants(assistant_id);
CREATE UNIQUE INDEX sessions_assistant_controller
  ON sessions(assistant_id) WHERE role = 'controller' AND assistant_id IS NOT NULL;
CREATE INDEX sessions_assistant ON sessions(assistant_id) WHERE assistant_id IS NOT NULL;

CREATE TABLE assistant_chat_messages (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  message_id TEXT NOT NULL UNIQUE CHECK(length(trim(message_id)) > 0),
  assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id),
  sender TEXT NOT NULL CHECK(sender IN ('owner', 'assistant')),
  body_text TEXT NOT NULL,
  reply_to_message_id TEXT REFERENCES assistant_chat_messages(message_id),
  client_idempotency_key TEXT,     -- 主人来信：客户端提交 key
  controller_input_id TEXT,        -- 主人来信：转交主控后的输入 ID
  source_tool_call_id TEXT,        -- 助理发布：发布工具调用 ID
  created_at_ms INTEGER NOT NULL,
  CHECK ((sender = 'owner') = (client_idempotency_key IS NOT NULL)),
  CHECK ((sender = 'assistant') = (source_tool_call_id IS NOT NULL)),
  UNIQUE(assistant_id, client_idempotency_key),
  UNIQUE(assistant_id, source_tool_call_id)
) STRICT;
CREATE INDEX assistant_chat_messages_page ON assistant_chat_messages(assistant_id, sequence);

CREATE TABLE assistant_chat_files (
  file_id TEXT PRIMARY KEY NOT NULL,
  assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id),
  message_id TEXT REFERENCES assistant_chat_messages(message_id),  -- NULL 表示已上传、尚未随消息发送
  position INTEGER,
  original_name TEXT NOT NULL,
  blob_hash TEXT NOT NULL REFERENCES attachment_blobs(blob_hash),
  created_at_ms INTEGER NOT NULL,
  CHECK ((message_id IS NULL) = (position IS NULL)),
  UNIQUE(message_id, position)
) STRICT;
