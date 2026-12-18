# assistant-protocol 模块约束

> 在途演进：[v0.25.0 技术方案](../versions/v0.25.0/技术方案.md)已确认并定稿。本版 Host/Desktop 同版本
> 调整，不要求兼容旧 Desktop。v0.25.2 M2 已移除应用协议整数，改用双方软件版本和兼容下限；轻量依赖与业务归属约束保持。

## 模块定位

`crates/assistant-protocol` 定义 UI 与 Assistant Runtime 之间，以及确有跨层消费者的稳定应用契约。Agent Core 内部的模型事件、规范对话、执行状态和能力 trait 不因复用方便而进入本 crate。

修改前必须阅读：

- [`Agent 系统技术架构`](agent-system.md)。
- [`Rust 编程规范`](../specs/Rust编程规范.md)。

## 允许内容

- `SessionId`、`MessageId`、`RunId` 等应用级 newtype ID；`RunId` 由 Runtime 持有，不进入 Agent Core 执行输入。
- Command/request、事件、快照和分页查询 DTO。
- Runtime Host 就绪状态与 capabilities 投影；不得包含地址、Token 或进程私有句柄。
- 跨层共享的状态 enum、错误码和序列化约定。
- 文件与 Shell 工具的纯数据请求/响应类型。

## 禁止内容

- Tauri、Tokio task、数据库连接、Repository 实现。
- 模型 SDK、HTTP client、文件句柄、子进程句柄。
- UI 组件状态、窗口对象和展示文案。
- `Arc<Mutex<_>>`、trait object 或无法稳定序列化的运行时对象。
- 为单个模块内部实现服务的私有类型。
- Agent Core 的 `AgentExecution`、`ExecutionSpec`、`ModelEvent`、Provider 状态和 trait。

## 协议演进

- 协议定义、生成器和跨客户端投影独立于 Client 工程，不依赖其框架、构建脚本或私有类型。
  TS 绑定是对语言无关契约的投影；Client 更换技术架构时可直接实现同一契约，不要求 Host／Desktop
  跟随变更。应用协议最低兼容软件版本不因 Client 内部实现变化而提高。
- enum 序列化使用显式 tag，variant 名称视为兼容契约。
- 已落盘的内测状态也属于真实历史契约。拆分 Feature 不得删除其读取与展示；
  `McpServerRefreshOutcome::Deferred` 保留旧刷新结果，不因此启用延后连接或 Computer Use。
- 字段含义不能静默改变；需要改变时新增字段/variant并给出迁移路径。
- 新事件必须检查 Runtime 生产、Tauri 转发、前端消费、持久化和恢复。
- 可选字段必须区分“未知/未提供”和真实空值语义。
- 错误对外提供稳定代码和安全消息，内部错误链不直接序列化给 UI。

## v0.8.0 初始化契约

- 本节记录 v0.8.0 的历史契约；Unix Socket 握手和私有 frame 已在 v0.11.0 被统一
  HTTP 协议取代。
- `PROTOCOL_VERSION = 1` 只供 Runtime Host 私有握手比较应用契约版本，不表示 HTTP、WebSocket
  或其他传输协议。
- 公共 ID 包含 Session、Run、Message、Part 和 ToolCall；均为经过非空校验的透明字符串
  newtype，具体生成格式不构成契约。
- 公共命令只包含 create/list/get Session、start/get/cancel Run 和 shutdown；成功结果与事件使用
  显式 serde tag，失败使用稳定 `RuntimeErrorCode` 和脱敏消息。
- 公共快照只表达 Session 摘要以及 Run/Tool 的当前观察投影。完整规范 Conversation、pending
  exchange、Core/Provider 原始对象均不进入本 crate。
- request correlation ID、握手 envelope、Unix Socket、length-prefixed JSON frame 和 Demo 私有
  Conversation 查询属于 `apps/runtime-host`，不得因当前实现方便提升为公共 Protocol。
- 本版本不定义事件 sequence、replay cursor、持久化、Plan/Build、审批、Workspace、上传或记忆
  DTO。

## v0.9.0 配置与模型契约

- 项目仍处早期阶段，`PROTOCOL_VERSION` 保持 `1`，在当前 DTO 上直接演进；这里不存在所谓
  “V2 协议”或并行兼容代际。
- `ModelKey` 是用户配置 key，不是 Runtime 分配的 ID。创建 Session 可显式传入 key，未传时
  使用当前有效配置的默认 key；Session 摘要返回其冻结 key。
- 公共命令增加配置状态、模型列表/详情、显式 reload 和模型连接验证。所有配置投影均脱敏，
  credential 只能表示为 `api_key_configured`，不得进入响应、事件或错误。
- reload 的 Missing/Invalid/Degraded/Ready 是可诊断业务结果；连接验证返回稳定失败分类，
  原始 Provider body、认证 header 和内部错误链不进入协议。
- Runtime Home 文件路径可以作为本机诊断信息返回，但私有 wire、Demo 交互、模型协议 Adapter 和
  Runtime 内部配置对象仍不属于公共协议。

## v0.10.0 可靠输入契约

- 项目仍处早期阶段，直接以 `SubmitInput`、`CancelQueuedInput`、`ResumeSession` 和 `RetryRun`
  替换旧 `StartRun` 提交入口，不保留双轨协议；`PROTOCOL_VERSION` 仍为 `1`。
- `IdempotencyKey` 是客户端生成的非空有界 opaque key，只表达同一 Session 内提交意图幂等；协议
  不定义正文摘要、全局去重或模型 credential 语义。
- `RunSnapshot` 通过 `input_id` 和 `attempt` 表达同一输入的多次执行尝试；`SessionSummary` 只公开
  `queued_input_count` 与 `resume_required` 投影，不公开 queue order 或存储表结构。
- `Accepted` 只表示输入与首次 Run 已持久化，不表示 Run 已经活动；只有 `RunStarted` 才表示该 Run
  被 Session 执行器领取。重启后的队列必须经显式 `ResumeSession` 才整体继续。
- `SessionLifecycle` 区分 active 与 archived；`ListSessions` 缺省只返回 active，并可显式筛选
  archived/all。归档 Session 的详情、Conversation 和 Run 历史仍可查询。
- 公共命令增加 `ListRuns`、归档/恢复、空闲模型切换与从历史 User Message 重新输入；历史重新输入
  只接受应用层 MessageId、新正文和可选幂等 key，不暴露 generation、文件路径或被删除表行。
- `SessionArchived` 与 `SessionNotIdle` 是不同的稳定错误：前者表示只读生命周期，后者表示活动、
  排队或未结算事实阻止当前变更。

## v0.11.0 Workspace、附件与 HTTP 投影契约

- M1 新增 `WorkspaceId`、Workspace lifecycle/summary、登记/查询/活动列表/假删命令，
  `CreateSession` 和 `SessionSummary` 通过可选 `workspace_id` 表达创建时冻结绑定；协议不提供
  Session 换绑命令，也不暴露 `session_resources` 等物理存储结构。
- `RegisterWorkspaceResult.restored` 明确表达本次登记是否恢复已假删记录；旧结果缺字段时
  安全缺省为 `false`。Desktop 使用该事实避免恢复工作空间时额外创建空会话。
- `WorkspaceId` 和 `AttachmentId` 是应用层不透明 ID；附件投影只返回客户端需要的
  原始名称、稳定状态和可展示元数据，不暴露 Blob、staging、SQLite 或客户端源路径。
- Workspace 意图、Attachment 查询和 Session 绑定进入可序列化
  `RuntimeCommand`/`RuntimeCommandResult`；`SubmitInput` 和历史重新输入以缺省为空的有序
  `attachment_ids` 引用 Session Attachment。附件字节流不是命令 DTO，
  由 Host 的 HTTP 上传路由承载。
- 默认本地 Host 和后续可选远程 Host 共用 HTTP 路由及业务 DTO；远程能力本身
  默认关闭。`PROTOCOL_VERSION` 仍保持 `1`，由 `/capabilities` 返回；不保留 Unix Socket
  握手或并行 V2。
- `/health` 与 `/capabilities` 使用 `RuntimeHostHealth` 和 `RuntimeHostCapabilities`；
  后者只表达协议版本、资源上限和当前可用 transport 能力，不携带发现地址或访问 Token。
- HTTP method/path、Bearer 认证、Host/Origin 校验、multipart 解析和 SSE 连接属于
  Runtime Host 的 transport adapter。共享 crate 只提供其中稳定的 payload 和错误语义，
  不依赖 Web framework 或 HTTP client。
- File References 是持久化 User Message Part，保存 Agent 可见的原始名称和稳定可读
  路径；附件正文、Base64、自动解析结果和 Workspace 文件列表不进入 Part。
- `TokenUsageSnapshot` 只投影一次完整模型请求最终确认的 input、output、Provider total 和
  可选 cached input；`RuntimeEvent::UsageUpdated` 携带所属 Session、Run 和 step。事件允许
  丢失，客户端重建时从已持久化 Assistant Message usage 恢复最近一次模型请求用量。
- `SessionUsageSnapshot.context` 表达 Runtime 上下文预检的同口径占用，不等同于最近请求的
  `input_tokens`；活动 Run 的 `UsageUpdated` 触发客户端重新读取该投影，不用 live 最大值覆盖。
- 模型调用观察新增 attempt 开始、建流前失败、重试等待和建流成功事件；失败只携带
  `ModelFailureKind`、attempt 和重试决定，不携带 Provider 原始消息。最终 Run 使用
  `ModelExecutionFailed` 稳定错误码和安全摘要，现有客户端仍可按普通 Run 失败处理。

## v0.13.0 子任务增量契约

- M1 先增加不透明 `ChildTaskId` 与独立生命周期状态，避免把 child 伪装成普通 Session 或 Run。
- M3 只为既有审批快照及 resolved/cancelled 事件增加可选 `child_task_id`；父 Run 自身审批省略该字段，
  保持旧客户端可忽略新增字段。`timeout` 与 `cancelled` 是可稳定持久化的 Runtime 错误分类。
- `delegate_task` 审批使用专门的 `Delegation` subject 展示受限 title/task 摘要，避免 UI 只能看到
  通用工具名；持久规则预览仍是只匹配工具名的 `General`，不把任务正文写入权限文件。
- M4 增加 child list/get/cancel、`ChildTaskSnapshot`、`ChildTaskNotFound` 和嵌套
  `RuntimeEvent::ChildTaskEvent`。嵌套 envelope 明确携带 Session、父 Run 和 child ID，payload
  覆盖生命周期、text/reasoning、usage 及工具活动；不得用父 Run 的 delta 冒充 child 事件。
- child 的完整 Conversation 仍不是公共协议 DTO。SSE 可以丢失，客户端必须用 list/get 和 Host
  私有 Conversation 查询重建；取消先形成持久请求事实，终态重复取消幂等返回当前快照。

## v0.16.0 图片、推理、队列与 usage 增量契约

- 附件投影增加实际 `media_type`，图片仍沿用统一 `AttachmentId` 和文件引用；图片字节、Base64、
  像素尺寸、缩略图路径和模型请求对象不进入公共协议。
- 模型与 Session 投影只公开图片输入、reasoning、可用 effort key/label、默认 effort 和辅助视觉
  模型引用等最小能力事实；Provider 的 wire value、thinking 私有字段和 credential 不进入协议。
- Session 保存 reasoning effort 意图，Run 快照保存启动时冻结值。模型切换与 effort 降级由 Runtime
  原子完成，Desktop 不根据 Provider 或模型名称自行映射。
- `resume_queued_input` 是队列恢复的统一命令，可整体恢复或指定一个排队输入优先执行；旧
  `resume_session` 仅保留一个版本的兼容转发并视为弃用，新 Desktop 与测试不得继续调用。
- `SessionUsageSnapshot` 同时投影最新一轮 input/output/cached input、会话累计 input/output/cached
  input，以及由这些权威计数计算的最新命中率和综合命中率。累计值在每次已结算模型请求时持久化，
  Desktop 不为重建会话统计反复扫描 Run 日志。
- 队列、usage、effort 和模型能力事件允许丢失；客户端重连后必须以 Session/Run 快照恢复，不把
  本地乐观状态当作权威事实。

## v0.17.0 Tool Image 产品投影

- `ToolFileResourceOrigin::SessionToolImage` 只标识工具详情中的会话私有图片来源；DTO 不携带
  Image Part、Session 根、外部源路径、Base64 或 ProviderState。
- `ToolFileResourceState::Available` 表示可靠 Conversation 中存在可解析引用。物理文件仍由 Host
  在预览时重新校验；失败后 Desktop 可在当前详情中展示 `Unavailable`，不能据此改写 Conversation。
- Tool Image 不进入 `ConversationFileReference`，因此不能被附件、Context Panel、通用产物或
  用户文件导出消费。
- `ToolApprovalSubject::Files` 只投影一次多路径文件调用已经解析的 operation 和有序绝对路径，
  供 Desktop 完整展示审批范围；它不携带文件正文。Session/Workspace 持久批准仍由 Runtime
  将每条路径保存为既有 exact File matcher，不新增权限文件 matcher 类型。

## v0.18.0 M1 WorkPlan ID 增量

- 新增不透明 `TodoItemId`，与其他应用 ID 一样校验非空、使用透明字符串 wire 形状，并进入统一
  TypeScript 导出。ID 不编码 Session、排序、状态或数据库主键策略。
- M1 只先稳定 item 身份；WorkPlan 快照、clear 命令、revision conflict 和事件在 v0.18.0 的应用协议
  闭环里程碑统一加入，不能在 Desktop 先建立非权威的并行 DTO。

## v0.18.0 M2 Goal ID 增量

- 新增不透明 `GoalId`，沿用透明字符串 wire 形状、非空校验和统一 TypeScript 导出；ID 不编码
  Session、generation、turn、状态或预算。
- M2 只稳定跨层身份。Goal 快照、预算投影、停止/恢复/清除命令和事件仍归 M5，Desktop 不得读取
  Runtime 私有 `StoredGoal` 或根据 `update_goal` Tool Result 推导产品状态。

## v0.18.0 M3 Goal 提交意图

- `SubmitInputRequest` 增加具有旧客户端安全缺省的 `mode`：`normal`、`start_goal`、
  `resume_goal`。缺失字段按 `normal` 读取，普通提交序列化时可省略；Desktop 现有 Composer
  显式提交 `normal`，`/goal` 交互仍归 M6。
- `start_goal` 只表达“以本次完整用户输入首次建立 Goal”的用户意图，不携带 GoalId、generation、
  turn、预算、Injected Part 或内部 Input 来源；这些事实均由 Runtime 分配和冻结。
- M3 稳定 `goal_already_exists` 与 `goal_unsupported_by_model` 错误，分别表达 Session 已有 Goal
  和当前冻结模型不支持 Tool Call。`resume_goal` 的跨层状态与命令闭环仍归 M4/M5，M3 Runtime
  对提前调用返回受控请求错误。

## v0.18.0 M4 Goal 生命周期协议边界

- `SubmitInputMode::ResumeGoal` 已由 Runtime library 实现为“以本次完整可见 UserMessage 恢复已有
  Paused Goal”的意图；客户端仍不提交 GoalId、generation、turn、预算或内部 continuation 内容。
- Stop、无消息 Resume、held Input Resume、Clear、Goal 快照、预算投影和事件在 M4 仍是 Runtime/Store
  私有能力，尚未增加公共 HTTP Command/SSE DTO。M5 必须基于 Runtime 权威结果统一稳定这些跨层契约，
  Desktop 不得先读取 Store 私有类型或根据 Conversation/Tool Result 猜测 Goal 状态。

## v0.18.0 M5 WorkPlan/Goal 应用契约

- `SessionViewSnapshot` 正式增加可选 WorkPlan/Goal，并在 Composer capability 中声明当前冻结模型
  是否支持 Goal；Queue item 只增加 `held_by_goal` 展示事实。旧 JSON 缺少这些字段时按无状态或
  不支持读取，Desktop 不复制 Runtime 私有类型。
- Goal 快照只包含 GoalId、generation、turn、状态、结构化暂停原因、预算、objective message ID、
  有界正文预览、附件数和时间；内部 objective payload/hash、Injected Part 和 Input origin 不进入
  产品协议。WorkPlan 快照保留 revision、objective、有序 item 与稳定 TodoItemId。
- ClearWorkPlan 以 expected revision 做 CAS；Stop/Resume/Clear Goal 均携带 GoalId 和 expected
  generation。Resume 可省略 InputId 以创建隐藏 continuation，也可指定 held Input；所有结果返回
  Runtime 权威快照/Run，而不是让客户端预测状态转换。
- `WorkPlanChanged`/`GoalChanged` 只作为 Session 快照失效信号；事件本身不携带完整业务正文。
  `goal_not_found`、`goal_generation_conflict`、`goal_not_resumable`、`goal_run_requires_resume` 与
  `work_plan_revision_conflict` 是跨 HTTP/持久 Run 投影稳定的错误码。

## Harness 验证

- 序列化 round-trip。
- 关键事件 JSON 快照或明确兼容性测试。
- ID、状态转换和可选字段语义测试。

```bash
cargo test -p assistant-protocol
cargo clippy -p assistant-protocol --all-targets --all-features -- -D warnings
```

## v0.22.0 M0 增量基础类型

- Workspace 投影在保留现有 `user_directory` 兼容字段的同时增加 label 与有序附加目录；旧载荷缺失
  新字段时安全读取为空。
- 用户消息投影增加有序冻结引用；Session usage 可选增加旁路模型调用聚合，无调用时省略。
- 自动标题 trigger 与状态基础类型是 additive DTO，只供后续里程碑接入；M0 不增加 Desktop 尚不能
  处理的 RuntimeCommand 或产品入口。

## v0.22.0 M1 Workspace 编辑与会话快照契约

- `RegisterWorkspaceRequest` 与 `UpdateWorkspaceRequest` 都提交完整表单：label、主目录和有序附加目录；
  更新以稳定 `WorkspaceId` 定位，不提供分别修改名称或单个目录的碎片命令。
- `SessionViewSnapshot` 与 `SystemContextSnapshot` 的 Workspace 投影同时携带当前 label、会话创建时
  冻结的主目录/附加目录，以及冻结目录是否仍与当前 Workspace 相同。协议不暗示既有 Session 的
  System Prompt、权限或执行目录被 Workspace 编辑热更新。
- Workspace label 是展示与上下文中的名称，不要求全局唯一；活动 Workspace 的 canonical 主目录仍是
  唯一身份。附加目录可共享，目录顺序属于稳定业务事实。

## v0.22.0 M6 文本引用契约

- `QuotedTextSnapshot` 携带冻结纯文本 exact、每侧最多 128 个 Unicode 字符的 prefix/suffix、来源展示元数据，以及
  `ConversationOwner + generation + MessageId + UTF-16 range` direct locator；locator 不是授权凭据。
- `SubmitInputRequest.quotes` 是缺省为空的有序字段。引用只在发送时以结构化 User Part 进入可靠
  UserMessage，不拼接 textarea Markdown；`source_available` 由 Runtime 接受输入时重新核对后写入。
- 引用创建不定义 Runtime command，来源查看复用普通 Conversation 分页命令；协议不包含
  `PrepareTextQuote`、`ResolveTextQuoteSource`、quote recall reference 或 `text_quote` capability。

## v0.21.0 M1 设备来源与托管增量

- 新增透明字符串 `DeviceId`；它只表示 Runtime 已登记设备的稳定身份，不承载 connection、地址、
  在线状态或能力摘要。当前设备 Registry 仍是 Runtime/Host 内部领域，公共设备管理 DTO 在 Gateway
  与 Desktop 管理里程碑按实际调用方补充。
- `ConversationInputSourceSnapshot` 增加 Desktop 与 Device 变体，Device 投影包含稳定 Device ID、
  当前展示名、输入模态和本轮冻结输出偏好；来源标签不写入 UserMessage 正文。旧 `user` 变体继续
  可读，旧持久 User Input 由 Store 安全解释为 Desktop Text/Text。
- `SessionSummary` 增加可选 `pc_output_hosting`，只投影 Device ID 与当前名称；缺失字段按未托管读取。
  `SetCurrentControllerOutputHosting` 只接受可空 Device ID，不接受 Session ID、toggle、revision 或
  changed time，结果返回 Runtime 权威 Session 摘要和 `changed`。
- 公共协议不包含 OutputCycle、`ReplyRoute`、`ResolvedChannelDelivery`、Dispatcher、连接 capability、在线状态、音频帧或
  Delivery Store。Desktop 规范 Conversation/SSE 仍是所有显式输入和最终输出的完整展示基线；
  设备附加投递属于 Runtime 与 Host 的内部端口。

## v0.21.0 M4 Desktop Gateway 投影

- `DeviceGatewaySnapshot` 是 Desktop 设备管理的单一 Host 投影：稳定设备与 PC 托管来自 Runtime，
  接入状态、候选、认证连接和协商能力来自 Gateway；Desktop 不组合或持久化第二套业务事实。
- `DeviceGatewayEvent::Changed` 只表示组合快照失效，不承载候选、设备正文或状态增量。客户端收到后
  重新读取快照；事件丢失或 SSE gap 仍由同一权威读取恢复。
- `DeviceSpeechServicesSnapshot` 只公开 ASR/TTS 的 `ready | degraded | unavailable` 状态，不公开
  Provider、模型、声音、密钥或内部错误。M4 尚未装配语音服务，因此 Host 明确投影 unavailable。
- Gateway Command 是用户管理设备接入的 Host 交互意图，不属于 Agent 指令；配对码继续使用脱敏
  类型并只出现在确认请求中，不进入快照、事件或 TypeScript 调试输出。


## v0.25.0 M2：同端口访问设置

- HostAccessConfiguration 使用 port（默认 7240）和可选 server_names，直接移除本版未发布的
  listen_address／public_origins 中间字段，不增加别名或迁移。HostAccessStatus.restart_required
  仅投影持久配置与当前监听是否不同，不增加持久化状态；Host、Desktop 和生成 TypeScript 同步调整。


## v0.25.0 M3：Host 文件契约

- `HostFileRequest`、`ListHostFilesRequest`、`HostFileEntry`、`ListHostFilesResult` 承载已登录所有者的 Host 路径读取；不包含文件句柄、认证凭据或 Runtime 实现类型。Host 路径与 Session locator 保持独立入口和校验语义。
- 既有 `ListSessionResourceFilesResult` 增加 `skipped_entries`，Host 生产者、Desktop／Web 消费者、TypeScript 生成与测试夹具同步更新；字段不进入 Session／Conversation 持久化，无数据迁移。
- 预览沿用 `PreviewSessionResourceFileResult`，下载为受认证字节响应；上传、首次 materialization、Command／Snapshot／SSE 基线不变。


## v0.25.0 M4：用户终端连接载荷

- `UserTerminalSource/Size/Control/Notice` 定义单 socket 的创建来源、认证、resize、输入／输出确认、退出和关闭；TypeScript 同步生成。terminal ID 只用于当前连接显示与关联，不是跨连接接管能力。
- 不增加 RuntimeCommand、RuntimeEvent 或持久终端表；Shell 路径、进程句柄与监督任务不进入协议。Host 声明 `user_terminals` feature，本版 Host/Desktop 同版本交付。

## v0.25.0 M5 Skill refresh

`SessionCommand::SkillRefresh` 与 `ConversationItem::SkillRefreshResult` 分别承载刷新意图和成功／失败、
技能数量的可靠结果；不暴露技能正文或存储历史。既有 `McpRefresh` 与 `ControlResult` wire 形状不变。
`session_commands` 表示通用控制指令能力，普通及主控会话都可调用，不依赖模型或 MCP 工具启用状态。

`SessionViewSnapshot` 移除 `skill_catalog` 及专属冻结目录 DTO；技能列表统一复用 `ListSkills` 的当前管理投影，已激活标签仍由 `active_skills` 表达。Host/Desktop 在本版同步调整，无旧 Desktop 兼容层。


## v0.25.0 会话摘要分页

ListSessionsRequest 增加 offset、limit、query；默认 100 条、最大 200 条，query 只匹配标题。
ListSessionsResult 提供 has_more；ApplicationSnapshot 分别提供活动／归档的下一页 offset。
主控固定入口可额外出现在首页摘要中，分页位置仍按 Store 页计算，客户端按 SessionId 去重。
Desktop/Web 与 Host 同版更新；分页字段不进入会话持久化，不另建摘要数据库或全量客户端缓存。


`McpRegistryChanged` 表示进程内 MCP 活动目录已发布；Desktop/Web 据此刷新服务列表与
ApplicationSnapshot 能力。它不是配置写入、会话消息或执行授权，不写入历史 Conversation。

## v0.25.1 启动与模型管理契约

协议版本为 3。RuntimeHostHealth 的 starting/ready/unavailable 与阶段、数据库版本、目标版本及
安全错误编码服务于启动诊断；匿名请求不能读取。startup_diagnostics 是客户端连接前置能力。
服务商使用 ProviderInstanceId，模型使用 ModelSelection 二元引用；摘要只有 has_api_key，
密钥修改复用显式 Unchanged/Replace/Clear 语义和 SecretValue 脱敏。标准化 ModelParameters 同时
承载本次在线事实和用户固定值，来源另行标注；未知能力与非法限制不得用 false/0 表示。


### v0.25.1 M3 服务商删除影响

GetProviderUsage 返回默认／辅助用途、全库显式引用会话数量、固定记录数量和最多 20 条会话标题；
数量包含归档与未加载会话，标题摘要不限制统计范围。DeleteProvider 返回相同结构，但数值取自
实际删除事务。客户端不能把确认前的旧统计当成最终影响，也不能自行清空保留的模型引用。

辅助识图详情的 auxiliary_model 使用 ModelSelection，与默认／会话引用一致；不再导出 ModelKey。
历史工具元数据缺少新二元身份时不推测服务商，正常正文仍可显示。

### v0.25.1 M3 手动来源与模型标签

- ModelConfigOrigin（online/manual）随 ModelFixedConfig、ModelConfigurationDetail、保存请求传递，表示创建来源；不得从 ModelConfigurationSource（参数来源）推断。
- GetModelConfigurationRequest 增量包含 origin，缺省 online；selection 字段在序列化中展开。manual 未保存草稿由 Runtime 返回模板参数；已有记录以存储来源为准。
- DiscoveredModel.configuration 为 Runtime 计算的可选摘要（uses_template / requires_configuration），供列表标签展示，不改变服务商原始 metadata，不持久化目录。

### v0.25.2 M1 发布事实与存储诊断

- 当前软件版本来自根 Cargo workspace.package，应用最低兼容版本来自 workspace.metadata.ez-assistant；
  构建脚本检查规范 u32 三段版本及下限关系，TS 导出器同步两个发布常量，不依赖 Client 工程。
- `RuntimeHostHealth.min_compatible_host_version` 是可选的数据库要求，只在存储线程读到有效值后投影；
  不替代迁移版本或应用协议下限。新增 `database_host_too_old`、`database_unsafe_journal` 脱敏错误。
- M1 当时未切换应用请求准入；M2 已同步移除协议整数及其消费者，见下一节。

### v0.25.2 M2 软件版本准入与独立 TS 投影

- 当前应用契约以本节为准；上文各版本 PROTOCOL_VERSION 仅为历史记录。capabilities 保留
  runtime_version，增加 min_compatible_version；不再输出或比较独立协议整数。
- ClientCompatibility、RuntimeCompatibilityError 及四类错误由 Rust 定义；双向比较使用规范三段
  u32 软件版本，边界包含相等值，允许不同但兼容的软件版本。错误只携带校验后的版本对。
- [独立 TS 包](../../packages/assistant-protocol/package.json)为 @ez-assistant/protocol，Rust 导出器将
  DTO 与发布常量生成到该包，纯判定与 Rust 使用同一份 22 项 JSON 向量。包无运行依赖，
  不导入 DOM、Desktop 或 Client；明确 .ts 后缀可供 Node TS 加载器和前端构建消费。
- Desktop npm 本地依赖该包，构建核对生成内容及 Cargo／Tauri／Desktop／协议包的发布版本。
  M4 正式 Client 消费独立 `/node` 导出（共享包自身 tsc 生成的 ESM 与声明）；根 TS 导出仍供 Desktop 使用。包构建不得引用 Client 私有文件。随包分发仍归 M6。
- HTTP 每次发送 x-ez-client-version 与 x-ez-min-compatible-version；Desktop／Web PTY Open
  新增可选 client_compatibility，缺失按兼容错误拒绝。智能终端 Device Gateway 不增加字段。

## v0.26.0 M0 模型目录快照协议

- `ListProviderModels` 的结果由临时在线数组改为 `ProviderModelCatalogSnapshot`：包含 Provider 身份、
  最后成功模型列表、可空刷新时间、连接是否在刷新后变化，以及稳定诊断。空列表且无时间、无诊断
  表示从未刷新；`stored_snapshot_invalid` 只表示本地持久快照无法安全恢复，不携带原始 JSON。
- `RefreshProviderModels` 是独立显式命令，成功结果与 list 使用同一 DTO；协议不暴露分页、原始响应、
  凭据、SQLite 列或内部错误链。`DiscoveredModel.configuration` 仍是 Runtime 读取时按当前模板计算的
  展示摘要，不作为目录 JSON 的持久事实。
- 软件版本为 `0.26.0`。由于既有 `ListProviderModels` 响应形状发生破坏性变化，应用协议最低兼容版本
  取满足当前变化的最小值 `0.26.0`；共享兼容向量明确拒绝 v0.25.3 Client 与 v0.26.0 Host 的双向混连。

## v0.26.0 M3 Live step 与工具输入安全投影

- `StepCommitted` 继续以 `ConversationOwner + step + generation` 表达可靠正文已经接管某一步；它不
  携带 Run ID。消费方必须按 owner、generation 和唯一非终态 Run/child 关联，不能按当前 UI 容器猜测。
- `ToolInputProjection` 是审批、实时事件、Run 快照和工具详情共用的唯一输入投影，包含类型化
  `ToolInputSnapshot` 以及 `redacted`、`truncated` 标记。文件多路径使用 `Files` 变体；协议不传原始
  arguments、凭据或未经清洗的 MCP annotations。
- 本次只扩展内存事件与读取 DTO，不改变 Conversation、Run、Input 或数据库 schema。应用协议最低
  兼容版本已在 M0 因更早的破坏性变化取 `0.26.0`，数据库最低 Host 仍为 `0.25.3`，不因 M3 机械提升。

## v0.26.0 M6 标题失败诊断增量

- `SessionTitleGenerationFinished.error` 是可选 `RuntimeErrorInfo`；成功和取消为空，失败由 Runtime
  提供稳定错误码和脱敏消息。旧载荷缺少字段时必须读取为 `None`。
- 该增量不携带 Provider 原始响应、prompt 或 credential，不进入 Session/Run 持久化；应用协议
  minimum 已因 M0 的破坏性目录响应固定为 `0.26.0`，不因这一可选字段再次机械提高。

## v0.27.0 C03 M0 兼容基线

- Runtime 套件的软件版本与应用协议最低兼容版本统一为 0.27.0，数据库最低 Host 也提升为 0.27.0，以明确用户域布局与持久化定位契约变化；不能用旧 Client/Host 混连绕过目录准入。Center/Admin 版本独立。
- SkillSourceSnapshot 增加 `legacy_user_ez_assistant` 和 `host_supplement` 来源；TS 投影由既有导出器生成，Desktop 只按来源显示分组，不持有目录或身份权威。

## v0.27.0 C03 M1 Host 身份契约

`host_access.rs` 承载 HostMode、Enterprise 登录输入、本人身份与登录上下文、改密输入及企业退出结果；Center DTO/Token/key 留在 Host 私有适配层。capabilities 发布运行模式及 enterprise_identity 能力；HostLoginResult 的 Token 仅用于原生签发响应，身份查询与 Web 响应不返回凭据。Rust 定义经既有生成器更新 TS，客户端登录及就绪闭环继续由 C03 后续里程碑实现。

## v0.27.0 C03 M3 Cookie 资源上下文

`UserTerminalControl::Open.login_context` 为可空字段，缺省反序列化为空；Cookie 连接必须与当前 Host 登录上下文一致，Bearer 已固定用户，无需该提示。HTTP 普通请求通过 header、直接 GET 资源通过 query 承载同一非秘密上下文。它不写入 Session/Run，不是后端 Token/key，不改变设备 Gateway 协议。TS 仍由正式 Rust 导出器生成。

## v0.27.0 C03 M4 Host 管理投影

`HostAccessStatus` 的可选 mode/center_url/center_id 表示已保存配置；当前生效模式仍读 capabilities，restart_required 表示需要重启。Configure 的可选身份字段及 clear_center_binding 只由本机管理入口提交，省略时保留原值。该增量复用 HostAccess 契约，不新增客户端权威配置或用户持久化字段；Rust 定义与 TS 生成投影同步。

## C04 M0 推理档位兼容

2026-09-21 用户要求核对官方定义后，`ReasoningEffortKey::XHigh` 新序列化统一为 `xhigh`，按用户最新要求不保留旧 `x_high` 别名；`parse` 和 `as_str` 与新写法一致。全部生成 TS 投影与界面消费者同步；JSON 固定参数、目录和会话快照仅接受 `xhigh`；既有 SQLite 标量已用 `xhigh`，本次不迁移或批量改写存量库。标准档位与服务商 wire value 仍分别保存。

## v0.27.0 C04 M2 中心模型投影

- `ModelSettings.management` 为可选配置管理策略与刷新状态，只包含只读标记、不可用原因、获取时间和刷新错误。两种来源共用默认模型、服务商、目录及参数协议，不另建企业模型数据投影；不包含代理凭据或中心 key。
- `RefreshModelSource` 由 Host 路由至当前用户域加载器，返回最新 `ModelSettings`；该状态不写入个人 Provider 持久化表。Rust 与 TypeScript 投影同步生成。

## v0.27.0 C05 子任务上下文

`ChildTaskUsageSnapshot.context` 为可缺失的 `ContextUsageSnapshot`，缺失表示无法可靠确定，不等价于零。`accumulated` 保留原累计口径。该变化随未发布的 v0.27.0 同版交付；历史分页的 `observed_sequence` 不授权客户端跳过实时事件。

## v0.28.0 C02 M0 Workspace 可空目录与显式恢复

- `WorkspaceSummary.user_directory`、`RegisterWorkspaceRequest.primary_directory` 与
  `UpdateWorkspaceRequest.primary_directory` 均允许为空；空值表示该 Workspace 仅使用
  `agent_directory`，不表示空字符串或未知路径。附加目录仍要求存在非空主目录。
- `ListWorkspacesRequest.lifecycle` 为可选筛选；省略时保持只列 active 的兼容行为，显式传入 removed
  用于恢复入口。恢复通过 `RestoreWorkspaceRequest { workspace_id }` 定位，返回恢复后的 Workspace；
  已 active 时重复调用结果幂等。
- 无用户目录 Workspace 不共享路径身份，每次新建分配新 ID；非空 canonical 用户目录继续复用既有
  身份。该投影改变随 v0.28.0 提升应用协议最低兼容版本，Rust 定义与生成的 TypeScript 投影同步。

## v0.28.0 C02 M2 首次物化结果查询

- `GetSessionMaterializationRequest` 仅携带原 `idempotency_key`；结果可为未命中的 `null` 或既有
  `SessionMaterializationResult`。未命中不表示原请求已确定失败，客户端仍须保留原 key 和 manifest。
  查询沿用 Runtime Command，不增加第二种提交票据或专用 HTTP 路由。

## v0.28.1 F01 请求进度

- RunSnapshot 的可选 model_request 仅投影主模型正在建立或等待重试的事实；次数属于当前模型调用，
  不等同于 Run.attempt。重连读取同一 Run 的快照，建流、取消和终态后清除，进程重启不恢复请求。
- 既有 attempt 事件和持久 Run 错误继续复用；本次不引入请求表、模型原文或数据库迁移。

## v0.28.1 F04 问答契约

`FeedbackRequestSnapshot` 是主会话 `ask_user` 的权威问题和答复投影，独立于审批与消息评价。客户端通过 `ListFeedbackRequests`、`AnswerFeedback`、`CancelFeedback` 读取和提交意图；问题内容、模式与请求身份由 Runtime 冻结。`FeedbackPublished` / `FeedbackChanged` 同步状态，恢复查询不重复发通知。`RunFinished.awaiting_feedback` 为兼容缺省 false 的可选字段，避免轮后等待误报完成。本次应用最低兼容版本为 `0.28.1`。

## v0.29.0 F06 M0 连接续接策略

`ProviderConnection` 增加默认 false 的 `server_history_enabled` 与默认 null 的 `server_history_support_override`。能力覆盖只接受 supported/unsupported；Chat 及不适用协议不能因此启用续接。默认能力判断以已核实官方接口身份为准，自定义接口未知，Rust/TS 以共享夹具核对同一投影。Desktop/Client 与 Host 应用最低兼容软件版本为 `0.29.0`；M0 当时未调整企业协议，当前边界见下文 M2。续接 ID 与内部连接绑定不进入客户端 DTO。

## v0.29.0 F06 M2 企业契约边界

企业协议及最低版本独立提升至 2，契约由 Center OpenAPI 与 Host 内部客户端维护；应用软件兼容版本继续为 `0.29.0`。公开 `ProviderConnection` 策略投影保持 M0 字段，响应 ID、内部周期及企业传输绑定不进入客户端 DTO。企业只读投影使用实际上游能力，不依据中心代理 URL 判定。

## v0.29.0 F02 M1 用户交互 Shell

`UserTerminalShell` 独立于 Agent 的 `ShellKind`，补充 bash/zsh 的交互身份。Host 资源目录返回 `UserTerminalShellEntry { shell, name }`，null 标识默认入口；Open 的 null 仍是默认意图。Created 的 shell 返回实际识别类型（未知默认类型保持 null），shell_name 返回同次解析的程序名；不返回可执行路径。TS 投影由现有生成器同步。应用最低兼容版本仍为已确定的 `0.29.0`，无持久化字段、迁移或在途版本双读双写。


### F02 M2 补充：统一 Shell 身份

2026-09-30 用户要求三个入口的显式选项一致，最终统一使用 ShellKind，加入 bash/zsh，移除上节 M1 在途的 UserTerminalShell 枚举。Agent 与 PTY 启动模式仍分开，现有 DTO/命令/存储字段不新增；Unix Agent 缺省仍为 sh，PTY null 仍为系统登录 Shell。v0.29.0 迁移扩展已有列的白名单，兼容下限保持 0.29.0；旧在途同版库须一次性对齐，不增加永久别名或双读。

## v0.29.0 F03 M1 过程事实

新增 reasoning source 的轻量应用投影；未发布 v0.29.0 的 RunSnapshot 统一以 reasoning_parts 替换合并字符串，不保留双轨。AssistantMessageSnapshot.run_created_at_ms 与 RunAccepted/RunFinished、child Finished 的可靠时间来自已有记录；ObservedSnapshot.observed_at_ms 仅用于活动显示时钟，不改变事件水位语义。未知时间保持未知。TS 同步生成，兼容下限保持已确定的 0.29.0。

## v0.29.0 F04 反馈中心契约

`feedback_center` 承载结构化目标、正文、最小环境、本人摘要/详情/分页与四个反馈 Command。
`SubmittedFeedbackStatus` 区分中心处理状态与既有用户问答 `FeedbackStatus`；不复用问答存储或事件。
Host 手动提交只接受内容、提交 UUID 和客户端环境，身份、来源与 Host 环境由 Host 确定。
`FeedbackResponse<T>` 的业务失败独立于登录传输错误，`submission_unknown` 不代表写入失败；
DTO 不包含 Token、数据库类型或工具 trait，TS 继续由 Rust 同源生成。

## v0.30.0 F01 M1 模型与窗口投影

ModelParameters 的原生压缩开关、服务端自动开关及两项能力声明分别缺省 false/false/unknown/unknown；模型配置来源同步四项语义，不自动开启开关。ContextUsageSnapshot 增加 accuracy 与 mode；used_tokens、usage_basis_points 可空，window_tokens 仍为显式窗口。未知必须携带空占用/百分比，不能表示 0 或旧百分比；estimated 在消费者中明确“约”。

Rust 是唯一协议源，TS 通过正式 exporter 生成；本次应用版本及兼容下限统一 0.30.0，旧消费者不能忽略新历史与可空计量继续执行。M1 完成现有 Desktop/Web/Client 的最小安全适配；完整模型压缩设置与状态交互在 M6 完成，企业兼容与 Center DDL 在 M5 完成。

### v0.30.0 人工验收补充：Goal token 仅统计

GoalBudgetSnapshot 删除 `max_total_tokens`，GoalPauseReasonSnapshot 删除 `token_limit_reached`；
累计 `used_total_tokens` 和 `usage_complete` 保留。Runtime 不再按累计 token 暂停，旧存储
token 暂停投影为需要显式继续，客户端仅展示累计用量。Rust/TS 同源更新，兼容下限沿用
本版已确定的 0.30.0；不改已发布数据库 schema 或强制续跑旧暂停目标。

## v0.32.0 F01 M0 登记管理投影

`HostRegistrationCommand/Status` 为本机登记专用 HTTP 契约，公开安装／登记 ID、本机意图及
中心设备摘要，不含设备秘密、用户 Token 或授权集合。`error` 非空表示本次同步失败，
`device=null` 不能脱离错误与本机意图解释为退出完成；登记 ID 与会话/Workspace ID 无关。
TS 由既有导出器生成；M0 保留软件与兼容基线，仅增加新入口，不给旧客户端严格解析的
`RuntimeHostFeature` 枚举增加 wire 值，不预建 WS 协议。


### v0.32.0 F01 M1 连接投影

`HostRegistrationStatus.connection` 使用 `HostNetworkState` 区分未连接、连接中、在线、重试、
冲突、不兼容、凭据失效及本地故障；旧数据缺省未连接，不推断业务可用性。
中心与 Host 的控制协议私有于传输适配层，凭据不进入共享应用 DTO；软件兼容基线沿 M0。

### v0.32.0 F01 M2 用户设备访问投影

`HostNetworkCommand/Result` 为用户级目录与访问意图，`HostNetworkCapability` 固定普通访问、
桌面查看、桌面控制。设备目录仅含本人可用项和必要状态，访问结果不含中心或本机登录 Token。
已结束访问返回 `closed`；不会持久化许可或复用会话 ID。私有 WS 控制动作不进入共享协议，
TS 继续由 Rust 导出；新增独立 HTTP 入口不修改既有 Runtime 命令和兼容下限。

### v0.32.0 F03 当前 Host 识别

`HostNetworkResult::Devices.self_device_id` 投影本次控制连接的登记身份，未登记时为空。Desktop 与 Web 据此合并目录中的自身入口并复用直连 Host；仅公开编号，不开放登记管理权限，不改变持久化或应用兼容下限。

### v0.32.0 F04 M1 查看意图

`DesktopViewOpenRequest` 承载本机 UI 的目标设备、首消息认证与兼容信息，Token 沿用秘密值语义，TS 使用既有生成投影。SDP、ICE、编码帧和协商状态为 Host 私有传输契约，不进入共享 Agent 模型或持久化结构。

## v0.32.0 F05 M0 OpenCode 配置边界

`ProviderType` 增加 `opencode`，仍由 Rust 导出 TS，Center DTO/OpenAPI 对齐同一 wire 值。新类型不是普通 OpenAI 的别名。旧 TS 客户端不校验未知 Provider，应用最低兼容版本因此统一为 0.32.0；不改变企业协议 3 或数据库下限。OpenCode 的 Responses 续接保持未知，Chat 不支持，能力覆盖不得提升为支持。TS 地址预设与 URL 派生仅投影连接事实，不持久化套餐、派生 URL 或 UI 状态。

## v0.32.1 Sub2API 服务商

`ProviderType` 与 `ModelDiscoveryFormat` 增加 `sub2api`，只决定模型发现适配；推理仍沿既有 OpenAI Responses／Chat Completions 契约。用户确认应用最低兼容版本为 `0.32.1`，企业协议范围为 `[4,4]`，旧版本须配套更新。先前同版本测试候选不包含该能力，不能以相同版本号推断构建一致；存储账本不回改已交付版本的迁移声明。

## v0.32.1 F02 子任务继承阅读

- `ChildTaskSnapshot` 的 `inherited` 表示只读继承，`body_unavailable` 表示可靠描述仍在而正文不可读；两者不改变原终态或时间。不可用正文的用量保持未知，不用空页面或来源会话链接代替。
- Desktop 的 child 快照、正文分页、水位、实时输出和 generation 按完整 Session／child owner 隔离；继承记录不接受历史实时事件覆盖，也不显示原执行控制。
- F02 M1 主会话 User／Assistant 消息以缺省 false 的 `inherited` 表达只读继承；Assistant 的 `partial` 表达截至分支点的截取，不能显示来源未来终态和完整耗时。继承 Run／Step 身份用于历史展示，不授予目标会话活动控制。child 的继承与正文不可用标记遵循同样的只读语义。
- F02 M2：RunSnapshot／RunStarted 的 `started_at_ms`、Assistant 的 `run_started_at_ms` 及 child Started 的 `started_at_ms` 采用可选安全缺省；缺失表示未知。created 继续表示接纳，新增字段不改变原事件 tag、状态枚举或应用兼容版本。
- F02 M3：`GetApplicationSnapshotRequest` 接收可选的 `active_sessions_limit`／`archived_sessions_limit`，缺省各 100，从列表起点一次返回指定数量的摘要；客户端按已加载数量刷新，不逐页补拉。下一偏移、排序及事件水位由同一快照返回。`ListSessionsRequest.limit` 同样支持大于 200 的前缀；不增加命令或持久化，不改变应用兼容下限。


### F02 初始化阶段与进度（2026-10-22）

RuntimeHostHealth 增加可选 progress（completed／total），既有启动阶段细分历史备份、备份校验和历史迁移；缺失进度表示总量尚未知，不推算比例。沿 Rust 导出的 TS 契约，阶段进度不持久化、不含身份或路径；本人初始化的 /health 查询仍经过原登录认证，不启动用户域或要求其就绪。

## v0.32.1 F02 队列领取修正（2026-10-22）

用户确认：入队仅暂存可撤销 Input，不创建 Run／attempt、不发送 RunAccepted、不生成正文处理过程。实际领取创建执行控制；准备期间仍允许队列调整，可靠领取后崩溃按执行中断收敛。新接纳及物化／Goal 恢复结果的 Run 可空，幂等请求保留原 Input；重启未领取队列仍需手动恢复。此约定取代上文历史版本中“入队即创建首次 Accepted Run”的描述。当前前端绑定实际活动轮次，未开始的空主轮次不生成处理过程。具体事务、协议及同版本旧队列收敛见 [F02 技术方案](../versions/v0.32.1/features/F02-分支历史与会话存储修正/技术方案.md#61-输入暂存与实际领取2026-10-22-用户确认修正)。


## v0.32.1 F05 M0 受管 MCP 契约

- MCP 管理目标为 McpServerSource＋server_key，来源包含 user、plugin(name)、builtin；旧独立形状缺省来源为 user，执行与权限仍沿原 key。管理快照只公开当前定义摘要、实际文件修订、字段绑定／是否设置及运行状态，不回读秘密或启动字段。
- 受管修改／恢复默认是原 mutation 的明确分支；expected_revision 对插件取 managed.revision，对独立／内置取用户文件修订，不把不同文件误作一份 CAS。原插件参数修改继续使用包 SHA 与原设置 revision，不增加跨文件／SQL 原子事务。
- TestMcpServerRequest 在独立 server 和受管 managed 间二选一，Runtime 拒绝混合／空目标；受管测试草稿不能指定命令／URL。RuntimeCommand 中对请求使用 Box 仅为枚举尺寸，不改变 JSON。RefreshMcpServer 只针对已核验来源刷新，不创建会话控制输入、Run 或历史。
- Rust 与 TS 仍由同一导出器维护，应用／存储最低版本及企业协议保持当前 0.32.1／[4,4]。M0 未引入 Builtin Skill 持久值；该内容及 UI／Agent 接入属于后续里程碑。

- F05 M1 继续使用上述配置、测试、目标刷新和原插件参数命令；Agent 工具输入 schema 属 Runtime 私有装配，不增加公共协议 DTO、用户域选择字段或权限文件格式。


- F05 M2 的 SkillSourceSnapshot 增加 builtin，沿现有 Skill 管理投影展示；协议 TS 由 Rust 生成。来源同时用于 Runtime 文件事实，不能只作为 UI 文案处理；当前应用／存储最低兼容版本继续为 0.32.1。


## v0.32.1 MCP 来源优先级投影

`McpServerSnapshot.shadowed_by` 是可选的同名选用来源，只描述当前配置选择，保留原 enabled 意图及真实 runtime_state。由 Runtime 同次归并生成，Desktop 与 Agent 管理查询使用同一字段；不写入历史或 SQL。来源排序固定为用户、插件标识升序、内置，权限仍按 server_key。

## v0.33.0 F02 M1 双来源模型引用

模型引用由来源、Provider 和原始模型 ID 共同组成，旧本地引用缺省为 `local`。Provider 摘要和读取请求携带来源，管理状态可投影组织失效项及原因。应用软件兼容下限沿用 0.33.0，企业中心集合协议为 6。凭据和原生状态绑定留在 Host 与 Runtime 的内部接口。


## v0.33.0 F03 M0 MCP UI 资源契约

- `ListMcpUiResources`／`ReadMcpUiResource` 使用完整 `McpServerTarget`，不接受用户域、HTML 或任意 URL。HTML、URI 与标准 UI CSP 是读取结果；HTML／私有数据不进入 Debug。
- Rust 为唯一协议源，TS 由既有 exporter 生成；CSP 字段沿标准 camelCase，缺失来源列表按空处理。本步不新增存储格式或独立兼容下限，页面工具调用与卡片持久化按后续里程碑开放。

## v0.33.0 F03 M1 消息卡片契约

- `PluginUi` 是包 v2 的声明契约，安装摘要可选投影该声明；HTML 仍只由受控挂载／资源读取返回。
- List／Mount／ReleaseMessageCard 与 SaveMessageCardSnapshot 使用完整 ConversationOwner；变化事件只有 owner，不带页面数据。挂载结果和快照 DTO 的 Debug 隐去 HTML、参数与私有载荷。
- Store CAS 冲突返回已保存修订和快照，客户端不得把冲突记为保存成功；TS 仍由 Rust exporter 唯一生成，不引入 SDK 或数据库依赖。

## v0.33.0 F03 M2 应用入口契约

- `ListUiApps`／`ReadUiApp` 只携带有类型的来源与应用入口，独立 MCP 必须带完整 target 和资源 URI。资源 HTML、定位参数不进入普通 Debug；目录不返回代码。挂载卡片可投影当前入口能力声明，能力协商由受信任客户端按实际实现完成。

## v0.33.0 F03 M3 页面工具

`ReadUiApp` 可在实际挂载时接收会话或草稿作用域并返回短期工具句柄。MCP 卡片复用挂载实例 ID。受信客户端使用 `UiTool` 接纳、读取、决定、取消或释放调用。app 审批携带真实应用标题、作用域和脱敏参数，工具结果与页面参数使用脱敏 Debug。协议不持久保存调用句柄。

`UiTool` 启动可携带受信客户端从当前沙箱确认的单次 `user_gesture`，字段缺省时沿用普通页面请求的授权流程。

## v0.33.1 F01 会话历史与缩略查询

- `list_conversation_page` 和两类 around 查询的 `turn_limit` 按完整 Run 合批计数，默认 10，允许 1～50。Session／child 视图内嵌页采用同一口径。正文只有向前游标，客户端按原值回传。
- `list_conversation_navigation` 按 owner 和代次返回有界的双向页，每项仅有用户消息 ID 和可空的助手消息 ID。`get_conversation_message_preview` 按同一 owner、代次及单个 ID 读取最多 160 个 Unicode 标量，并给出截断标记。
- 应用协议准入使用 0.33.1。存储结构和最低 Host 版本另行管理。

## v0.33.1 F02 历史用户输入编辑

- `GetUserMessageEdit` 返回带观察水位的完整用户输入或类型化阻塞原因。客户端提交最终正文、附件、引用、变体及显式 Skill／MCP 意图，同时携带查询返回的历史代次、完整消息数和请求键。
- 重入回执返回新输入、首次 Run、新用户消息 ID 和可靠代次，已接纳后的执行恢复问题经 `execution_error` 表达。编辑能力在 M3 接通 Desktop 和 Host Web 界面后开启。

## v0.33.1 F04 分组侧栏协议

- `ApplicationSnapshot` 用 `workspaces_next_offset`、`session_groups`、`pinned_sessions` 替换原全局活动／归档页及偏移。请求缺省为前 10 个项目与各组前 10 条活动会话；显式空分组不读会话页，显式分组可按生命周期读取指定前缀。
- `ListWorkspaces` 增加 offset／limit／has_more，limit 缺省保持全量项目选项；`ListSessions` 可指定项目或独立会话分组，不指定时按创建时间降序、ID 升序全局读取。整数排序值不进入 DTO，TS 由 Rust 正式导出。
- 本版早期测试构建与最终分组快照不支持混用，最低配套仍为 0.33.1；本段替代旧快照前缀字段的当前用法。

- M2 增加 `MoveSidebarItem`（有类型的范围、实体与参照 ID、前后位置）和 `ResetSidebarOrder`（不含置顶）；成功只返回空确认，`SidebarOrderChanged` 无载荷。失效参照沿用 `conflict`，不暴露排序整数或增加幂等键。

## v0.36.0 F05 待确认用途

- `AssistantConfirmationSnapshot` 增加可选 `purpose`（`work`、`ask`、`work_result`、`owner_reply`），缺省时客户端按 `kind` 显示；
  只存在于内存投影，无持久化或迁移。TS 由 Rust 导出器生成。

## v0.36.0 F05 汇总频率

- `AssistantSnapshot.digest_interval_minutes` 缺省为 60；`CreateAssistantRequest`／`UpdateAssistantRequest` 的同名字段可选，
  省略时新建为每小时、修改不变。可选值由 `DIGEST_INTERVAL_CHOICES`（0、30、60、120、240）给出，0 表示关闭。

## v0.36.0 F02 M0 内置群

- 新增 `AssistantGroupId` 与群契约（`assistant_group.rs`）：群快照只列成员助理 ID（主人不入列）与最近一条消息；群消息的发言人为
  `owner` 或 `assistant { assistant_id }`，`mentions` 缺省表示没有 @，主人发言的 `owner_status` 汇总各助理的转交结果。
- 命令：`list_assistant_groups`、`create_assistant_group`（至少 `MIN_GROUP_ASSISTANTS` 个助理，群名可省略）、`update_assistant_group`
  （改名、`add`、`remove`）、`delete_assistant_group`、`get_assistant_group_chat`（与私聊相同，按序号倒序分页）、
  `send_assistant_group_message`（M0 只收文字，M1 起可带 `POST /assistant-groups/{group_id}/files` 上传的文件）。事件：`AssistantGroupsChanged`、`AssistantGroupChatChanged`。
- 群消息与私聊消息共用 `AssistantMessageId`，群消息 ID 以 `gim_` 开头。TS 由 Rust 导出器生成。

## v0.37.2 F04 助理工作区

- `WorkspaceSummary.created_by_assistant_id` 可选，主人创建或创建它的助理已删除时为空。
- `AssistantDebugGraph.workspaces` 只列图谱会话用到的工作区（名称与是否已移除），`serde(default)`，旧 Host 缺省为空。
