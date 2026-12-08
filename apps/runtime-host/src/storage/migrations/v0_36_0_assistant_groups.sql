-- 内置群：主人与若干助理共用一条消息记录（F02）。
-- 群消息不属于某个助理，因此不放进私聊表；主人的消息按“每个要处理它的助理一条转交记录”交给各助理。
CREATE TABLE assistant_groups (
    group_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    create_idempotency_key TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
-- 删除助理即移出它所在的群。
CREATE TABLE assistant_group_members (
    group_id TEXT NOT NULL REFERENCES assistant_groups(group_id) ON DELETE CASCADE,
    assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id) ON DELETE CASCADE,
    joined_at_ms INTEGER NOT NULL,
    -- 该助理已读到的群消息序号，转交成功时推进。
    seen_sequence INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (group_id, assistant_id)
);
CREATE INDEX assistant_group_members_assistant ON assistant_group_members(assistant_id);
-- 助理发言不设外键：删除助理后消息保留，客户端显示为已删除。
CREATE TABLE assistant_group_messages (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id TEXT NOT NULL UNIQUE,
    group_id TEXT NOT NULL REFERENCES assistant_groups(group_id) ON DELETE CASCADE,
    sender TEXT NOT NULL CHECK (sender IN ('owner', 'assistant')),
    sender_assistant_id TEXT,
    parts_json TEXT NOT NULL,
    body_text TEXT NOT NULL,
    -- 被 @ 的助理；NULL 表示没有 @。
    mentions_json TEXT,
    reply_to_message_id TEXT,
    client_idempotency_key TEXT,
    source_tool_call_id TEXT,
    created_at_ms INTEGER NOT NULL,
    CHECK ((sender = 'owner') = (client_idempotency_key IS NOT NULL)),
    CHECK ((sender = 'assistant') = (source_tool_call_id IS NOT NULL AND sender_assistant_id IS NOT NULL)),
    UNIQUE (group_id, client_idempotency_key),
    UNIQUE (sender_assistant_id, source_tool_call_id)
);
CREATE INDEX assistant_group_messages_group ON assistant_group_messages(group_id, sequence);
-- input_id 为空表示待转交；failed 为上次转交失败，恢复扫描时重试。
CREATE TABLE assistant_group_handoffs (
    message_id TEXT NOT NULL REFERENCES assistant_group_messages(message_id) ON DELETE CASCADE,
    assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id) ON DELETE CASCADE,
    input_id TEXT,
    failed INTEGER NOT NULL DEFAULT 0 CHECK (failed IN (0, 1)),
    PRIMARY KEY (message_id, assistant_id)
);
CREATE INDEX assistant_group_handoffs_pending ON assistant_group_handoffs(assistant_id)
    WHERE input_id IS NULL;
