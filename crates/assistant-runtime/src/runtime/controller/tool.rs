//! 主控工具共用的授权标记。
//!
//! v0.34.0 F03 删除旧主控后，旧主控的三件派工工具（列出会话、开关代理、发送消息）一并移除；
//! 助理主控的工作会话与协作工具在 `assistant_work` 中定义，沿用这一授权标记。

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ControllerAuthorizationFacts;
