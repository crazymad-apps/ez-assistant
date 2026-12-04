//! 飞书企业自建应用机器人适配（长连接模式）。平台行为以 v0.35.0 F03 M0 实测与官方 SDK 源码为准。
pub(super) mod api;
pub(super) mod inbound;
pub(super) mod outbound;
pub(super) mod registration;
pub(super) mod stream;
