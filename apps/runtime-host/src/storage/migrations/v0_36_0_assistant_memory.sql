-- 助理私有记忆：assistant_id 为空表示全局记忆，已有记录升级后都是全局记忆。
ALTER TABLE pinned_memories ADD COLUMN assistant_id TEXT
    REFERENCES assistants(assistant_id) ON DELETE CASCADE;
CREATE INDEX IF NOT EXISTS pinned_memories_assistant ON pinned_memories(assistant_id);
-- 每个助理的私有记忆单独维护集合修订，供新增时的 CAS 使用。
ALTER TABLE assistants ADD COLUMN memory_revision INTEGER NOT NULL DEFAULT 0
    CHECK (memory_revision >= 0);
