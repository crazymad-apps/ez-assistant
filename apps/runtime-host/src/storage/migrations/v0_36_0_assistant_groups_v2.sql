-- 内置群转交进度改由成员已读序号推出（v0.36.0 F02 M2 修订）：删除转交记录表，
-- 成员表加失败序号（转交失败的那条群消息；该成员在该群的转交停在这里，恢复或主人重试时从它继续）。
ALTER TABLE assistant_group_members ADD COLUMN failed_sequence INTEGER;
UPDATE assistant_group_members AS m SET failed_sequence = (
    SELECT MIN(x.sequence)
    FROM assistant_group_handoffs h
    JOIN assistant_group_messages x ON x.message_id = h.message_id
    WHERE h.assistant_id = m.assistant_id AND x.group_id = m.group_id
      AND h.input_id IS NULL AND h.failed = 1
);
DROP TABLE assistant_group_handoffs;
