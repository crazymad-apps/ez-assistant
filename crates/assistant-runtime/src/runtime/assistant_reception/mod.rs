//! 联系人接待的委托—交付通信与两道可跳过关卡（v0.35.0 F02 M3）。
//!
//! - 接待会话（转交主控方式）装配 `delegate_to_owner_assistant`，主人的主控装配
//!   `deliver_to_contact` 与 `list_assistant_contacts`。双方全程异步、不互相阻塞。
//! - 对应方向关卡关闭时直接送达对方并唤醒队列，工具返回发送成功且**无回执**；
//!   关卡开启时进入本模块的纯内存待确认登记表，主人答复或 24 小时到期后才向发送方发回执。
//! - 待确认事项不建表、不提前复制附件 Blob：只在内存中保存文件定位与内容 SHA-256；
//!   预览、下载与放行时重新打开并校验哈希，被改写则拒绝送出并通知发送方重新提交。

mod confirmation;
mod tools;

pub(crate) use confirmation::ContactConfirmationRegistry;
pub use confirmation::OpenedConfirmationAttachment;
pub(super) use tools::{delegate_tool, owner_contact_tools};
