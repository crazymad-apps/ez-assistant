CREATE TABLE assistant_collab_chains (
  chain_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(chain_id)) > 0),
  paused_at_ms INTEGER,
  paused_reason TEXT CHECK(paused_reason IS NULL OR paused_reason IN ('assistants','round_trips','messages')),
  CHECK ((paused_at_ms IS NULL) = (paused_reason IS NULL))
) STRICT;

CREATE TABLE assistant_collab_messages (
  message_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(message_id)) > 0),
  chain_id TEXT NOT NULL REFERENCES assistant_collab_chains(chain_id),
  kind TEXT NOT NULL CHECK(kind IN ('request','reply')),
  from_assistant_id TEXT NOT NULL,
  to_assistant_id TEXT NOT NULL,
  in_reply_to TEXT REFERENCES assistant_collab_messages(message_id),
  source_receipt TEXT NOT NULL UNIQUE,      -- 发送方 Session/Run/Tool Call 摘要
  target_input_id TEXT NOT NULL,            -- 目标主控的输入
  summary TEXT NOT NULL,                    -- 请求正文前 200 字，供答复回带
  created_at_ms INTEGER NOT NULL,
  CHECK (from_assistant_id <> to_assistant_id),
  CHECK ((kind = 'reply') = (in_reply_to IS NOT NULL))
) STRICT;
CREATE INDEX assistant_collab_messages_chain ON assistant_collab_messages(chain_id, created_at_ms);
CREATE INDEX assistant_collab_messages_to ON assistant_collab_messages(to_assistant_id, kind);

-- 同一目标会话按 Blob 去重，不同来源回执可以指向同一个实际附件。
CREATE TABLE assistant_file_imports (
  import_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(import_id)) > 0),
  attachment_id TEXT NOT NULL REFERENCES attachments(attachment_id) ON DELETE CASCADE
) STRICT;
CREATE INDEX assistant_file_imports_attachment ON assistant_file_imports(attachment_id);
