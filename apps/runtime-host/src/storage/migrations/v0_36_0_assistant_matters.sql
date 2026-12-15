-- 助理事项：接待会话登记的同事与群里的事，主控查看并定时汇总。
-- requester_contact_id 为空表示主人本人在群里提出。
CREATE TABLE assistant_matters (
    matter_id TEXT PRIMARY KEY NOT NULL,
    assistant_id TEXT NOT NULL REFERENCES assistants(assistant_id) ON DELETE CASCADE,
    requester_contact_id TEXT,
    place_contact_id TEXT NOT NULL,
    summary TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'waiting_owner', 'done', 'dropped')),
    progress TEXT NOT NULL,
    promises TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    revision INTEGER NOT NULL CHECK (revision >= 1)
);
CREATE INDEX assistant_matters_requester
    ON assistant_matters(assistant_id, requester_contact_id);
CREATE INDEX assistant_matters_place ON assistant_matters(assistant_id, place_contact_id);
CREATE INDEX assistant_matters_updated ON assistant_matters(assistant_id, updated_at_ms);
-- 汇总频率（分钟，0 为关闭）、已汇总到的事项更新时间与上次汇总时间。
ALTER TABLE assistants ADD COLUMN digest_interval_minutes INTEGER NOT NULL DEFAULT 60
    CHECK (digest_interval_minutes >= 0);
ALTER TABLE assistants ADD COLUMN digest_watermark_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE assistants ADD COLUMN digest_last_run_ms INTEGER;
