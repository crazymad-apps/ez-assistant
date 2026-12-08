-- 非空表示这条联系人是一个群，内容是该群自己的接待设置；此时 account 为平台群标识。
ALTER TABLE assistant_contacts ADD COLUMN group_reception_json TEXT;
-- 群来信的发言人；为空表示主人发言。
ALTER TABLE assistant_chat_messages ADD COLUMN speaker_contact_id TEXT
    REFERENCES assistant_contacts(contact_id);
