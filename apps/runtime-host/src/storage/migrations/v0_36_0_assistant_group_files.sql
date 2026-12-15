-- 内置群文件（F02 M1）：与私聊文件同构，归属改为群；发送前未绑定消息，过期规则相同。
CREATE TABLE assistant_group_files (
    file_id TEXT PRIMARY KEY NOT NULL,
    group_id TEXT NOT NULL REFERENCES assistant_groups(group_id) ON DELETE CASCADE,
    message_id TEXT REFERENCES assistant_group_messages(message_id) ON DELETE CASCADE,
    position INTEGER,
    original_name TEXT NOT NULL,
    blob_hash TEXT NOT NULL REFERENCES attachment_blobs(blob_hash),
    created_at_ms INTEGER NOT NULL,
    CHECK ((message_id IS NULL) = (position IS NULL)),
    UNIQUE (message_id, position)
);
CREATE INDEX assistant_group_files_group ON assistant_group_files(group_id);
