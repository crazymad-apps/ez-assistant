# runtime-host 基础设施拆解与下沉

- 记录日期：2026-12-01
- 状态：待评估（后续长期计划）
- 来源：2026-12-01 项目整体评估后用户确认列入后续长期计划
- 目标版本：待定（不阻塞 [v0.35.0](../versions/v0.35.0/总体设计.md) 启动）

## 原始内容

将 `apps/runtime-host` 中持续累积的基础设施逐步下沉为独立 library crate，使 `runtime-host` 回归组合装配与 HTTP／WS 进程入口职责，同时为后续手机原生 App 内置本地 Runtime 准备可复用的存储与核心适配层。

评估时提出的候选优先级参考：

1. `storage/`（SQLite 持久化与迁移实现）下沉为独立存储适配 crate（如 `assistant-storage-sqlite`）；
2. `device/` + `speech/`（智能终端配对网关与语音 ASR／TTS 适配）下沉为独立设备与语音 crate；
3. 飞书、钉钉等外部 IM 渠道适配器独立为渠道适配 crate（如 `assistant-channels`），再由宿主装配。

用户确认将该方向列入后续长期计划，不作为 `v0.35.0` 启动前的前置阻塞项。

## 背景与约束

- **现状核查（2026-12-01，`v0.34.0` 归档基线）**：[`apps/runtime-host`](../../apps/runtime-host/src) 已增长至约 16.1 万行 Rust 代码（生产代码约 5.97 万行、测试约 9.98 万行），体量超过 [`crates/assistant-runtime`](../../crates/assistant-runtime/src)（约 13.0 万行）。其中 `storage/`（约 6.65 万行）、`device/`（约 1.32 万行）、`access/`（约 1.23 万行）、`http/`（约 0.96 万行）、`resources/`（约 0.72 万行）、`speech/`（约 0.57 万行）、`plugins/`、`desktop_media/`、`mcp/`、`user_terminal/` 等均集中在同一二进制 package 内。
- **移动端复用关联**：[移动端 App 内置 Runtime 方向](260904-分布式Agent网络与融合文件系统愿景.md#十二补充移动端-app-内置-runtime2026-11-05)已明确手机 App 包含本地 Runtime、本地会话／Run 与持久化仍归本地 Runtime 持有，但不直接沿用桌面双进程形态。若存储实现与核心适配长期留在 `apps/runtime-host` 二进制包内，移动端宿主难以直接按 library crate 组合复用。
- **与近期版本的关系**：[`v0.35.0` 方向稿](../versions/v0.35.0/总体设计.md)当前仍按既有边界在 `runtime-host` 内承载外部渠道适配；本长期计划不自动改写 `v0.35.0` 已成文范围，也不构成立即新建 crate 的实施授权。
- **架构与拆分约束**：
  - 保持既有单向依赖：`assistant-runtime` 继续持有 Session、Run、调度、渠道配置与持久化的权威业务契约，下沉出的基础设施 crate 只能实现 Runtime／Tools／Protocol 契约，不得反向持有第二份业务状态机或引入循环依赖。
  - 上述 crate 名称与拆分粒度仅为候选示意；排入目标版本后，须基于届时真实代码与 `cargo tree` 依赖核查，在对应版本《技术方案》中确定物理边界、特性开关与迁移步骤，并同步更新 `AGENTS.md` 与 `docs/modules/`。
