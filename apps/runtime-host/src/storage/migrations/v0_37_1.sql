-- v0.37.1：助理间通信记录送达对方主控后对应的消息，供调试页定位全文。
-- 送达时与输入同事务写入；旧记录不回填，保持 NULL。
ALTER TABLE assistant_collab_messages ADD COLUMN target_message_id TEXT;
