-- 主人写给助理的工作说明；工作模型为空表示与聊天模型相同。
ALTER TABLE assistants ADD COLUMN work_instructions TEXT NOT NULL DEFAULT '';
ALTER TABLE assistants ADD COLUMN work_model_selection_json TEXT;
-- 全局身份改为替换默认身份。补上原来总会带着的默认身份，已启用的内容表现不变。
UPDATE persona SET content = 'You are EZ Assistant.' || char(10, 10) || content, revision = revision + 1
    WHERE enabled = 1 AND trim(content, char(9, 10, 13, 32)) <> '';
