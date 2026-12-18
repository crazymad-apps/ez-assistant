-- v0.37.2 F01：分身记忆按联系人或群归属，助理归属同时填写；已有记录为空，范围不变。
ALTER TABLE pinned_memories ADD COLUMN contact_id TEXT
    REFERENCES assistant_contacts(contact_id) ON DELETE CASCADE;
CREATE INDEX IF NOT EXISTS pinned_memories_contact ON pinned_memories(contact_id);
-- 每位联系人的分身记忆单独维护集合修订，供新增时的 CAS 使用。
ALTER TABLE assistant_contacts ADD COLUMN memory_revision INTEGER NOT NULL DEFAULT 0
    CHECK (memory_revision >= 0);
-- 分身对助理记忆的变更申请，等主人人工处理；处理后删除。
CREATE TABLE assistant_memory_requests (
  request_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(request_id)) > 0),
  assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id) ON DELETE CASCADE,
  contact_id TEXT NOT NULL REFERENCES assistant_contacts(contact_id) ON DELETE CASCADE,
  source_session_id TEXT NOT NULL,
  action TEXT NOT NULL CHECK (action IN ('create', 'update', 'delete')),
  target_memory_id TEXT,
  original_category TEXT,
  original_content TEXT,
  original_revision INTEGER CHECK (original_revision IS NULL OR original_revision > 0),
  proposed_category TEXT,
  proposed_content TEXT,
  reason TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  CHECK ((action = 'create' AND target_memory_id IS NULL AND original_revision IS NULL
          AND proposed_category IS NOT NULL AND proposed_content IS NOT NULL)
      OR (action = 'update' AND target_memory_id IS NOT NULL AND original_revision IS NOT NULL
          AND proposed_category IS NOT NULL AND proposed_content IS NOT NULL)
      OR (action = 'delete' AND target_memory_id IS NOT NULL AND original_revision IS NOT NULL
          AND proposed_category IS NULL AND proposed_content IS NULL))
) STRICT;
CREATE INDEX assistant_memory_requests_assistant
    ON assistant_memory_requests(assistant_id, created_at_ms);
