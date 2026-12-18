# assistant-runtime 模块约束

## 模块定位

`crates/assistant-runtime` 是应用业务运行时和权威状态所有者。正式产品由独立 Runtime Host
进程承载本 crate；Tauri 只通过应用协议连接，不直接嵌入或装配 Runtime。

修改前必须阅读：

- [`Agent 系统技术架构`](agent-system.md)。
- [`Rust 编程规范`](../specs/Rust编程规范.md)。

## 职责

- Session、Message、Run 的生命周期和查询。
- 多会话并发、同会话串行、全局模型/工具限流。
- Agent Core 实例管理和事件持久化/广播。
- 为完整 Trace 关联 Session、Run、AgentExecution、逻辑模型调用和 attempt，并负责录制模式、
  持久化、访问权限、保留、删除和 Complete/Incomplete 状态。
- 将配置、Agent 模板、用户偏好和会话覆盖编译成唯一不可变的 `ExecutionSpec`。
- 为每个 Runtime Run 创建绑定 `RunId`/`SessionId` 的 Recorder、Authorizer 和 Event Adapter。
- 在新建、清空和压缩 Session 时生成并持久化 System Prompt Snapshot；恢复、继续和分支复用原快照。
- 按应用配置装配 `PinnedMemoryStore`、检索用 `MemoryRecall`、可选续读用
  `RecallReferenceReader` 与具体 Recall Source，并通过普通工具注册给 Core。
- 定时任务、配置加载、后台任务与恢复。
- 装配真实文件/Shell Adapter，并负责授权、确认、环境策略与中断恢复。
- Repository/持久化边界和应用级错误。

## 并发模型

```text
Runtime Host 进程
└── Tokio Runtime
    ├── Session A：Run 串行
    ├── Session B：Run 串行
    ├── Scheduler
    └── Tool/Shell tasks（全局限流）
```

- 不同 Session 可以并发；同一 Session 默认只有一个改变上下文的 Run。
- 历史 Session 不绑定永久线程或永久任务；有 Run/定时事件时才激活。
- 每个 Run 有 `RunId`、状态、取消令牌和最终落盘结果。
- `RunId` 不传入 Agent Core；Runtime 将独立 `AgentExecution` 的输出关联回对应 Run。
- 客户端窗口销毁或事件订阅断开不得自动取消 Run。
- Runtime 必须显式持有每个 Run supervisor 的任务句柄。受控关闭先停止接收新工作并传播取消，
  只在配置的等待上限内等待；超时后终止仍未退出的 supervisor，并把仍处于活动态的 Run
  结算为脱敏的内部失败，不能让 Host 无期等待。
- 广播事件前后要有明确持久化策略，保证 UI 重建后能以快照恢复；不能依赖 WebView 永久在线。
- 模型、工具、Shell 和阻塞任务分别设置并发上限。
- Full Trace Collector 与普通 UI/调试广播分离；记录失败只标记 Incomplete，不得改变 Run 的
  模型或 Agent 结果，Conversation Journal 失败仍按权威业务错误处理。

## 文件能力

- Runtime 装配本地 `FileSystemTool` Adapter，负责工作目录、能力范围和确认；
  Adapter 负责真实路径解析、符号链接操作、大小限制和 I/O。
- `search` 可以调用打包的 `rg` 或 Rust 搜索后端，必须使用参数数组启动程序，不通过 `sh -c` 拼接查询。
- 写入优先采用同目录临时文件和原子替换；覆盖、删除等策略由权限模式决定。
- 文件授权只约束结构化文件工具，不能宣称约束 Shell。

## Shell 能力

- Shell 是通用工具，不维护不可持续的完整命令白名单。
- Runtime 装配本地 Shell Adapter，并注入工作目录、环境过滤与权限模式；
  Adapter 负责进程启动、输出、超时、取消和进程树清理。
- 支持 `Disabled`、逐次确认、会话信任、工作区信任和完全信任等策略；工作区信任不是 OS 沙盒。
- 正式对话保留 Shell Tool Call 和 Tool Result；不额外建立永久 Shell 审计副本。
- stdout/stderr 流式输出并限制总量；支持超时、取消和进程树清理。
- 默认不向子进程传递模型 API Key、应用令牌等敏感环境变量。
- 风险分析只提供提示，不能作为强安全边界。
- 后台 Shell 容量、主会话与来源 Run 归属、监督、查询及结束结算由 Runtime 持有。Run 取消只影响交接前的启动及首次等待。用户域关闭或 Runtime 停止时通过受管监督任务停止后台进程。
- 后台管理工具和应用命令共用按会话校验的列表、字符分页读取与停止逻辑。Agent 列表和读取遵循只读授权，停止遵循写权限及审批，Plan 禁止停止。状态变化与结束事件发送给对应会话，日志正文通过分页读取。

## 配置与持久化

- 配置来源、默认值、覆盖顺序和校验必须显式。
- 配置合并结果只生成一份 `ExecutionSpec`；Core 不再二次解释协议适配、默认值或覆盖关系。
- 会话、消息、Run、定时任务和工具中断恢复事实由 Repository trait 隔离具体存储。
- Conversation Journal 是规范对话的权威状态；流式 `AgentEvent` 不是消息恢复来源。
- Runtime 提供绑定当前 Run 的 `ExecutionRecorder`，但其接口不向 Core 暴露 `RunId`、事务或数据库实体。
- 数据库写入错误不能伪装成成功事件；需要定义运行结果与持久化失败的处理策略。
- 数据库 schema 变更遵循根 `AGENTS.md` 的数据库安全规则，并提供迁移与回滚说明。

## 不应放在本模块的内容

- WebView DOM 状态、窗口位置、悬浮球视觉状态。
- Tauri command 宏和具体窗口句柄。
- 具体 UI 文案和确认弹窗实现。
- 与单次 Agent Loop 内部算法强相关但不涉及应用调度的逻辑。
- Provider 消息编解码、规范工具分发、上下文压缩算法和启发式 Guardrail 实现。

## v0.4.0 设计边界

- v0.4.0 不修改 `assistant-runtime` 代码、依赖、Session/Run 类型或产品协议。
- Core 只提供 resolved invocation、Allow/Deny 策略装配与 Guardrail；Plan/Build、
  Ask/Auto、规则保存、审批交互和恢复仍属于 Runtime 的上层编排职责。
- 真实文件与 Shell 机制由独立本地基础设施 Adapter 提供，Runtime 负责注入
  工作目录、能力策略、环境过滤、审批和中断恢复；Adapter 不反向定义 Runtime API。
- `tools/safety-demo` 在 v0.4.0 中临时验证上述行为，其 Session、Run、审批、HTTP 和
  内存审计类型均不是正式 Runtime 契约，不得直接复制到本 crate。
- v0.4.0 的本地 Adapter 不承诺事务或原子文件替换；正式产品接入若需要更强写入
  保障，应在后续 Runtime 总体设计中明确能力要求和恢复语义。

## v0.5.0 设计边界

- v0.5.0 不修改 `assistant-runtime` 代码、依赖、Session/Run 类型或产品协议。
- `agent-memory` 只提供实现无关的 Pinned Memory 与 RecallSource 契约；标准记忆工具壳
  通过普通 Tool Loop 工作，Core 不增加 Memory 专用阶段。
- 未来 Runtime 负责选择 Store/RecallSource Adapter、编译 Source 可见性和授权规则、
  创建冻结 Session Prompt Snapshot，并持久化其成品状态。
- `tools/memory-demo` 在 v0.5.0 中私有验证 JSON Store、RecallSource、Session、Journal
  和 CLI 行为，这些类型、文件格式和命令不得直接复制为正式 Runtime 契约。

## v0.6.0 设计边界

- v0.6.0 不修改 `assistant-runtime` 代码、依赖、Session/Run 类型或产品协议。
- Model/Provider 只增加结构化错误、attempt、wire 观察和有限建立重试；正式 Runtime 未来负责
  是否装配、如何关联和持久化，不把 Trace 生命周期下推给 Core 或 Adapter。
- `tools/reliability-demo` 私有验证完整 Trace、JSONL、Complete/Incomplete、Wire/Model Replay
  和 Timeline；这些文件、metadata、宿主事件和 CLI 不得直接复制为正式 Runtime 契约。
- 流建立后失败、Context Overflow、Length 或任务未完成后的续跑仍需未来 Runtime 显式启动新的
  AgentExecution，不与本版本的同一步建立重试混同。

## v0.8.0 初始化边界

- 正式 Runtime 由 `apps/runtime-host` 独立产品进程装配，不再直接嵌入 Tauri 进程。
- `v0.8.0` 只实现内存 Session、Conversation、Run、事件、取消和受控关闭；不实现 Repository、
  Scheduler、Plan/Build、审批、Workspace、记忆或系统后台托管。
- 同一 Session 活动 Run 未结束时返回 `SessionBusy`，不隐藏排队；不同 Session 使用 Tokio 任务
  并发，不绑定永久线程或永久 actor task。
- Runtime 事件允许丢失，Conversation 与 Run 快照是查询依据；本版本不提供事件回放。
- Runtime Host 的 Unix Socket、私有 wire、Demo 和具体 Provider/工具装配不得进入本 crate。

## v0.9.0 配置与模型装配边界

- Runtime 持有唯一配置源与当前有效快照；Host 只提供 Runtime Home 文件读取和具体 Provider
  构造能力。配置缺失或顶层无效时保持可诊断但 fail-closed，不回退旧 credential。
- Session 冻结用户 model key 和渲染完成的 System Prompt；每个 Run 从同一份配置快照编译
  ModelService、请求限制和 Agent。reload 只影响之后开始的 Run，不改变活动 Run。
- 连接验证复用 Run 的模型编译链，但不创建 Session、RunRecord、Conversation 或 Journal；
  对外只返回稳定的脱敏结果分类。
- Runtime 关闭等待上限属于进程装配参数，不属于模型 TOML。当前实现超时后中止 Runtime
  supervisor 并强制结算业务 Run；Core 内部执行任务由 execution-owned observer 独立观察并将
  panic/JoinError 收敛为稳定内部失败，不能用 Runtime 兜底替代 Core 自己的任务所有权。

## v0.10.0 持久化边界

- `assistant-runtime` 定义按业务原子操作表达的 `RuntimeStore` 端口及经过校验的存储 DTO；本 crate
  不依赖 SQLite、Runtime Home 路径、文件句柄或具体 JSONL 提交算法。
- SQLite 结构化状态和每 Session Conversation JSONL 共同组成产品数据集，但规范 Conversation
  仍是正文事实源；流式 RuntimeEvent、pending exchange 和 staged append 不进入规范快照。
- 产品 Conversation 投影、Around 定位、Markdown 导出和 Conversation Recall 必须排除
  `TranscriptVisibility::Hidden` 的 Runtime User Message；规范快照、Context Layout、重放、Fork
  和物理 `message_count` 仍保留它，不能把产品可见数冒充正文物理数量。
- v0.25.0 M6 用户确认改为历史会话按需加载：启动只准备服务，列表分页查询摘要，详情按目标
  Session 加载；启动、重连和查询均不得自动续跑或补做历史标题任务。单 Session 不可用不能
  阻止整个 Host 就绪，也不得回退成第二份空状态。既有 `open` 全量恢复路径尚待按
  [技术方案补充](../versions/v0.25.0/技术方案.md)调整，不能将目标约束表述为已实现。
- 创建 Session、提交 User Message 与 Run 起始、结算 Run 终态均先完成 Store，再更新内存投影和
  发布事实事件；`message_count` 是列表派生投影，不替代正文物理顺序。
- 输入提交先由 Store 原子创建持久 Input 与首次 `Accepted` Run，再更新内存投影、发布事件并唤醒
  Session 队列；同一 Session 的幂等 key 只返回首次 Input/Run，不比较重复请求正文。
- queue order 只属于结构化输入状态，不进入 Message 正文。每个 Session 至多存在一个队列执行器，
  同 Session 按接收顺序领取，不同 Session 可并发。
- 恢复状态时，尚未开始的 queued Input 保持 `Accepted` 并令 Session 进入 `resume_required`，不自动
  调用 Provider；已提交 User Message 但未可靠终结的 Run 按中断语义处理，必要的单会话可靠结算
  不再作为全局启动前提。`ResumeSession` 恢复
  整个队列，`RetryRun` 只放行目标 Input 的新 attempt，不隐式恢复其后的排队输入。
- M3 由绑定当前 Run 的 Runtime Recorder 在工具副作用前持久化 begun，结果齐备后先转 ready，
  再把 Assistant Tool Call 与全部 Tool Result 整批提交正文并清除 pending；任一 Store 失败均令
  Session fail-closed，不允许后续结算越过未修复的工具交换。
- Runtime 自己的队列/supervisor task 由 RuntimeTasks 观察 panic，并执行 Run 失败收敛；强制关闭
  遇到 pending 时保留持久恢复事实，不把未知副作用伪装成普通 Failed。queue/supervisor panic
  后即使当前 Run 已能结算，Session 也保持 fail-closed，不在旧 Core 执行退出尚未被 Runtime
  重新观察时唤醒下一条输入；下次启动从持久事实恢复。
- Runtime 关闭分别限制 supervisor 等待、强制结算和 Store shutdown；强制结算失败仍要尝试
  flush/join Store，任何阶段超时都返回可观察错误，不能让 Host 无限等待。
- M4 将 Session 的 model key 纳入 mutation gate 保护的可变状态，System Prompt 只在创建、清空和压缩时更新。
  只有 active 且完全空闲、无 queued Input 或未终结 Run 的 Session 才能归档或切换模型；归档
  只改变生命周期并保持所有只读事实，恢复不会自动启动工作。
- 历史重新输入只定位规范 User Message：先校验新正文并构造 Agent，再由 Store 原子切换完整新
  generation、删除目标及尾段 Input/Run/引用、创建全新 committed Input 与 Accepted Run。提交后
  Runtime 同步替换 Journal 和结构化投影，不保留隐式分支或 undo；同一幂等 key 仍返回首次结果。
- `ListRuns` 按持久 Input 接收顺序和 attempt 返回快照；正文 generation、queue order 和物理删除
  细节不进入 Runtime 公共协议。
- 正式本地 Adapter 由 Runtime Host 的单一阻塞 worker 持有；无 Host 的 Runtime 单元测试可使用
  crate 内易失 Store，但正式产品入口不得绕过本地 Adapter。

## v0.11.0 Workspace 与附件边界

- M1 由 Runtime 持有按 ID 排序的 Workspace Registry，并通过 `RuntimeStore` 业务端口完成
  登记和假删持久化；查询与活动列表读取 Runtime Registry。canonical path、SQLite 与 Runtime
  Home 物理布局只由 Host Adapter 处理。重新登记同一 canonical path 恢复原 Workspace ID。
- Session 创建可以选择一个 active Workspace；Runtime 在创建事务前通过
  `SessionEnvironmentFactory` 一次性生成 `SessionExecutionEnvironment` 和
  `SystemPromptSnapshot`。Session Controller 持有该冻结环境，不提供换绑操作；Workspace
  假删只阻止新 Session 绑定，既有 Session 保留原绑定。
- Workspace 私有目录和 Session 私有目录统一属于 Runtime 管理的 Agent 私有目录，但必须保留
  作用域区分；Session 附件目录承载静态参考文件，不纳入 Agent 私有目录口径。
- Runtime 持有 Workspace 登记、Session 冻结绑定、Attachment 准入/提交、File References
  Part 构造和附件内容去重语义。Host 的 HTTP router、multipart parser、SSE、Bearer Token
  和发现文件不进入本 crate。
- 附件上传拆成“流式前准入”和“staging 完成后提交”两步 Runtime 业务操作；
  Host 可以持有短期上传资源，但不得复制 Attachment 状态机。
- M2 由 Runtime 持有 Attachment Registry，查询与列表不机械下沉到阻塞 Store；Store 只承担
  上传原子提交和启动恢复。上传只允许 active Session，同一 Session 相同 Blob Hash（同名同内容）返回首次事实。
- M3 在 Input 持久化前把有序 Attachment ID 整批解析为原始名称与稳定路径，
  并作为独立 `UserPart::FileReferences` 进入 queued JSON 和 Conversation JSONL。
- Core 在完整 Model Step 后报告的 token usage 由 Runtime 投影为只读实时事件；完整 step 的可靠事实
  仍随 Assistant Message 持久化，未完成 step 的中间 usage 不进入产品投影。事件断线恢复继续以规范
  Assistant Message 中已持久化的 usage 为准。
- SessionView 的上下文占用与自动压缩复用 `agent-context` 同一投影：最新 Provider `total_tokens`
  经 Context Summary 的显式减法 adjustment 修正后，加尚未计量的 User/Tool 文本增量；新完整响应到达
  后直接替换近似值。不再使用 `input_tokens` 或 ProviderState 密文字节形成第二套口径。
  重复 ID、跨 Session 引用和 unavailable Attachment 在入库前拒绝；输入幂等命中早于附件重新解析。
- Runtime 为每个 Run 装配模型 attempt observer，并投影脱敏的 attempt/retry 事件。模型失败
  结算区分建流前与建流后，记录稳定分类、实际 attempt/retry 数和是否已有可见输出；Provider
  原始错误文本不进入公共事件、Run 错误或普通日志。最终摘要复用现有 Run 错误持久化字段。
- 每个 Run 在模型 Agent 构造前，通过 `RunToolFactory` 根据冻结的 Session Environment
  同时编译 `RunToolBundle` 中的 ToolSet 和 Host 基础设施策略；Runtime 再把后者与
  Run 冻结的变体、审批方式及动态权限快照组合为唯一 Authorizer。ToolSet 在该 Run 内保持不变，
  不进入 Protocol、Conversation 或持久化正文。不同 Workspace 不得共用一个可变全局
  `SessionPathResolver`。
- Runtime 只定义按 Run 装配端口和脱敏错误映射，不直接依赖 `agent-tools-local`。
  绑定 Workspace 的工作目录在 Run 前不可用时返回 `WorkspaceUnavailable`；其他工具构造
  失败按 Agent 构造失败处理，不向客户端泄露路径或底层 Adapter 错误。
- Workspace 假删只阻止新 Session 绑定；已绑定 Session 的冻结路径和持久事实不改写。
  `ApplicationSnapshot` 与缺省 `list_workspaces` 只投影活动 Workspace；显式按 lifecycle 查询时，
  `list_workspaces` 也可返回已移除 Workspace。活动/归档 Session 列表隐藏绑定已移除 Workspace 的
  Session；恢复 Workspace 后，这些 Session 自然重新进入组合快照。
  附件正文不自动进入模型上下文，Agent 通过持久化 File References 和文件工具按需读取。

## v0.12.0 Agent 变体与权限边界

- Plan/Build 使用同一份 Tool Definition；每个 Input 显式携带变体，Runtime 将对应注入作为
  `UserPart::Injected` 持久化。Session 当前变体只服务于客户端重建，不覆盖 Input 实际提交值。
- 每个 Run 冻结 Input 变体与当时的 Ask/Auto，但每次 Tool Call 都读取 Global、可选 Workspace、
  Session 三层 Permission Registry 最新快照。按 Session → Workspace → Global → 内置规则逐层匹配，首个匹配层决定结果；同层 Deny 优先于 Ask，Ask 优先于 Allow；未知
  typed facts 和无效权限快照一律 fail-closed。
- Workspace 的产品缺省信任由 Authorizer 根据 Session 冻结的主目录与附加目录派生：Plan/Build
  可执行结构化 Read/List/Find/Search，Build 可执行 Write/Edit/Delete。它只提供最低优先级 Allow，
  三层权限文档中的显式 Deny/Ask 仍优先；Workspace 外访问和 Shell 不获得该缺省能力。Workspace
  `permissions.json` 只承载用户显式规则，缺失文档等价于空作用域，无效文档仍 fail-closed。
- Session 的产品默认信任使用同一装配策略：Host 在 Session 创建、Fork 和旧数据恢复时，仅在
  `private/permissions.json` 缺失时生成普通 Session 权限文档。Plan/Build 可读取 Session 私有目录
  与该 Session 的附件目录，Build 可变更 Session 私有目录；附件 mutation 继续由 Host 基础设施
  策略拒绝。Runtime 创建或 Fork Session 后必须加载 Store 中的实际文档，不得先注册空 scope 或
  在 Authorizer 中硬编码放行。既有 Session 权限文件不得覆盖或合并，权限文件本身不得被结构化
  文件工具修改。
- Plan 对结构化文件 mutation 施加不可由规则或审批覆盖的能力上限：只允许进入 Session 和可选
  Workspace Agent 私有目录的普通权限决策，并对现有路径祖先做物理解析以拒绝 symlink 逃逸。
  Shell 仍是当前用户权限下的通用工具，不能被表述为 OS 沙箱。
- Ask 由 Runtime 内存 `ApprovalRegistry` 挂起 Tool Call；公共命令可按 Session 查询 pending，
  并原子提交 AllowOnce、AllowSession、可用时的 AllowWorkspace 或 Deny。客户端断线不取消审批，
  Run 取消、关闭或等待 Future 被丢弃必须移除审批；pending 不入库，重启不恢复。
- Session/Workspace 持久允许必须先完整读取并校验 JSON、写入 exact Allow、完成 revision CAS、
  更新 Registry，才唤醒 Core。首次 revision 冲突只重载并重试一次；写入失败保持 pending，绝不
  执行工具。交互审批不提供 Global 写入口。
- 审批返回 Allow 前再次执行 Plan 硬边界、Host infrastructure Deny 和当前显式 Deny；旧审批不能
  覆盖等待期间新增的拒绝规则。审批等待不持有 Session mutation lock，其他 Session 和当前
  Session 的只读查询保持可用。
- Core 只新增实现无关的 `mark_tool_execution_started(receipt, call_id)` 可靠接缝；Runtime Recorder
  在实际 Tool SPI 前调用 Store，失败时不执行工具并形成错误 Tool Result。工具输出正文不复制到
  其他投影，完整结果仍由 Conversation Tool Message 保存。
- Runtime Recorder 为每个 pending tool exchange 分配稳定随机 receipt；receipt 在同一规范
  Conversation 中唯一，Core 以它和批内序号生成 ToolMessage ID。Host 启动恢复旧版 ready pending
  时只规范化消息外层 ID，不重放工具、不改变 Call ID 或结果内容。

## v0.13.0 单层子任务执行边界

- 父 Run 在冻结 ToolSet 上稳定追加 `delegate_task`，子 Agent 只复用原始 Base ToolSet，不能再次
  委派。父子复用冻结模型、Context、变体、权限作用域与 Workspace/Session 持久目录；子任务另持有
  一个只服务本次执行的 OS 临时目录 lease，终态可靠提交后释放。
- `delegate_task` 是显式 `ParallelEligible` 工具；同一模型 Turn 中连续的委派可由 Core 并发执行，
  但每个父 Run 仍通过 Runtime Semaphore 限制实际运行数。等待 permit 不创建临时目录、不持有
  Runtime 长锁，并可被父级或单独取消唤醒。
- 每个父 Run 冻结子任务总数、并发数以及子 Agent 的 step、tool、output 和执行超时上限。子 Agent
  的 step/tool/output 同时受全局 Agent 配置约束，实际取二者较小值；超时从取得执行 permit 后开始。
- 父子执行发生自动压缩时，continuation 从 Core 的可靠 CompactionRequired 终态扣减已消费 Step 与
  实际 dispatch 工具数，不得用可丢弃的事件流计算剩余预算。当前父子压缩均只原样保留最近一个
  User Turn；该 Turn 自身溢出时不拆分或生成隐藏锚点，轮内压缩留待后续版本完善。
- 自动压缩必须消费 CompactionRequired 的进程内精确请求，并核验权威 Journal 快照是其 conversation
  的有序精确子序列；额外消息只允许 Runtime 创建的隐藏 User request-only context。handoff 缺失或
  投影不匹配时不得调用摘要模型或提交 replacement。摘要输出上限当前为 4096 token。
- 自动与手动压缩还必须读取同一正文 generation 的完整产品历史，并确认其最新执行投影等于权威
  Journal。Runtime 只从完整历史中成功且闭合的 `pin_memory`、`update_pinned_memory`、
  `unpin_memory` 结果重算冻结 Pinned Memory 的净变化，以严格、确定排序的私有 V1 JSON 写入
  Context Summary `programmatic_context`（v0.36.0 起只用于子任务，主会话改为重建系统提示词）；不查询当前 Memory Store，也不解析冻结 System XML。
  非法成功结果、未知版本、重复/交叉 ID 或共享 Pinned Memory 限额超限都会拒绝整个候选。
- 手动压缩复用当前 Session 已解析的 generation、reasoning 与 Provider Options，但没有活动 Run
  的工具快照，因此工具列表为空并固定 `ToolChoice::None`。程序化字段写入后必须重新执行
  replacement 结构、完整历史原样后缀和严格缩小门禁，通过后才允许 Store 切换 generation。
- 手动压缩的 operation/model binding/Session mutation 门禁仅保护接纳与冻结；登记压缩状态并将
  任务交给 Runtime 后，必须释放全部门禁再等待模型。模型等待期间只通过当前 Session 的
  active_compaction 阻止上下文修改和输入消费，不阻塞其他 Session 或全局模型发布；结果提交再
  获取 Session mutation 并核验 generation、原快照和操作身份。关闭可以立即传播取消。
- 每个活动 child 拥有派生自父 Run 的取消令牌。父 Run 取消和 Runtime shutdown 级联到全部 child；
  单独取消只影响目标 child。可靠完成与取消竞争时允许已经形成的完整终态获胜，timeout 则稳定结算为
  `failed/timeout`，不能伪装成成功。
- child 工具审批复用 Session/Workspace 权限 Registry，但审批快照携带可选 `child_task_id`；一个 child
  等待审批不占用 sibling 的权限锁，也不阻止 sibling 执行。取消 child 必须移除其 pending approval，
  且不得执行待审批工具。
- child usage 只随其独立规范 Assistant Message 持久化；父 Run 不保存聚合副本，客户端按查询结果
  动态汇总。M4 已接入正式 list/get/cancel、生命周期与消息事件：查询严格核对 Session/父 Run
  所有权，取消先写 Store 的 `cancel_requested` 再发布活动 token，终态重复取消不改写可靠结果。
- child 事件是从独立 `AgentExecution` 事件流投影的观察事实，envelope 始终携带 Session、父 Run
  和 child ID；事件丢失后以 Store 重建的 Snapshot/Conversation 为权威，不在 Runtime 保留第二份
  持久事件日志。
- pending tool start 只在 exchange 生命周期内持久；Tool Exchange 完成时随 pending 记录
  级联清理。启动恢复使用它区分“未开始”和“已开始但结果未知”，不重新执行工具。
- 本版本不建立永久工具审计投影、facts JSON 或公开审计查询；持久权限看 JSON
  规则，正式工具历史看 Conversation，pending approval 看 Runtime 实时投影。

### 存储与 Recorder 复用约束

- `RuntimeStore` 用明确的 child 业务操作承载关系创建、初始消息、工具交换、终态结算和正文读取，
  不暴露通用 SQL、路径或 JSONL offset；易失 Store 与正式 Host Store 必须保持同一状态约束。
- 子任务拥有独立 Journal 和 mutation gate。`RuntimeRecorder` 的 begin/started/complete 算法只有
  一份，私有 `RecorderTarget` 只适配父 Run 与 child 的所有权、Store DTO 和内存提交目标；
  Core `ExecutionRecorder` 契约不增加 Runtime 业务类型。
- `delegate_task` 作为普通 Runtime 工具接入父 Run。父工具集由 Host Base ToolSet 追加
  委派工具派生；子 Agent 只使用 Base ToolSet，不能递归委派，也不读取父 Conversation。
- 子 Agent 复用冻结模型、请求配置、Context、变体、Guardrail、权限作用域和现有 AgentExecution，
  使用独立 Recorder/Journal。子终态必须先可靠提交，父 Tool Result 才能返回最终文本或受控错误。
- OS 临时目录通过 `ChildTaskWorkspaceFactory` 端口由 Host 创建并以 lease 管理；Runtime 不直接
  操作文件系统。并发、timeout、独立取消和公共查询均由 Runtime 在同一 child 生命周期上编排。

## v0.16.0—v0.17.0 模型协议与能力编译边界

- `protocol` 规范值为 `openai_chat_completions` 或 `openai_responses`；读取旧
  `chat_completions` 时只在内存中归一化，新的模型配置写入规范值。Responses 不接受简称或
  Chat 别名，未知协议在模型配置编译期失败。
- Runtime 接收 Host 已严格校验的只读 `ModelCatalog`，并按
  `(provider, protocol, model_id)` 精确匹配；目录未命中时使用当前协议的保守能力基线。
- 用户 capability override 优先于目录；reasoning 块只允许整块替换。effort 只接受五个稳定 key、
  非空 label 和字符串或正整数 wire value，不接受字段名、JSON path 或请求片段。
- `ResolvedModelConfig` 同时持有 Route、Protocol 和唯一 `ResolvedModelCapabilities`；Core、Host
  与连接验证不得再次按模型名前缀猜测能力。

## v0.17.0 Tool Result 图片资源边界

- `SessionExecutionEnvironment` 持有 Host 从 Session ID 确定性构造的
  `session_tool_image_directory`；该路径不写入 System Prompt、Conversation 或数据库列，
  恢复时必须从固定 Session 目录重新构造。
- Runtime 的 Conversation、pending exchange、staged append 和 child Conversation 继续通过
  `agent-types` 的统一 Serde 保存有序 Tool Result Parts；Runtime 不建立图片表、引用计数、
  全局缓存或第二份图片正文。
- Fork 请求只携带从所 Fork Conversation 收集并去重的 `ToolImageReference`；Host Store 在
  提交新 Session 事实前完成独立字节复制，失败时回滚新 Session 资源。不同 Session 不共享
  inode、链接或生命周期。
- Session 删除继续删除整个 Session 私有目录，因此 `tool-images/` 与 Session 共生共死；
  Runtime 不实现跨 Session 垃圾回收。
- Runtime 从精确 `(provider, protocol, model_id)` 能力编译得到 `ToolImageProjection` 和
  `ToolChoiceCapabilities`。目录 schema v2 对不自洽组合 fail-closed；未命中路由保持
  `Unsupported`/Auto-only 保守基线。
- 只有主模型同时具备 `image_input`、Tool Call 和非 `Unsupported` 投影时，Runtime 才要求 Host
  注册 `read_image`。文本主模型仍只在有效辅助视觉模型存在时注册 `inspect_images`，两条路径
  不互相调用。
- `inspect_images` 与 `read_image` 统一服从文件 Read 权限。多图事实按路径分别合并分层规则：
  任一 Deny 拒绝整次调用，任一 Ask 进入审批，全部路径被 Allow 才直接执行；交互式持久批准把
  每条 exact Read 规则作为一次权限文件 CAS 原子写入，不能折叠为共同父目录。
- 图片准备包装器在主/child Run 和辅助识图调用构造时绑定当前 Session Environment；连接验证
  不绑定会话资源。它按附件/Tool Image 来源身份去重预处理，不在 Provider 请求前另设全局图片
  数量上限；具体模型或服务商拒绝请求时沿既有模型错误链路返回。
- `openai_responses` 与 Chat 一样使用本地 Conversation 作为唯一历史事实；Runtime 不保存
  `previous_response_id` 或服务端 Conversation ID。目录未命中的 Responses 路由采用本协议的
  保守能力基线，不能因 endpoint 或模型名称自动启用图片、reasoning 或工具选择能力。
- Runtime 持久化规范 ReasoningPart 与 Adapter 返回的 OpaqueProviderState，但不解释、不解密、
  不摘要 payload，也不建立独立缓存表。旧 opaque state 可随普通压缩 head 被 replacement 替代；
  最近 Turn、活动 Turn 和完整 Tool Exchange 的保护继续由 `agent-context` 统一决定。
- 工具详情中的 Session Tool Image 必须从对应可靠 Tool Result Image Part 生成稳定引用；
  `read_image` 的 Tool Call `path` 只保留审计语义，不能被投影成图片产物或用于预览回源。
- 资源解析按 owner/message/call/part 回查可靠 Conversation。主会话与 child Conversation 使用同一
  Image Part 算法；Tool Image 显式排除出 `project_conversation_file_references`。

## v0.18.0 M1 Session WorkPlan 边界

- WorkPlan 是独立于 Goal 的 Session 权威状态，包含 revision、总体 objective、有序扁平 item 与
  更新时间；最多 100 项、ID 唯一且同时最多一个 `InProgress`。它不是 Goal 子对象，也不决定是否续跑。
- 父 Agent 在支持 Tool Call 时由 Runtime 追加私有 `update_plan` 工具；child 只持有 Host Base
  ToolSet，不能改写父 Session 计划。该工具使用 Runtime 私有授权 facts 自动允许，不进入 Ask/Auto，
  但 Tool Call/Result 仍按普通可靠 Tool Exchange 保存。
- `update_plan` 使用完整替换语义，但 `TodoItemId` 只属于 Runtime 持久化与产品投影，不进入模型
  输入、隐藏上下文或工具结果。Runtime 在内部按文本、原位置和剩余项依次调和 ID，新项才分配；
  模型侧每次必须提交完整 objective；只更新事项时原样重复当前 objective。旧 Conversation 仍兼容
  缺省 objective，并按兼容字段接受及忽略模型提交的 `id`。Runtime 以当前 revision 做 CAS，并以模型
  ToolCallId 作为 Store operation 幂等身份；Store 成功后才替换 Session 内存投影，真实 revision
  conflict 不做容错覆盖。
- WorkPlan 通过 `RuntimeStore` 的 load/mutate/clear 业务操作持久化。易失 Store 与正式 Store 必须保持
  相同的 revision、幂等、归档、Fork 和删除约束；非法恢复内容令 Runtime 启动 fail-closed。
- `update_plan` 提交空 item 列表，或提交至少一个且全部 Completed 的 item 时，Store 必须在同一事务
  保存 ToolCallId 完成回执并删除当前 WorkPlan；重放返回首次计划结果，SessionView 与后续 claim
  均视为无计划。
- 排队输入不提前冻结计划。queue driver 在实际领取一条新用户输入、首次提交 Journal 前，把当时最新
  WorkPlan 追加为版本化 `WORK_PLAN_CONTEXT_V1` Injected Part；已进入 Conversation 的历史消息不回写，
  retry 继续沿用已有历史上下文。
- Fork 在 Session 创建操作中把源 WorkPlan 复制成目标 Session revision 1 独立快照；归档保留计划，
  Session 永久删除随 Store 级联清理。M1 不增加 Goal、自动 continuation 或产品 WorkPlan 查询事件，
  后者属于 v0.18.0 后续协议里程碑。

## v0.18.0 M2 Goal 领域与 Run 信号边界

- Goal 是独立于 WorkPlan 的 Session 权威状态，主状态仅为 Running、Paused(reason)、Completed；
  清除表示控制器不存在。冻结预算固定为 20 Run、500,000 total tokens、连续失败 3 次，恢复值必须
  满足版本常量和状态/时间不变量。
- objective 恢复副本只保存原始消息 ID、Text/FileReferences 有序用户载荷和
  `sha256-v1` 内容哈希；恢复时重新序列化并核验哈希，Injected Part、摘要或 LLM 重述都不能成为来源。
- 所有支持 Tool Call 的父 Agent 都获得 Runtime 私有 `update_goal`；child 不获得。普通 Run 调用得到
  受控错误，不改变 Goal。Goal-bound Run 必须以 GoalId、generation、RunId 三元绑定创建唯一内存 latch。
- `update_goal` 必须是 Assistant Turn 唯一 Tool Call；混合或重复信号批次全部拒绝。latch 接受信号后，
  当前 Run 的后续工具全部拒绝，只允许模型生成最终正文。工具只记录 complete/blocked 与 summary，
  不直接写 Store 或切换 Session Goal。
- latch 由 Run 装配层持有并随执行对象释放，不进入 SQLite、Conversation、Recorder 或协议 DTO。M2 不把
  latch 应用到 Run 结算，因此模型流、Recorder、取消或进程失败不会提前转换 Goal；可靠结算转换与
  continuation 属于 M4。
- Runtime 恢复把 Store 已暂停的 Goal 经领域校验装入 Session；孤儿、重复 Session Goal、错误 hash、
  非法预算或状态/暂停原因组合均令恢复 fail-closed。M2 不实现 `/goal` 输入、Goal Input binding 或自动续跑。

## v0.18.0 M3 Goal Input 与首次启动边界

- `StoredInput` 以正交的 `InputOrigin::{User, Runtime}` 和可选 Goal binding 保存来源、GoalId、
  generation 与 turn。User Input 必须对应可见的 User-origin Message，Runtime continuation 必须
  绑定 Goal、保持 transcript hidden 且只包含 Injected Part；非法恢复组合令启动 fail-closed。
- `start_goal` 在 Runtime 内构造一条仍属于 Conversation 的可见 User Message，并追加版本化
  Goal 指令。objective 恢复副本只从该消息的 Text/FileReferences 产生，附件顺序与正文完整保留，
  Injected Part 不进入 objective。
- Store 的高层 Input 接受操作必须把新 Goal、Goal-bound Input 和首次 Run 原子提交；同一
  idempotency key 返回首次事实，不能重复建立 Goal。模型不支持 Tool Call 或 Session 已有 Goal 时
  在持久化前拒绝。
- Session 调度把普通用户输入与 Goal 输入放入独立 lane。存在 Running Goal 时只领取匹配当前
  GoalId/generation 的 Goal lane，之后到达的普通用户输入只持久排队，不会被 Goal 自动消费；
  Queue 的优先级和取消只作用于普通用户 lane。
- M3 只建立首次 Run，尚不消费 `update_goal` latch 来结算 Goal，也不创建 Runtime continuation。
  Stop/Resume、预算结算、重启恢复、Fork 和 Goal 历史生命周期统一归 M4；为避免破坏 objective，
  M3 已禁止 Goal 存在时执行历史重入。
- 物理模块按领域与用例分层：`src/goal/` 只保存 GoalControl、objective、上下文与 signal；
  `runtime/goal/commands.rs` 负责 start 准入、resume 未开放门禁及 Goal 专属事实构造；
  `runtime/input/submission.rs` 负责普通与 Goal 输入共享的消息准备、原子接受和 lane 投影。
  后续 M4 的结算与 continuation 继续内聚到 `runtime/goal/`，不得回填进通用 Input commands。

## v0.18.0 M4 Goal 续跑与生命周期边界

- M9 后 Goal 自动推进不再属于 Run settlement 的后继 Input/Run。Goal 门禁先根据当前
  AgentExecution 的 signal、规范 usage 和执行结果构造 effect；需要继续时，通过活动 Run 内的单一
  Store 操作原子提交候选消息、隐藏推进消息和 Goal 进度，保持原 Input/Run 为 running。
- 没有 complete/blocked signal 且预算未触发时，Goal 门禁在同一 Run 内追加只含版本化内部 Part 的
  隐藏推进消息；complete 在最终结算事务中形成 Completed 回执并立即删除 Goal，blocked 转
  Paused(Blocked)，Run/连续失败预算触发时暂停；累计 token 限制已于 v0.30.0 取消。usage 不完整时
  不猜测 token，但仍记录该 Run 并保持 usage incomplete 事实。Goal token 仅作累计统计，
  不向模型或客户端投影 token 上限；已发布存储列及旧暂停原因只为原数据读取保留，
  旧 token 暂停恢复后不再触发该限制。
- Stop 是 Goal 级操作：先持久暂停为 UserStopped、递增 generation，并为活动 Run 记录取消意图；
  成功后才发布取消 token。当前 Goal Run 不允许走普通单 Run cancel。
  Clear 主要删除已暂停且无活动 Run 的控制器；完成 Goal 已在结算事务中自动删除。两者都不删除
  Conversation、WorkPlan 或 held 用户队列。
- Resume 是显式的新 generation。它可创建无正文隐藏 continuation、原子接受新的可见用户消息，或把
  已有 held User Input/Run 绑定到新 generation；第三种方式复用原 ID，不复制队列项。所有方式均由
  Store 返回权威结果后更新 Session，迟到 signal、取消回调和旧 continuation 不能越过 generation。
- 启动恢复把 Running Goal 原子转为 Paused(RecoveryRequired) 并递增 generation；自动推进不再存在
  queued continuation。Fork 仅在 objective source message 位于复制前缀内时复制 Goal，分配新 GoalId 并以
  Paused(Forked)、generation 1 建立独立控制器。历史重入到 objective 或之前拒绝；重入其后时随
  Conversation generation 切换原子暂停 Goal。Session 删除仍按 Session 所有权清理 Goal 和历史绑定。
- 恢复时只有仍为 Queued 的 Goal-bound Input 必须匹配当前 GoalId/generation；Committed Input 的
  binding 是历史审计事实，可以引用已完成、已清除或上一生命周期的 Goal，不能因此要求当前控制器存在。
- 领域实现继续内聚：`runtime/goal/settlement.rs` 负责 effect，Goal commands 负责 Stop/Resume/Clear，
  通用 Input 模块只提供消息准备与 lane 投影。M4 不增加 Desktop 快照、HTTP 命令或 SSE 事件；这些
  公共应用契约属于 M5。

## v0.18.0 M5 产品投影与控制命令边界

- SessionView 从 Session controller 的权威内存状态统一投影 WorkPlan、Goal、held Queue 与当前模型
  Goal capability；Goal objective 只派生有界预览和附件数，不返回恢复 payload/hash。Runtime 不从
  Conversation 文本、Todo 状态或 `update_goal` Tool Result 反推 Goal。
- ClearWorkPlan、Stop/Resume/Clear Goal 都先进入 Session mutation gate，核对 revision 或
  GoalId/generation，再调用高层 Store 操作；只有持久化成功才替换内存投影并发布失效事件。
  Goal-bound Run 的普通 retry/cancel 返回 `goal_run_requires_resume`，保持 Goal 级控制入口唯一。
- `update_plan` 在 Store CAS 与 Session 投影成功后发布 `WorkPlanChanged`；Goal 首次启动、用户消息
  resume、生命周期命令、Run settlement 和强制 shutdown settlement 在权威转换后发布
  `GoalChanged`。事件只要求客户端重新读取 SessionView，不成为第二份业务状态。

## Harness 验证

- 覆盖不同 Session 并发、同 Session 串行、取消、排队、订阅断开、重启恢复和 Scheduler 补跑策略。
- 文件和 Shell 测试使用临时目录与无破坏命令，不访问用户真实文件。

```bash
cargo test -p assistant-runtime
cargo clippy -p assistant-runtime --all-targets --all-features -- -D warnings
```

## v0.19.0 统一内部上下文边界

- `InternalBoundaryCoordinator` 是 Runtime 新建内部上下文 Part 和隐藏 UserMessage 的唯一构造入口；
  Goal、WorkPlan、Plan/Build 变体和委派只提供冻结正文与来源，不自行分配 boundary。
- 新写入统一使用 `UserPart::InternalContext`；旧 `Injected` 继续安全读取、进入模型上下文并在产品
  转录、搜索、导出和 Goal objective 中排除，不批量重写历史。
- 规范内部消息继续由既有 Input、Goal settlement、Context replacement 和 child 事务可靠提交；
  request-only Provider 信封不进入 Store、Conversation、RuntimeEvent、Run step 或产品消息。
- 内部上下文与普通用户正文共同归属于所在 User Turn；压缩不再根据内部类别建立额外保留集合，
  Runtime 统一只原样保留最近一个 Turn。

## Skill 发现与激活边界（v0.25.0 调整）

- Runtime 定义通过格式校验的 `SkillName`、四级 `SkillSource`、只保留源目录的候选项、诊断、
  名称开关和文件实现无关 `SkillPackageSource`；Runtime 不解析 YAML、枚举用户 Home 或读取文件。
- 当前管理投影按“工作区 `.ez-assistant`、工作区 `.agents`、用户 `.ez-assistant`、用户
  `.agents`”固定顺序选 Winner；同来源同名冲突不任选，扫描不完整时不暴露部分 Winner。
- 名称开关只以 `SkillName` 为键；没有 Store 记录表示启用，禁用屏蔽全部同名候选且不回退下层。
  Skill 启用与 `allowed-tools` 均不形成 Authorizer 规则。
- 新 Session 创建时只把当前目录渲染为独立 `SystemPromptSnapshot` Part 并冻结。`SkillCatalog` 是一次扫描的临时结果，Session 与 Store 不保存它或其历史副本。
- `/skill`、右侧技能栏和设置列表复用 `ListSkills` 读取当前文件；用户新激活在接纳时扫描，Run 在装配时扫描供 `load_skill` 使用。运行中保持本次装配一致，模型系统提示词不被替换。
- 用户显式激活只接收一个 `skill_name`，当前名称开关和文件决定本次定义；已接受 Input 中的精确正文不被后续文件修改影响。用户激活直接随 Input 落账，不额外执行 `load_skill`。
- 用户 Activation 与可见 UserMessage 的 `InternalContext` Part、queued Input、首次 Run 和 ledger
  由同一 Store 操作原子保存。Queue、Conversation 和 Active Skill 投影都读取结构化 Activation，
  不解析内部正文；取消、held Goal 恢复、历史重入和 Session 删除同步维护 ledger 所有权。
- Goal objective 在附加 Skill Part 前冻结，且只接收真实用户正文/附件；held Input 后补 Goal 上下文时，
  统一边界协调器把 Goal Part 插到 Skill Part 之前，不由功能模块直接拆装内部 Part。
- Fork 只复制 Conversation 前缀内的 Activation，分配新的 ledger 身份并改绑目标 Session；历史消息 ID、
  Catalog revision、definition digest 和触发来源保持不变，Input/Run 归属置空表示继承历史。
- `ListSkills` 每次显式调用都重新扫描当前管理范围；`SetSkillEnabled` 只按名称保存全局开关并发布失效
  事件，客户端重新查询当前列表；不改写系统提示词或历史 Activation。

## v0.21.0 M1 设备与 Channel 领域边界

- Runtime 只持有已配对设备的稳定身份、展示名、公钥和生命周期；在线连接、心跳、当前能力、输出偏好、
  配对窗口和媒体状态属于 Host 易失资源。设备注册、重命名、撤销和 Controller PC 输出托管通过
  `RuntimeStore` 的业务原子操作落账，不向 Runtime 注入具体 Gateway 生命周期。
- `InputChannelSource` 正交于既有 `InputOrigin` 和跨会话输入信封。Desktop 输入冻结为
  `Text + Text`；Host 的 Desktop/Device Adapter 都调用统一 `submit_session_input`，Device 产品策略仍
  由 Host Router 选择当前 Controller。Device ID、`client_input_id`、模态和本轮输出偏好进入既有 Input，不复制 UserMessage
  正文、Run、Queue 或 Conversation。
- Device 输入幂等键由 Runtime 基于稳定 Channel kind、Device ID 和 client input identity 派生；
  Runtime 与 Store 都复核设备仍为 paired 且目标 Session active，但不把 Controller 产品路由写入
  通用准入。设备重命名只改变 Registry
  展示投影，历史 Input 始终按稳定 Device ID 解释；撤销设备不删除历史来源。
- PC 输出托管是 Controller Session 的可选稳定关系，与普通 Session proxy 完全独立。设置、切换、
  解除和设备撤销由独立 mutation gate 与 Store 原子操作串行化；撤销设备必须同步清除引用它的托管，
  不保存托管 revision、变更时间或审计历史。
- 输出周期是 Session 内易失状态，只关联来源 Input、是否已交付过播报以及一次性
  补播提醒状态。普通 Desktop/Device 输入及 ProxyReport 开始周期，同 Run 的 Goal continuation 继承；
  每次合法 `speak` 立即通过 Host 输出端口按调用顺序交付，不保存候选历史或 revision。
  重启不恢复输出周期、播放队列或尚未执行的内部补播提醒。
- Run settlement 在规范 Conversation 已可靠提交后解析零到多个 `ResolvedChannelDelivery`，异步交给 Host
  注入的 dispatcher。Device 来源使用冻结偏好，Desktop 来源在结算时读取当前 PC 托管；
  `CrossSessionInputEnvelope` 统一包装 `ControllerDelivery`/`ProxyReport` 业务来源与公共
  `ReplyRoute`。主控投递以必填 `start_goal` 区分单轮任务和长任务；长任务的首次 Input、Run、Goal
  与含回复路径的 `GoalInputBinding` 必须原子接受；同 Run 自动推进直接读取该 binding，`ProxyReport` 原样传递路径，
  直到主控实际输出时才解析。ControllerDelivery 本身不形成外部回复。dispatcher 失败不得改写
  Run、Conversation 或 Desktop 的完整规范正文，Runtime 不建立 Delivery Store。

## v0.21.0 M3 Channel 文字链路边界

- 顶层输入实体始终为 Session。Host Device Channel Router 从 Runtime 权威活动 Session 投影选择当前
  Controller，再与 Desktop Adapter 一样调用 `submit_session_input`；Runtime/Store 可靠接受时复核目标
  Session active 与 Device paired，不保存 Host 路由状态。
- Device `client_input_id` 只参与派生既有 `IdempotencyKey`；重试继续命中同一 Input/Run。Runtime 不
  保存 WSS message ID、connection ID、在线状态或终端轮次副本。
- Channel dispatcher 只在规范结算、内存投影和事实事件完成后异步调用；调用不持有 Session mutation
  gate，失败结果不回滚 Conversation。重启不恢复或补发旧 Channel output。

## v0.21.0 M5 语音转写输入边界

- Runtime 配置加载允许顶层 Host 私有 `[speech]` 表存在，但不编译、保存或投影 Provider、credential、
  endpoint 和媒体状态；这些事实只属于 Runtime Host 的 SpeechService。
- ASR 成功后仍通过同一个 Session Channel Input 用例进入 Runtime，正文直接成为既有 Conversation
  UserMessage，来源模态冻结为 `SpeechTranscript`。Runtime 不保存 PCM、WAV、transcript 副本或第二套
  Device Conversation。
- 同一 Device/client identity 的语音重试复用既有输入幂等键；Runtime 只看到通过 Host 校验的可信
  transcript，ASR 失败、取消和空结果不会调用 Runtime，也不会占用输入身份。

## v0.21.0 M6 speak 与输出结算边界

- `speak` 是只向 Controller 父 Agent 装配的 Runtime 私有工具。它只接受面向朗读的纯文本，
  单次最多 1200 个 Unicode 字符；Runtime 按标点组织为每段最多 60 字符的 TTS 请求，超长句
  按字符切分，保持正文内容和顺序。每次调用在投递前检查整次所需片段数；单个输出周期仍
  最多成功接受 20 个实际 TTS 片段。Tool Description 与隐藏补齐提醒同步这一约束。
  子段身份从规范 ToolCallId 派生，串行等待 Host 接纳，每段重查当前 Run；取消时停止余段。
  中途入队失败反馈已接纳前缀的字符数，提示不得重播。规范 Tool Call/Result 仍保持一对。
  每次通过校验的调用在工具 started 事实落账后立即交给 Host TTS/FIFO；Tool Call/Result
  仍进入既有 Conversation，不增加播报副本、revision 或独立持久表。
- Tool、Context 与 Goal continuation 共用同一 Run/输出周期。当前 AgentExecution 候选结束时若有效目标需要语音但
  整个周期从未成功调用 `speak`，Runtime 只插入一次隐藏的 `speech_delivery_reminder`
  Runtime UserMessage，并使用相同 RunId 启动下一次 AgentExecution。该消息明示不是用户新交互，模型不得道歉、回应提醒或重新
  生成普通正文；二次仍未播报时明确降级，不循环续跑。
- 完整 Assistant 正文始终作为 Desktop 规范 Conversation 的正文。已排队播报是 Host
  易失交付；同一 Run 后续失败不回收已交付片段，新用户输入、设备撤销/断线或 Host 关闭会清空对应队列。

## v0.21.0 M9 统一输入与 Run 门禁边界

- Runtime 对 Host 只暴露 `SubmitSessionInputRequest -> submit_session_input` 这一规范 Session 输入用例；
  Desktop wire DTO 与 Device WSS payload 均先由 Host Adapter 注入可信 `InputChannelSource`。
- 一个可靠接受的 Input 只创建一个首次 Run。Queue Driver 在相同 RunId、取消令牌、Recorder、工具集、
  step/tool 预算和 output cycle 下串联多个 `AgentExecution`。
- 门禁顺序固定为 ContextChanged、Context Compaction、Goal、Speech Reminder。Goal 只在门禁处与
  通用续跑相交，不把预算、generation、reply route 或状态机字段装进 continuation。
- Goal/Speech 需要下一次 AgentExecution 时，Store 只在活动 Run 内可靠追加消息和可选 Goal effect；
  不创建 Input、Run、Queue、continuation 表或协议事件。只有最终结算发布一次 `RunFinished`。
- 重启不重放未完成 AgentExecution；活动 Run 按现有中断恢复收敛，Running Goal 进入
  `RecoveryRequired`，之后显式恢复才可建立新的 Input/Run。
- 压缩不能改变产品 Conversation 的历史含义。Store 的当前 generation 始终保存完整产品历史，
  新 ContextSummary 只插入为压缩边界；Runtime Journal 在启动和首次读取时使用开头 System prefix
  与最后一个 ContextSummary 之后的消息派生 Agent 有效上下文。`message_count` 表示完整产品正文，
  `persisted_message_count` 只表示当前 Journal 边界，两者不能互相覆盖。
- Conversation 分页、Around Run、Fork、历史重新输入和 Run 归属恢复读取完整产品历史；模型请求与
  后续压缩只读取派生的有效上下文。Desktop 不跨 generation 拼接内存旧页。
- Fork 或历史重新输入截断 Context Summary 的 `Subtract` 引用时，只保留仍存在且带 usage 的目标；
  悬空引用在写新正文前收敛为 `Unavailable`。程序化上下文、usage 调整和摘要 usage 均随同一 JSONL
  generation 自然恢复，不新增数据库 schema、回填任务或第二份状态表。

## v0.19.0 模型 Skill 激活与同 Run continuation

- Runtime 对支持 Tool Call 的模型始终注册稳定 `load_skill`；`name` 是普通字符串且不生成动态 enum，
  空或不可用 Catalog 也由执行结果表达，不因扫描变化替换 ToolSet 定义。
- 工具读取本次 Run 装配时的当前目录并校验 `model_invocable`。Skill 启用状态不形成额外权限审批；
  `load_skill` 自身直接放行，激活后执行的文件、Shell 等真实工具继续走各自 Authorizer。
- 每个主 Run 和每个 child execution 都持有独立 `SkillActivationLatch`。成功调用先按 ToolCallId 暂存，
  同批重复或历史已激活名称返回 `already_active`，不会提前修改 Session/child 的权威 ledger。
- Recorder 按 Tool Result 原顺序收集已成功暂存的定义，通过 `InternalBoundaryCoordinator` 构造一条隐藏
  Runtime UserMessage；Tool Results、该消息和 Activation ledger 必须由 Store 作为同一完成事实提交，
  Store/Journal 成功后才提交 latch。
- 只有上述完成事实可靠落账后，Recorder 才向 Core 返回通用 ContextChanged continuation。Runtime
  保持原业务 RunId，扣减可靠 consumption，并使用单调递增的下一全局 step 和最新 Journal 建立新的
  AgentExecution；Core 不感知 Skill、Session 或 Run。
- main Session 的活动技能投影只读取 main owner ledger；child activation 只进入对应 child conversation，
  父子及兄弟之间不共享 latch，也不把模型激活伪装成真实用户输入。

## v0.22.0 M0 存储领域基线

- Workspace 当前事实增加 label 与有序附加目录；Session execution environment 保存创建时冻结的
  附加目录。M0 只贯通 Stored/Volatile 类型与投影，不改变既有 Workspace 或 Session 创建行为。
- Session 增加可空 materialization key 与自动标题 pending，旧 Session 分别读取为 `None` 和
  `false`；M0 的现有创建/Fork 路径仍写入相同安全默认值。
- Session usage 增加旁路请求与 token 聚合字段；无旁路调用时继续投影为缺省，不把旁路任务伪装成
  Run、Input 或普通模型请求。

## v0.22.0 M1 Workspace 当前事实与冻结环境

- Runtime 校验 Workspace 完整表单并维护当前 label、主目录和有序附加目录；label 允许重复，目录总数
  最多 16。恢复同一主目录的已移除 Workspace 时复用原 ID，并以本次完整表单更新当前事实。
- Session 创建时一次性冻结主目录与附加目录。Workspace 后续编辑只改变当前 Workspace 投影；既有
  Session 的 `SessionExecutionEnvironment`、System Prompt 与权限上下文保持不变，
  Clear 也只能用原冻结目录重建。
- Workspace 缺省文件能力同样只读取这份冻结目录：Plan/Build 默认可读，Build 默认可变更；显式
  Ask/Deny 优先。新增、删除、排序或切换 Workspace 目录不维护权限文件，新 Session 使用更新后的目录，
  既有 Session 不变。
- Session View/System Context 使用当前 label 与冻结目录组合投影，并显式给出目录差异；Controller
  管理投影使用当前 label 与受管 Session 冻结的目录摘要。新 Session 的 Skill 发现按主目录、附加
  目录顺序扫描，根序号优先于根内 `.ez-assistant`/`.agents` 来源优先级。

## v0.22.0 M5 附件-only 输入边界

- Desktop 普通 Session 输入的有效条件是文本非空或至少存在一个正式附件引用；两者都为空仍拒绝。
  Device Channel 不承载附件，因此其空 transcript 行为不变。
- 附件-only 输入仍创建规范 UserMessage：保留空 Text Part，并在其后按提交顺序保存 FileReference，
  不增加附件专用 Input、Run 或 Conversation 分支。
- 标题旁路构造最新 Conversation Snapshot 时可以使用附件原始文件名表达首轮意图，但不能读取附件
  内容、Agent 路径或本地物理路径；标题 trigger、生命周期和提交规则保持不变。

## v0.22.0 M6 会话文本引用边界

- Runtime 不参与引用点击。普通提交在接受 Input 前校验数量、exact 字节/前后文 128 字符上限、唯一
  quote ID，以及 `text_start_utf16 < text_end_utf16` 且 range 长度与 exact 的 UTF-16 长度一致；不得用
  UTF-16 range 直接切 Rust UTF-8 字符串。
- direct locator 属于目标 Session 且 owner/generation/message 仍能在可靠 Conversation 中定位时标记
  available；跨 Session、clear/rewrite 后 stale 或消息不存在时只降级为 unavailable，不拒绝冻结正文。
  新 Session 首次物化中的既有 locator 统一不可用。
- 引用按提交顺序保存为 `UserPart::QuotedText`，不建立 Quote 表、不签发 HMAC、不拼接用户 Markdown，
  也不增加引用专属 Recall 工具或 prepare/resolve command。现有 Conversation Recall 独立保留。
- Runtime 不持有 Composer 引用草稿、详情弹窗、DOM range 或高亮状态。

## v0.25.0 M5 会话 refresh 补充

普通和主控 Session 均可接纳 Skill/MCP 控制指令，不要求模型；执行沿用可靠队列与当前 Run 边界。
Skill refresh 只扫描并提交结果，不修改系统提示词或维护会话目录；扫描失败显示失败，不回退旧目录。
列表读取与新激活不依赖 refresh。历史正文及 Activation 账本负责恢复与 Fork，目录内容不进入 Session。
Run 按当前定义 digest 判定是否已激活；细节见 v0.25.0 技术方案第十三节。

refresh 沿用已约定机制：插入一条 `user` role 消息，不触发 Run，不修改冻结系统提示词。普通目录查询不插入消息。
助理会话没有手动 refresh 入口：可用目录变化时随下一条输入告知一次，与 MCP 目录一致。

MCP 单次工具请求失败、取消或返回不支持的扩展只结束该次调用，保留连接与工具目录供后续显式调用；真正的连接或协议故障才移除当前连接并发布不可用诊断。失败请求不自动重放，已移除连接沿用显式 MCP refresh 恢复。


## v0.25.0 历史会话按需装配与手动执行

本节取代上文涉及“全局启动恢复全部会话”的触发时机，旧可靠提交和校验规则继续适用。
启动只读全局事实；列表走 Store 有界摘要，不能为了摘要装配所有 Session/Input/Run。
单会话首次读取由 SessionLoader 去重并发布只读执行投影；未被引用的纯历史缓存允许回收。
只有显式业务操作前执行目标存储恢复和结算，不启动历史队列、Goal、子任务或标题生成。
审批 Registry 仅属当前进程，退出后直接丢弃，不恢复轮内执行。旧 Run 查询可返回中断元信息，
不以正文可恢复为前提；异常正文仍不得进入执行。恢复不得改写冻结系统提示词和工作空间环境。

## v0.26.0 M6 模型模板与标题旁路补充

- OpenAI-compatible 在线目录只有身份字段时，执行参数继续由精确服务商类型与完整模型 ID 模板补齐；
  模板只填 `Unknown`，不能扩展目录或覆盖固定配置。DeepSeek 原厂的 `deepseek-flash` 与两个临时
  Flash 兼容别名共享 V4.1 Flash 多模态规格，GPT-6 Astra 保持官方精确规格。
- 标题旁路有独立 120 秒总时限，不占用 Session 主 Run；模型、协议、总超时和 Store 提交失败必须
  映射为安全分类并随完成事件返回，不能再把所有失败静默折叠。失败保留当前标题；模型取消使用
  `cancelled`，成功才提交生成标题。

## v0.25.1 M0 在线发现契约（部分实现）

- `ModelServiceFactory::discover_models` 是现有宿主替换边界的异步能力；纯推理工厂默认返回
  Unsupported，不能退回静态目录。Runtime 不引入 reqwest、数据库或服务商原始 JSON。
- `ModelDiscoveryRequest` 借用本次连接和凭据并携带超时；future 生命周期由调用方所有。
  `DiscoveredModel` 表示当前在线条目；`ModelParameters` 为在线／固定共用的内部参数值，不派生持久化或 wire 序列化。
- `resolve_model_parameters` 只消费按服务商实例＋模型 ID 定位的快照：固定存在时不调用在线 future，
  不合并在线字段；不存在才解析本次在线结果。数值与思考组合校验后返回不可变快照，输出不得超过 u32。
  未知能力仍保留，用途／方言兼容及真实 Store 保存、删除由 M3 完成。
- Token 限制区分 Unknown／Known／Invalid，能力区分未知／支持／不支持。列表存在不代表
  参数完整、可以执行或账号有权限；完整执行准备及正式选择调用方待 M3 接通。
- 发现错误的 Debug／Display 仅给固定分类，底层 source 仅供内部诊断；不得将错误链直接投影到客户端。
  本阶段不切换现有 ConfigRegistry、默认／会话／辅助选择或运行装配来源。


### v0.25.1 M3 全局配置与模型配置分离

当前 Runtime 不再接收 ModelCatalog，旧逐模型 TOML 编辑／查询命令已移除；前述静态目录章节
是历史行为。config.toml 只提供全局策略，缺文件使用声明的全局缺省值并投影 Missing；无效文件
不给出有效快照。默认与辅助引用由数据库 ModelSettings 提供，连接验证使用 ModelSelection 和
与 Run 相同的 managed_model 准备。ApplicationSnapshot 提供 providers/model_settings，
不再返回旧 models 列表。客户端和全部夹具切换仍属于 M3 门禁，不能只据 Host 构建宣布完成。


### v0.25.1 执行入口收敛

- Core 的 DuplicateToolCallId 终态映射为 ModelExecutionFailed，主 Run／子任务提示本次响应
  已拒绝、未执行其中的工具并请用户重试；正常结算失败 Run，不把会话标记成存储故障。

- 在线发现用于模型管理、无固定记录的新选择和新 Run 准备。标题、手动压缩、Goal 检查及强度设置
  复用会话已解析的模型参数；进程重启或参数失效后只读取固定配置，无可用值时提示用户重新选择。
- Session 的 model_binding 只引用当前进程已接纳的 PreparedModel，不序列化、不保存列表；
  新选择或 Run 接纳时替换，引用和服务商配置失效时不能继续使用旧参数。
- 图片、思考及高级工具选择子能力未知只限制相应功能，不阻止无关文本用途；基础工具调用与 auto 未声明时缺省支持，原始参数保持未知。
- 独立输入限制仍传至模型服务，自动压缩只使用原有上下文窗口策略。

### v0.25.1 M3 模板与强度映射

- 类型与发现格式在 Runtime 保存时校验一致；套餐密钥不可保存为百炼 API 类型。
- GetModelConfiguration 对在线身份已确认的模型或明确 manual 的新建草稿按字段补充有来源的规格模板，仅补 Unknown，
  不覆盖 Invalid／不支持／在线已知值；返回字段来源、文档与核查日期。模板不扩充在线目录，
  prepare_model 无固定记录时使用同一补齐逻辑，参数完整即可选择与执行，不要求先保存。
  固定记录整份优先；在线身份失败不使用模板代替目录，不自动落库。configured_model 仍不隐式联网，标题优先复用当前会话已接纳的模型。
- reasoning_efforts 保存标准档位到字符串线上值的映射。编译沿用 ResolvedReasoningEffort，
  key／label 与 wire_value 分开，发送映射值而非 as_str；拒绝空白、控制字符和过长映射。

### v0.25.1 M3 手动模型来源

- 固定记录 origin 为 online/manual；首次创建后不可改，模板字段来源与模型创建来源分开。
- manual 草稿与首次保存不查在线目录；完整固定记录直接用于选择及执行，在线失败不阻塞它。
- 删除 manual 与重置 online 共用单记录删除能力，保留引用和历史；重置／删除文案依据持久化来源。
- 在线目录返回参数摘要（模板参与、是否待补全），由 Runtime 的现有模板及参数校验计算，不修改原始 metadata、不落库；UI 与固定记录合并后用 Tag 展示。

## v0.26.0 M0 Provider 目录后端基线

- `StoredProvider` 是连接、凭据与最后成功 `StoredModelCatalog` 的唯一 owner；目录没有独立 ID、revision、
  TTL 或后台任务。`RuntimeStore::replace_provider_model_catalog` 以捕获的完整连接与凭据为 CAS 前置条件，
  只在完整发现和校验成功后整体替换模型、刷新时间与连接变化标记。
- `list_provider_models` 只读 Provider 内存快照，不调用 `ModelServiceFactory`。显式
  `refresh_provider_models` 使用固定 5 秒连接、20 秒整次发现预算，在配置门禁外联网，提交前复核
  Provider `Arc` currentness；网络、解析、存储或并发冲突都保留旧目录。
- 落库前再次限制最多 10,000 个模型、编码后最多 8 MiB，并拒绝空白／过长／控制字符模型 ID、重复
  ID 与非法显示名；模板派生的 `configuration` 在持久化前清除，读取投影时重新计算。
- Provider 类型、endpoint、models_path、发现格式或凭据变化会保留目录并标记
  `connection_changed`；显示名与推理协议偏好变化不标记。M0 只建立 list/refresh 后端，既有模型详情、
  首次固定和无固定执行准备中的隐式发现将在 M1 统一切到本地目录，不能提前宣称关键路径已经断网。

## v0.26.0 M2 Run/Input 原子收敛

- `StoredRunSettlement` 在来源 Input 仍为 `queued` 时必须携带其完整原始 `UserMessage`；Store 在同一
  业务结算中先把该消息作为批次首项提交、将 Input 置为 `committed` 并清空 queued payload，再终结
  Run。来源 Input 已 committed 的重试沿用原结算，不重复追加用户消息。
- Runtime 只有在 Store 成功后才按相同顺序更新 Journal、Input 和 Run 内存投影；结算失败将 Session
  标记为 faulted，并保留 Store 中原 `accepted + queued` 事实供后续恢复，不能连续补写或继续消费队列。
- `StoredTerminalRunInputReconciliation` 只修复终态 Run 精确关联的 queued Input：追加原用户消息并
  提交 Input，不改变 Run 终态、不执行模型或工具。Run、Input、Session、message 任一身份不一致均
  返回冲突；已提交状态重复进入是幂等 no-op。
- `SessionLoader::load` 保持无修复的纯历史读取；`prepare` 是单 Session 的唯一恢复入口，依次处理
  Store staged 状态、非终态 Run 中断结算和终态 Run/Input 定向修复，再重新加载并安装权威状态。
  会话组合视图及删除、归档、清空、换模、历史重入、手动压缩等 idle-sensitive mutation 先走
  `prepare`；应用级会话列表、标题搜索和单独 Run 元数据查询仍保持只读，不触发批量正文恢复。

## v0.26.0 M3 Live step 与工具输入安全投影

- Runtime 在可靠 Conversation 提交完成的同一有序事件位置发布 `StepCommitted`。Desktop 仅把它
  作为 live tail 封口信号；可靠消息仍是正文权威，SSE gap 后必须重新读取快照。
- `runtime::tool_input_projection` 是审批、父/子工具事件、Run 工具活动和历史详情的唯一参数投影器。
  它先按文件、Shell、委派、图片和 MCP 等工具生成类型化摘要，再对通用 JSON/MCP 递归清洗；敏感键
  脱敏，深度最多 6、集合最多 50 项、字符串最多 2,000 字符、完整投影最多 16 KiB。
- 关键文件路径或 Shell 命令发生截断时不创建可批准请求，避免用户基于不完整参数授权。历史详情的
  request JSON 同样从安全投影生成；工具输出保持既有独立边界。本次没有数据库迁移或持久化回填。

## v0.26.0 M4 Session 审批模式实时授权

- Run 接纳时保存的 `approval_mode` 只作为审计基线，不再是活动授权策略。`RuntimeToolAuthorizer`
  持有所属 `SessionController`，每个新工具调用在完成显式权限匹配后读取 Session 当前模式；parent
  和 delegated child 使用同一个 Session 状态。变体、工作空间、Shell 与工具集合仍按原边界冻结。
- 权限判定顺序保持显式 Deny、Ask、Allow 优先于默认模式；切换模式不追溯释放 pending approval，
  也不撤销已经授权或执行的调用。Resolver 接收本次判定的有效模式，只用于新建审批快照和审计。
- `set_session_approval_mode` 在 Session mutation gate 内先提交 Store，再更新内存 state、发布事件并
  返回成功；state 更新失败时不发布成功事实，并尝试把 Session 标记为 faulted。没有新增协议字段、
  数据库列、迁移或恢复时的模式回填。

## v0.27.0 C03 M0 历史资源适配

- Runtime 接收 Host 已装配的用户配置、Store 和目录，普通业务不检查 Host 模式。Store 可提供已核实附件的历史地址及已记录工具资源的当前物理位置；默认实现保持原行为，旧个人域规则由 Host 私有实现解释。
- 附件显示及 Fork 先匹配本 Session 附件记录；请求编译只在恢复校验后的副本中适配结构化 FileReferences，旧目录提示通过现有隐藏 InternalContext 补充并进入正常预算。子任务沿用新生成的 delegation 目录上下文。不得改写 Journal、C02 摘要、冻结 Skill 或任意自由文本来伪造历史一致性。
- Skill 来源增加个人兼容根与 Host 补充根，优先级低于当前个人根；活动事实仍属于当前 Runtime。本阶段不引入逐输入登录绑定、用户配额或空闲回收机制。

## v0.27.0 C03 M2 用户 Runtime 生命周期

- Host 装配时可通过 `with_cancellation` 注入整个 Runtime 的生命周期信号；必须在发布 Runtime 前绑定，不能使用浏览器连接或单个客户端 Token 作为该信号。取消后业务准入立即关闭，仍须调用既有异步 shutdown 完成任务、服务和 Store 收尾。
- `RuntimeTaskOwner` 复用已有任务注册表提供工作查询及变化通知，不另存活动 Run 计数。Host 可据此判断 Token 到期后是否仍有已接纳工作；关闭前通过 `request_shutdown_if_unused` 持有既有操作写门禁，复核任务事实和调用方的当前登录条件，再关闭准入，防止检查与接纳竞态。
- 模型来源与只读策略由配置层集中处理；模型准备、标题、压缩和模型管理复用统一接口。C03 的不可用占位已由 C04 配置源接入取代；没有有效默认模型时使用既有模型错误，Runtime 不判断 Host 模式、不读取企业凭据、不回退其他用户模型。
- 任务、Input、SessionState 和持久化结构不增加登录绑定或企业凭据副本；同一用户新登录不重建 Runtime，用户统一退出的取消范围由 Host 对整域生命周期发出。

## C04 M0 模型参数模板

原 `config/model_templates.rs` 的型号规格纯数据迁至共享 `packages/assistant-protocol/resources/model-templates.json`，Runtime 编译嵌入一次解析；协议解析、仅补 Unknown、字段来源及参数一致性判断继续由 Rust 实现。型号列表不构成在线目录或固定配置回退，个人运行行为保持。中心独立文件重载归 Center，不给个人 Runtime 新增文件监听或网络模板加载。两端使用共享参数样例约束协议覆盖及冲突合并。

## v0.27.0 C04 M2 外部模型来源

- Runtime 构造时确定 `ModelSource`。外部来源跳过个人 Provider Store，所有模型准备入口使用唯一当前外部配置，忽略历史会话的个人模型选择；本地编辑入口拒绝修改。
- `ExternalModelConfiguration` 在配置层规范化成已有服务商、目录、固定参数和默认模型。业务查询、主调用、标题、压缩与 child 共用读取及编译路径；参数来源选择集中在 `config/model_source.rs`，不在业务端分流。Provider Arc 沿用原接纳校验，配置归属 Arc 仅用于远程 Transport 的精确拒绝处理。
- Host 先获取 `ExternalModelPublication` 门禁，再在当前身份短锁内提交；完成后释放身份锁与门禁再通知。明确拒绝只失效匹配的 Arc；普通刷新失败保留有效配置，已失效配置不能因刷新失败恢复。
- `ModelSettings.management` 只承载只读策略、不可用原因、获取时间及刷新错误；默认、服务商、目录与参数继续使用已有统一接口，不复制到专用企业模型投影。
- Conversation Journal 在内存提交前校验消息 ID 唯一性，与持久化约束一致；上游复用消息 ID 时以失败结束当前 Run，不把不可持久化的消息作为完成结果，也不重放历史工具。

## v0.27.0 C05 长任务观察

- 历史分页和 around 定位以目标 Session 的既有异步 mutation gate 及 Store owner/generation 窗口为一致性边界，不要求全局事件 sequence 静止。历史页返回读取起点水位，不能据此吞掉未消费的实时事件。子任务读取继续核验其独立 generation。
- 子任务创建时冻结实际装配模型的 `context_window_tokens`；主会话与子任务的当前占用、待校准状态及累计消耗由持久化统计快照提供；提交时增量推进，冷恢复和显式上下文替换用有效窗口校准，不在列表读取时遍历全文。压缩提交使用既有 `ConversationCommitted` 通知刷新，旧任务窗口缺失则保持未知。

## v0.27.0 C06 默认文件权限规则

Host 通过 RunToolBundle 注入 PermissionRuleSource，仅提供普通规则数据，不返回授权结果；父子
Authorizer 在每次调用和审批返回后加载；内置规则位于 Session、Workspace、Global 之后，只有前面的用户层均未匹配才生效。同层按 Deny > Ask > Allow 合并，批量文件调用按每条路径独立选择匹配层。
默认规则不写权限文件、不进入设置列表；文件 matcher 的内存例外子树不能被持久化。逻辑路径
和物理目标都参与文件规则匹配，路径解析失败关闭授权；Agent 文件 I/O 服从 Runtime 的分层授权，不再次用默认规则覆盖；HTTP 资源入口仍单独使用默认规则核对用户域。

## v0.28.0 C02 M0 Workspace 可空目录与恢复边界

- Workspace 当前事实允许 `user_directory` 为空；此时有效工作目录统一取 Runtime 管理的
  `agent_directory`。新增无用户目录 Workspace 每次分配新 ID，不参与 canonical 用户目录去重；
  非空用户目录仍维持既有唯一与重新登记恢复语义。
- Runtime Registry 同时保留 active 与 removed 事实。`ApplicationSnapshot` 仍只组合 active 项；
  `list_workspaces` 缺省查询 active，也可显式查询 removed。恢复必须以稳定 Workspace ID 表达，
  重复恢复保持幂等。
- 恢复顺序固定为 Store 先提交，再重建权限作用域、Registry 与成功事件。若 Store 已提交而后续
  内存投影失败，使用同一 ID 重试必须从 Store 的 active 事实恢复投影，不能因首次提交已完成而
  跳过后续收敛。

## v0.28.0 C02 M1 私有工作目录与会话冻结

- 无用户主目录时，新 Session 的有效 cwd 是 Workspace 受管 `agent_directory`；有用户主目录时
  使用该目录。创建与首次物化均冻结 cwd、附加根和 Workspace 私有目录，后续 Workspace 编辑
  只影响新 Session。
- Fork 沿用来源 Session 的冻结 Workspace 根；无 Workspace 的 Fork 则使用目标 Session 自身
  私有目录。Clear 重建提示词与技能目录时仍使用原 Session 冻结根，不把后续目录编辑带入旧会话。
- 现有 Session 的 Skill 文件可重新扫描，但扫描根来自冻结执行环境；Workspace 级 Skill 列表
  则使用当前有效目录。权限根同样由冻结执行环境装配，不因目录切换扩大到当前 Workspace 根。

## v0.28.0 C02 M2 物化 key 查询

- Runtime 按既有首次物化 key 只读查询 Store 的 Session、首次 Input/Run 和附件事实；查询未命中
  不代表较早的上传已确定失败。命中时按真实 Session ID 取得当前投影，不再次接纳 Input 或唤醒队列，
  不重放历史模型和工具执行。

## v0.28.1 F01 有限重试与诊断

- Runtime 在缺省配置下显式装配最多五次建流前重试（含首次请求共六次尝试），等待 1/2/4/8/16 秒，Retry-After 上限 30 秒；
  既有显式完整策略优先，enabled=false 关闭。底层 ModelRetryPolicy 仍无隐式默认。
- RunRecord 只引用该 Run 已有 RunModelDiagnostics 供快照恢复，终态释放；父观察器不装配到
  child 或压缩服务，避免并发调用污染父请求诊断。重试不创建新 Input/Run，不重放工具。
- v0.32.0 缺省及显式启用的模型重试策略额外允许最多两次流内工具参数纠正，与原 attempt 表共用总额度。
  解析错误作为请求期内部反馈让模型重生成未提交响应，不自动补 JSON、不执行无效调用或重放已完成工具。
  `enabled=false` 同时关闭纠正；无工具的标题/摘要旁路不触发纠正。错误反馈不进入规范历史、Input 或 Run，
  在线状态与取消继续复用现有 attempt 观察；恢复后的新请求仍按原权限、校验和可靠工具交换路径执行。

## v0.28.1 F04 主会话问答

`ask_user` 仅注册到主会话 Agent，整批解析后的授权门禁保证独占工具批次，畸形调用同样阻止相邻副作用。Session 持有反馈状态，RuntimeStore 保存问题/答案；wait 的异步等待不持锁，回答是原工具结果。end_turn 在可靠闭合工具交换后通过类型化控制正常结束，回复由既有 Input 接纳路径原子记录并创建新 Run。pending 反馈阻塞既有队列，取消不伪造答案；Goal 轮后反馈或取消等待均先暂停。

## v0.29.0 F06 M0 个人续接

连接级开关默认关闭，仅在明确支持 Responses 保存与 ID 续接时启用；未知自定义接口须显式覆盖能力。主会话将 Session owner 与连接启用周期绑定传入 ModelServiceFactory，响应 ID 等事实仍由 Adapter 返回的 ProviderState 随既有可靠消息保存，Runtime 不解释其 payload，不新增响应表。关闭清除连接绑定，再开启或变更连接/凭据换新；普通重启保留绑定。后台压缩、标题、识图、连接测试及 M0 子任务装配无状态服务。M0 交付不含模型切换 ABA、压缩换代及子任务续接；当前实现边界见下文 M1。

## v0.29.0 F06 M1 重建与 owner 隔离

主会话以 Session、持久续接周期和正文 generation 绑定服务；显式/默认模型切换、有效固定参数变更/重置及 reasoning effort 变化与受影响会话的周期原子提交，同值设置保留。当前 Run 继续冻结配置，后续 Run 读取新周期，A→B→A 不重新接回旧链。正文压缩提交后派生新 generation 的模型服务，失败压缩与普通重启不换代。

全局生成参数变化在 `reload_config` 发布快照前原子更新全部会话的持久周期；Store 失败不发布新有效配置。同值 reload 与首次装载保留周期。无效快照只保留最后接纳的非敏感生成参数用于下次比较，仍禁止新 Run 的模型装配，不恢复旧执行配置；经过无效配置也不能遗漏参数 ABA。

child 以自身 ID/generation 派生独立服务，不继承父会话或其他 child 的续接事实；Fork 使用新的 Session owner。压缩、标题、识图与连接验证继续无状态。Runtime 只对建流前 `HistoryUnavailable` 允许一次完整请求重建，每次逻辑模型调用独享额度，其建流及流中重试共用额度；有限重试层位于历史重建层之外，流中重连的旧 ID 拒绝也必须进入重建判断。进入完整重建模式后，本次逻辑调用后续的瞬态重试始终使用完整可靠上下文，不能回退失效旧 ID；重建等待与次数仍受同一有限重试预算和取消约束。后续模型调用获得新额度，不重新执行工具，不改变 Core step、工具预算及可靠落账边界。

## v0.29.0 F06 M2 外部续接绑定

`ExternalModelConfiguration` 接纳宿主提供的可选不透明绑定，要求与连接启用策略一致；绑定复用现有 Provider 周期参与服务装配与 owner 隔离。Runtime 不解释企业 HMAC、Token 或中心协议，也不持有企业配置的第二份权威状态。个人与企业仍共用 M1 的重建、child 隔离、消息可靠提交和无状态辅助调用机制。


## v0.29.0 F06 MCP 披露与可靠历史修正

- MCP 默认目录首次随领取的 UserMessage 写入；普通后续 Run 不临时追加目录。手选 Server 的有界
  披露随该输入写入，历史选择保留为事实，不改变后续普通输入的网关范围。child 首条输入同样保存
  MCP/Shell 上下文；已提交 Input 重试缺少上下文时，复用活动 Run 的可靠追加操作补入，不改写旧输入。
- `/mcp refresh` 复用控制队列，结果和最新的权限过滤目录同属一条 user-role 消息，不创建 Run 或调用
  模型。空目录显式落账，幂等重试不重复追加；失败仍保留真实刷新结果与实际可披露目录。
- 压缩候选可在原样历史尾部之后附加一条新的隐藏 Runtime UserMessage，仅含 MCP 目录/手选披露与
  Shell 环境。自动和 child 使用执行冻结事实，手动压缩使用当前目录；保留尾部已有相同事实时不重复。
  v0.36.0 起主会话的这些内容写入重建的系统提示词，只有保留的消息中有过时内容时才附加该消息。
  新消息与摘要同一次 generation 提交，旧消息及配对保持原样，恢复后仍执行严格缩小校验。
- 模型执行与 continuation 直接使用上述可靠 Journal，不再临时拼入 MCP/Shell 消息。Responses 的
  前缀长度、内容哈希与 owner 校验保持不变；真实 Runtime + Adapter 的离线 wire 回归约束后续轮次
  使用 previous_response_id 且只发送新增输入。历史资源地址适配保持原有独立边界。

## v0.29.0 F03 M1 过程事实

父/子事件及可靠 Conversation 投影明确 reasoning 来源；RunRecord 的单一当前 Step 观察投影保存有序 part，可靠结算和 hydrate 从规范消息校准，不另建持久日志或摘要正文。业务起止时间复用已接受/结算 Run 与 child，事件发送时刻不代替可靠时刻。历史消息仅有真实 Run 归属时投影 run_created_at_ms；child/Fork 继承消息不借用父 Run。

### 2026-10-05 委托总时限修正

`agent.defaults.delegation.task_timeout_ms` 默认 0，表示不限制子任务总耗时；显式正值仍从取得执行 permit 后计时并可靠取消结算。父取消、单次模型和工具超时、步骤/工具预算保持，避免正常长任务在固定 15 分钟时被截断。

## v0.29.0 插件更新占用收窄

插件包租约只保护技能装配与 MCP 调用版本身份校验，不因目录包含插件而持有整个 Run。更新准备及校验通过后，复用原包写门阻止旧包刷新，取消该插件连接的在途调用、关闭连接，再沿用既有提交与清理。取消只作用于连接，保留调用可能已产生副作用的事实，不取消整个 Run、不自动重放；关闭失败停止版本切换。短暂装配占用通过原写门等待，用户取消仍可结束等待。不引入多版本并存、后台回收或新的更新交互；旧任务后续访问已清理资源可以报告原有文件不可用错误。

## v0.30.0 F01 M1 机制冻结与计量契约

模型固定配置独立保存 `server_compaction_enabled` 与 `server_auto_compaction_enabled`，缺省均 false；原生压缩及输入计量能力分别缺省 unknown，不从能力自动启用。开启原生压缩要求已核实 supported 及 Responses；本版服务端自动子项不可开启。启用原生压缩与启用服务端历史续接互不等同。

新 Run 的 User 提交或重试领取与当前机制绑定复用既有可靠提交点，内存只在成功后更新；Store 保存当前采用的机制。新操作读取最新固定参数，未保存固定参数的在线模型可复用仍有效的已接纳绑定；活动 Run 保持冻结。模式变化前从完整历史准备目标 Journal，原生模式可直接复用 Agent 文本摘要，不生成转换摘要或额外 compact。本地模式不解密原生状态；最近可靠边界为原生压缩点时，从该点截断并使用后续历史，接受原生摘要无法沿用的信息损失，不退回更早文本摘要或重新展开边界前原文。空闲手动同样接纳最新参数；显式换模继续旋转历史身份。child 在 accepted 时从自身实际装配模型冻结机制并持久化，不读取之后变化的默认配置。

2026-10-16 记录纠错：上述原生转本地的截断规则按用户确认更正；原“从文本摘要及原始事实重建”
表述有误。v0.32.0 已修正本地投影：先以可靠原生边界收窄历史，再处理文本摘要及其引用；损坏文本摘要的回退也不能越过原生边界。完整产品历史保持不变，详见[输入纠错](../inputs/260729-上下文裁剪压缩.md)。

ModelServiceFactoryRequest 显式传入已解析机制，装配结果必须与所选模式一致；M1 中原生 Adapter 尚未接入时明确拒绝，不落回本地摘要。所有模型装饰器透明传递策略/计量/compact；图片包装层复用准备入口，计量后的上下文可交给正常请求使用。用量投影携带 owner 机制与 estimated/unknown，已知窗口但无基线仍保留 unknown 状态；完整原生执行与精确计量接入归后续里程碑。

## v0.30.0 F01 当前原生编排

父/子自动与主会话手动复用当前模型的 compact；成功候选只含受保护前缀与唯一替代状态，Store 校验源快照后提交。自动追加保留 generation 及全部原始事实；手动沿用既有互斥、回执和 generation 切换。网络调用不持配置锁，取消或配置失效不得激活候选。

新原生结果的归属校验包含 owner、持久 Session 周期和 Provider 配置周期，与是否启用响应 ID 独立；不使用临时默认周期。已提交完整窗口的回放不以模型、入口地址或续接周期判断资格，换模和重建仍从最近可靠压缩点继续；临时响应 ID 继续严格校验绑定。手动换代使旧响应 ID 不可续接，不丢弃完整窗口。请求准备从内存有效窗口复用图片，并使用冷扫描及可靠提交时归并的净 Pinned Memory、最新 MCP/Shell 状态；计量仅保存当前 owner 的一个内存样本，不新增持久流水。工具详情按 Assistant 消息 ID 与 call ID 联合匹配，避免压缩边界后重复 call ID 串值。

## v0.30.0 Goal 预算读取

Goal 累计执行次数属于已发生事实，允许超过执行上限并完整恢复、投影和往返保存；执行门禁继续按 `used_runs >= max_runs` 暂停自动续跑，剩余次数按饱和减法展示。不因预算已耗尽将整个会话判为存储不可用，不重置统计或改写历史。

## v0.32.0 F05 模型配置与通用会话路由

OpenCode 复用连接与固定参数，保留身份且必须显式选择 Chat／Responses；禁止未经验证的服务端历史续接、原生压缩和输入计量，不根据模型名继承其他 Provider 的模板或能力。

模型工厂接收通用 `conversation_routing_id`。Runtime 用固定域及 Session／ChildTask 的稳定 owner 派生不透明哈希；不依赖 Run、Trace、正文 generation、续接周期、配置或软件版本，不保存额外映射。跨 Run、恢复、摘要和清空沿用原 owner，Fork 和独立 child 使用新 owner；连接测试每次生成临时身份，重试复用冻结服务。

主模型、摘要、标题和辅助识图遵守同一归属。子任务模型总是独立装配；共同工具快照派生时移除父识图句柄，子任务启动后按自身 owner 加入标准识图工具。Core、Journal 和业务协议不引入 Provider 专属路由字段。既有企业受管来源只发布一个默认模型，独立辅助模型配置仍不在该契约范围内。

## v0.32.1 模型缺省参数

用户确认输出上限可以未知：执行配置保留可选硬上限，未知时不向普通生成请求注入输出限制，用户显式预算仍生效；2026-12-15 进一步确认：模型参数中的输出上限（多为厂商模板预填）只作上限事实，普通生成请求仅在显式配置了请求预算时才带输出限制，并按模型上限收紧；标题、摘要、视觉检查和连接验证等任务已有独立预算保持。流式能力 Unknown 按缺省支持解释，明确 Unsupported 仍拒绝流式执行。上下文窗口仍必需，非法限制与能力矛盾仍拒绝；不回写模型目录或固定配置。

用户进一步确认工具调用能力缺省支持：编译时 tool_calls 与 tool_choice.auto 的 Unknown 均按支持解释，明确 Unsupported 保留；required、named 等高级能力仍需肯定声明。企业模型回归使用真实 Host 工厂与 Agent 装配执行，覆盖目录未知能力、工具请求、流式完成及输出限制省略，防止仅验证模型服务构造而遗漏 AgentBuilder 拒绝。

## v0.32.1 F02 不可执行历史事实（M0 已完成）

- `storage/history` 定义文件历史所需的 Run、消息归属、child 描述、反馈及资源绑定值，复用已有命令、Skill／MCP 事实；这些值不含任务、取消或执行恢复能力，不得安装为可执行 `RunRecord`。
- 选择的恢复唯一性遵循文件归属：MCP Selection 按 Session、Skill Activation 按完整 Session／主会话或 child owner 核对；不同会话可保留相同历史选择 ID，同一 owner 的重复仍拒绝。该校验不据此创建 Input／Run，也不回写数据库或重放选择对应的工具。
- 可靠历史和必要未完成控制按已确认 F02 技术方案分工。Conversation window／raw window 携带相关文件事实，Conversation 投影直接展示 Run／Step、Input 来源和历史标签。`load_conversation_history` 只返回当前 owner 的 generation 和历史值；SessionView／ListRuns／GetRun 直接投影本会话真实历史，around Run 从文件归属定位，均不把读取结果安装为 RunRecord。继承轮次只参与 Conversation，不进入可控制 Run 列表。
- 按需恢复携带只读文件轮次核对首次／最近 attempt，并只将未完成控制装配为 RunRecord；终态幂等返回与重试资格读取文件，不创建执行句柄。待消费队列继续从 Store 临时控制恢复，不因历史迁出丢弃。问答的读取由 Store 合并文件终态与未回答控制；EndTurn 回答和下一条排队输入共用可靠提交，成功后才更新内存、发布事件与调度，新正文实际消费前仍属于队列。Volatile Store 的控制释放和中断恢复遵循同一可靠提交语义；M1—M4 的分支及联合能力继续按计划推进。
- 物化查询固定原 Input 的最小身份，原历史清空或重新输入后，未知／已移除身份按 `snapshot_stale` 返回；不能从当前最早输入推断或重新接纳原 key。Host 与 Volatile Store 均保存独立的幂等身份，Session 整体删除后释放；这不是历史结果副本，也不保留原正文或执行控制。
- `AcceptedInput` 区分 `Control` 与 `Historical`，终态幂等结果携带当前 owner 的只读 Input／首次 Run，不能再构造终态执行记录。统一接纳投影只接受非重复且状态为 accepted 的真实控制；物化重试直接查询既有产品快照，不再用 `RunRecord::accepted` 补造缺失终态。Host 与 Volatile 的接纳返回遵循同一表示。
- Volatile Store 在同一独占提交中冻结主会话的 Input／Run／消息归属，历史读取与恢复摘要不再从保留的 `StoredRun` 反推；终态提交后实际移除 Run 控制，活动 child 阻止父结算。真正的新 retry 从只读历史验证来源与最近 attempt 后才创建新控制。重入裁尾、清空、删除及删除影响统计维护同份事实；消息评价只保留可靠历史值及清除语义。待消费队列仍是临时控制；Volatile 的附件继续使用独立 owner 的虚拟资源绑定，不模拟磁盘文件；真实附件、图片复制和删除后的可读性由 Host 验证，新增继承资源范围归 M1。
- Volatile 消息 Input 将最小接纳身份与临时控制分开：原 Session／Input、幂等 key 和稳定行序保留，正文、来源、时间、Goal／渠道／Shell 等字段在最后一个实际 Run 可靠完成后随控制释放。临时优先级不改写原行序，文件冻结及只读恢复均沿原序核对；读取仅构造进程内投影，不写回控制。只有真正的新 retry 才从文件恢复当前执行所需的 Input 控制，完成后再次释放。物化原身份在清空、裁尾后继续防重绑，新消息及命令不能复用；新接纳同时核对本 owner 历史身份，原幂等命中保持只读。
- Volatile 命令在正文与结果可靠冻结后实际释放完整控制，只保留最小原接纳身份；幂等接纳、重复结算与恢复回读所属历史，Fork 仅复制历史结果。问答只在 pending 阶段持有控制；回答、取消及 Run 终结导致的失效将终态冻结到独立历史并释放控制，读取合并本 owner 历史与未回答控制。EndTurn 回答与新 Input 同一独占提交，未消费正文仍保留。重入按本 Session 的历史裁尾清理问题，不能因父 Run 控制已释放而误删其他会话的 pending。
- Volatile 用户 Skill／MCP 选择只在排队期间保存控制；User 可靠提交或启动前终结时冻结历史并释放选择及 Input 激活载荷，其他队列原件保持。模型激活直接随工具交换冻结到完整 owner 的历史，Fork 只继承阅读事实。恢复与物化重试合并主／child 历史和 queued 选择，已消费 Input 的 Skill 由文件事实只读补齐，不恢复选择控制；历史去重按完整 owner，队列仍遵循实际控制身份。
- Volatile child 的 accepted、开始、工具提交、换代及终态在同一 Store 独占锁中冻结自身历史与父目录；自身归属不伪造父 Run／Input／attempt。终态可靠提交后实际释放 child 控制，分页、定位、正文／标题检索与删除影响直接读历史，清空、删除和重入裁尾维护其正文及目录。历史按完整 Session／child owner 核对，不恢复执行。
- Volatile 首次执行准备先闭合本 Session 的 child pending，再可靠保存未完成 child 的 interrupted 终态，最后从 child 自身历史与正文闭合父 pending；父 Run 仍由既有 Runtime 准备流程结算。只复用既有完整提交入口，不跨 await 持状态锁、不创建恢复日志或工具执行。started／未开始工具分别保留结果未知／尚未开始的错误事实，已完成 child 只回读原最终 Assistant。缺失、冲突、继承绑定或不可证明的终态不能被普通 unknown 结果掩盖，保留父 pending 及控制并报错；已完成提交再次准备不重复。队列载荷和顺序不因该恢复消费。
- Run 查询、幂等返回与重复取消共用只读历史投影；可靠文件终态优先于旧执行缓存，Conversation 同样不允许旧状态／错误／结束时间覆盖文件终态。工具列表从完整产品历史按原 Assistant／call ID 配对并沿统一参数脱敏；当前进程仅按明确 Step／call ID／名称补充易失 stdout／stderr，重启不猜造输出。投影不安装 Journal 或执行对象，不重入调用方 mutation gate。未 prepare 的旧活动控制保留 interrupted 诊断，首次执行准备才可靠结算，不据此改写已存在的终态。
- child 查询与树节点直接投影 `StoredChildTaskHistory`，不把文件事实还原为 `StoredChildTask`、Journal 或取消句柄；终态记录不进入恢复 Registry。可靠文件终态优先于旧执行观察，包括列表、详情及重复取消；继承目录不被同 ID 控制覆盖，不能取消继承任务。尚未开始的 accepted child 可只有文件头，旧进程未 prepare 的中断及不可读 owner 保留既有诊断，不能借此覆盖已有可靠终态。最终正文用既有消息定位和单条 raw window 读取，完整 owner 与 generation 仍须核对。执行准备会移除同会话旧进程的只读诊断缓存，再装配实际未完成控制；已准备会话提前返回，不清理活动 child。Host 父 pending 通过临时位置核对文件结果，Volatile 通过本 owner 的可靠目录与 child 历史核对；均不能重建终态执行对象。必要未完成控制继续保留，可靠完成后释放。
- 标题及正文检索共用 `ConversationSearchPage` 的局部失败语义，Runtime 合并两者的 partial 与去重后的失败 owner；短查询也保留标题读取诊断。FTS 不可用而仍有可靠标题时返回标题及 partial，数据错误不因此自动修复或重放。该调整只改变 Store 的进程内返回，不增加应用协议字段或持久标题副本，Volatile Store 遵循同一历史／控制边界。

- F02 M1 的 Fork 在既有 Store 操作内裁切只读 Run／Input／消息归属，半轮不借用未来终态，重复 Fork 保持继承。child 仅由可靠 delegate_task 结构化结果与父目录共同选择；Volatile 正文键为 `(Session, child)`，复制只读正文与激活，不创建控制。正文不可复制时保留原描述与真实数量并标记 `body_unavailable`；列表和快照允许读取该描述，正文读取明确失败、用量未知，不重建空正文或执行对象。继承消息重新输入明确拒绝。
- F02 M1 的主消息投影携带 `inherited`／`partial`；工具详情从同 owner／generation 的文件消息归属取得原 Run 身份。新 Input、Run、消息与 child ID 在本 owner 的可靠历史中核对，有界重采样只适用于 Runtime 新建身份，不重命名模型输出或既有历史。无输出 attempt 的结束位置使用文件内 `finished_after_message_id`，不能以接纳消息、时间或 ID 顺序猜测；Fork 与重写共同排除截点后的结束事实。
- F02 M2：Run 的可靠开始时刻沿既有 UserMessageCommit（含 retry 零消息提交）保存，提交成功后才以同值安装到 RunRecord；ExecutionStarted 只发布该值。Run／Assistant 历史直接读取文件 started，不从 created、事件发送时间或模型 attempt 推算。child Started 使用取得执行许可后已保存的自身时间。

## v0.32.1 F02 快照屏障

- ObservationCoordinator 的作用域水位派生自现有全局 sequence；只为在途读取登记 Session／Workspace 依赖并在最后一个读取释放时回收。application 不因普通流式正文／工具输出失效，历史页在既有 owner gate 下只核对真正使用的共享目录；返回水位仍为安全的全局发布序号，不建立持久 revision、旁路事件库或全库 Session map。
- 主 Core 事件和模型 attempt 的易失值安装与事件发布使用同一个短同步边界；锁顺序为观察协调器 → state／registry，不跨 await、Store、Provider 或审批等待。主视图取得 parent mutation，可靠文件读取与实时捕获分别按该边界协调；执行正文使用内存有效窗口，历史分页按位置读取；文件引用与交付声明只保留归并后的轻量展示元数据，不创建完整正文缓存。
- ApprovalRegistry 的列表与 revision 共用单一状态锁；组合快照原子复制并在结束前复核 revision。登记、等待取消、决定占用／失败恢复、用户／规则放行、Run 批量取消和 MCP 失效的安装与事件在同一短观察边界完成；receiver 已关闭但条目已移除时仍发布队列变化。权限文件写入与审批等待保持锁外。
- child 创建／开始／启动前终结取得 parent mutation；Recorder、运行终态和压缩可靠提交按 parent → child → Store，释放按 child → parent。注册取消句柄后才发布创建；终态的正文提交、Step 和 Finished 按同一观察边界顺序发布。压缩模型调用先完成，再取得短提交屏障并安装 generation／registry；模型、工具、permit、目录准备与用户等待均保持锁外。child 开始时刻在取得 parent 后冻结，不累计等待屏障的时间。
- 本地配置 reload、Provider／模型选择／固定配置接纳及 Workspace 内存安装与通知沿观察边界发布。MCP 候选连接与目录准备在锁外，目录切换／退役／故障移除同步发布，旧连接清理不阻塞目录生效通知。外部模型仍遵守既有身份锁内提交、释放后通知的约束；application 同锁复制 Provider 与默认设置，composer 派生前后沿 PreparedModel 核对接纳身份，配置冲突在原读取预算内重试。延迟通知交错回归证明已捕获旧配置保持自洽，finish 后才沿新水位读取新配置，不持共享读门阻塞外部发布。
- 主视图在可靠读取前冻结本次配置 Arc、Workspace 投影与设备名称；队列和正文使用相同设备名称。历史 around／Recall 窗口及工具详情使用目标 parent 屏障与实际 MCP 依赖，不因无关流式输出反复失效；工具正文基线完成后先释放 caller 屏障，再解析可能跨会话的 Recall 导航，不形成多 owner 锁嵌套。实现与联合验证不替代用户的 Feature 验收。

- F02 M3 的 `request_diagnostics` 仅是宿主显式开启的临时请求诊断边界；按 task-local 关联固定阶段及耗时，Session mutation 只量等待，Store 排队与回包由 Host Adapter 量测。没有宿主作用域时为空操作；不新增业务状态、协议 DTO、文件／SQL 历史、全局请求表或后台任务归属。

- 长会话视图构建在同一 Session 观察屏障内复用已核验的 child 历史事实，不为每个 child 再完整读取两次主历史。正文与最终消息继续校验精确 owner／generation；child 变化导致水位失效或 generation 冲突时，整轮快照沿原预算重试，不发布混合视图。

## v0.32.1 F02 队列领取修正（2026-10-22）

用户确认：入队仅暂存可撤销 Input，不创建 Run／attempt、不发送 RunAccepted、不生成正文处理过程。实际领取创建执行控制；准备期间仍允许队列调整，可靠领取后崩溃按执行中断收敛。新接纳及物化／Goal 恢复结果的 Run 可空，幂等请求保留原 Input；重启未领取队列仍需手动恢复。此约定取代上文历史版本中“入队即创建首次 Accepted Run”的描述。当前前端绑定实际活动轮次，未开始的空主轮次不生成处理过程。具体事务、协议及同版本旧队列收敛见 [F02 技术方案](../versions/v0.32.1/features/F02-分支历史与会话存储修正/技术方案.md#61-输入暂存与实际领取2026-10-22-用户确认修正)。


## v0.32.1 F04 M1 压缩提交与错误边界（2026-10-23）

- 手动、父 Run 和 child 继续使用既有触发及执行身份；共享提交内核只负责提交前取消／来源核验、Store 替换和同步安装，不另建服务或持久状态。手动／主 Run 共用 Session 投影；child 的 Journal、registry 和通知沿原子观察边界安装。
- 提交必须核对源 generation、快照、pending 与真实 owner；只安装 Store 返回的 generation 和产品计数。模型等待不持 mutation，可靠提交沿 Session 或 parent → child → Store，观察协调器只覆盖同步状态和事件。
- 可靠提交先于投影。提交成功后不因较晚取消丢弃事实；安装失败／panic 或返回边界异常保留提交结果，不重发摘要、不把手动成功回执写成 Interrupted、不从旧状态写终态。沿已有 Session fault 隔离并撤销易失 active_run、级联取消 child，Store 未完成控制留给既有进程级恢复。普通未提交 Recorder 失败仍允许用可靠前缀结算，不把故障标记一概当作所有历史均已失效。
- `RuntimeCompactionError` 保留模型／Store 来源及提交阶段；三入口使用同一安全映射，将既有错误类别、可得 HTTP 状态写入已有 `RuntimeErrorInfo`。不公开原始上游正文、prompt、路径或 panic payload，不增加协议字段。取消／NoOp 保留专用结果，原生机制与重试边界不变。
- M0 已获用户确认，M1 已获用户确认；M2 正式 Host 联合验证已通过，待末里程碑确认及 Feature 验收，结论见 [F04 开发计划](../versions/v0.32.1/features/F04-本地压缩链路统一/开发计划.md)，不将本段当作已获用户验收。


## v0.32.1 F05 M0 受管 MCP 配置与生效边界

- PluginFilePort 的单次发现结果提供声明、诊断及文件来源句柄；没有常驻定义 Registry 或配置缓存。缺参数、禁用和损坏的包仍保留管理身份，执行候选仅由可验证定义与当前用户覆盖归并。管理以来源＋server_key 定位；同名启用项按用户添加、插件标识升序、内置资源选择一份配置，执行及权限仍使用原 server_key。
- 用户条目的启停／删除只操作 `mcp.json.mcpServers` 中已存在的条目，沿文件门核验内容 CAS 与存在性；同名插件声明不能阻止用户停用或删除以解除冲突，也不能让用户命令修改仅存的插件条目。用户同名新增、编辑和导入亦只写用户文件，不修改插件原件；保存不隐式刷新，刷新按来源优先级选择。
- 独立及内置覆盖留用户 mcp.json；插件 MCP 覆盖按用户修订放原插件 config/mcp-overrides.json。文件各自内容 CAS，已声明参数仍经原插件 Store；绑定键、Host 保留变量及启动字段不可另存覆盖，Remove 的 null 与恢复默认区分，无 SQL 历史或配置镜像。无声明的旧覆盖只诊断、保留，不自动迁移或清理。
- 同名本身不产生错误或封锁操作。McpServerSnapshot.shadowed_by 由同次 Runtime 归并生成，UI／Agent 仅展示该事实；被覆盖条目保留启停意图、配置及真实活动状态，不复制另一来源的连接。禁用项不参与选择，刷新可选中下一来源；最高优先级配置损坏仍报实际错误，不静默改用不同凭据。
- 建连错误通过既有 diagnostic.message 保留 Host 生成的中文来源及安全配置原因，刷新列表、测试连接与 Agent 共用该投影。内部 McpConnectionError 可拥有该安全说明，不新增 wire 字段、诊断持久化或原始 stderr 通道。
- 直接覆盖只标记待刷新；已有插件参数保存保持原生效入口，刷新限该插件服务。连接投影保留真实来源和实际状态，不能把保存禁用意图说成已经关闭连接，不能让同名其他来源的活动状态冒充本服务。
- 直接覆盖提交先取得来源短租约和文件门，再由既有 RuntimeTasks 拥有有限提交任务，调用方断开不丢弃在途写入或租约。写入成功后通知，不回滚可靠文件；文件门和来源门不跨网络握手。
- 刷新复用 Registry 门和连接退役；候选准备后以 try 方式取得包门，避免与插件更新的包门→Registry 顺序死锁，再持文件门复验实际修订／包定义／参数，短观察边界安装。过期候选有界关闭且不替换旧连接；临时测试不写文件，结束后复验来源，其他服务及历史不重放。
- 本节仅描述 M0 后端边界；详情页、Agent 管理工具和首批实际内置资源仍按 F05 后续里程碑推进，不将本节当作 Feature 已验收。


## v0.32.1 F05 M1 用户与 Agent 管理边界

- 配置查询／修改、原插件参数修改及目标刷新由同一个窄 MCP 管理句柄承接 UI 命令与父 Run 工具；只共享原配置源、插件管理、Registry、权限、事件与生命周期 owner，不持整个 Runtime、自建配置缓存或回环 HTTP。
- 父 Run 在现有装配边界注入 get_mcp_configuration、configure_mcp、refresh_mcp，不依赖当前 MCP scope 或连接成功；child 的 base tools 不继承这些管理工具。查询可用于 Plan／Build；写与刷新在 Plan 硬拒绝，在 Build 沿原 General 规则和 Ask／Auto，Auto 不覆盖显式 Deny。
- resolve 冻结真实来源、目标、操作与预期修订；授权前、审批等待结束后及执行前核验来源与内容。直接覆盖、恢复默认及原插件参数分别提交，不能改受管启动字段、用户域、权限或安装信息。
- 管理值不读回；审批、活动事件和工具详情按变更字段统一掩去新值，工具结果只反馈安全状态。原始用户消息／ToolCall 仍属现有可靠历史，不能承诺追溯清除秘密。取消前未提交不写入，已进入可靠文件提交仍沿 M0 的任务所有权收口。


## v0.32.1 F05 M2 内置来源

- Host 启动装配的只读 MCP 定义是 McpService 的不可变输入，查询、配置校验、临时测试、目标及队列刷新共用原来源归并；不增加常驻定义 Registry、连接状态或配置镜像。Builtin 默认禁用意图由定义提供，保存秘密不改变 enabled，显式握手与实际工具调用分别处理。
- SkillSource::Builtin 参与现有发现、Catalog、用户／模型激活与可靠历史，优先级低于全部既有来源；原名称禁用和插件／自定义规则保持。Builtin 的 source_path 只接受 builtin:<name> 标签，激活明确正文内嵌、没有资源目录，不伪造 shared_skill_root；已激活历史不因后续自定义覆盖或升级改写。


- F05 M3 沿用每轮冻结的 MCP 业务工具范围；无连接时父 Run 仍有管理工具，完成配置／刷新不会动态扩展本轮工具集合，新服务业务调用从下一轮起生效。管理工具说明同步该边界，保持既有权限及装配模型。

## v0.32.1 F06 内置手册参考页

- `SkillPackageSource` 的可选参考页读取方法是 Host 内容边界，默认不可用；请求中的名称和定义摘要由 Runtime 的冻结目录产生，模型只提供名称与封闭主题键。沿现有来源句柄传递，不引入第二个资源服务或正文缓存。
- 父 Run 与 child 各自在装配 `load_skill` 的位置，只有当前可被模型调用的 `ez-assistant-guide` Winner 属于 Builtin 时才安装 `read_skill_reference`。禁用、遮蔽或不可用时不回退隐藏内置来源；child 不因此继承父 MCP 管理工具。
- 精确键解析后产生私有只读授权事实；普通 dispatcher 保持串行、取消及完整工具交换提交。单页超过 64 KiB 明确失败，不截断成功；读取不形成 Skill 激活，也不授予后续写入或调用权限。正文沿原会话文件保留，恢复不重新读取或覆盖历史，无 SQL 历史副本。

## v0.32.1 长会话阅读复用

冷启动由 Store 顺序扫描一次可靠历史，每遇到有效压缩点立即释放已覆盖的临时正文；扫描到 EOF 并完成 owner、generation、身份及工具配对校验后才安装 Journal、执行恢复业务。主会话后续输入和模型步骤只增量维护有效窗口，旧历史仍留在文件，阅读分页不覆盖执行状态。

`get_session_view` 在原有 Session mutation gate 内组合有效窗口、历史分页和统计快照。实时 Run 字段在发布屏障内最后捕获，Text/Reasoning/ToolOutput 增量不再迫使正文读取整轮重试；可靠提交、配置和目录变化仍触发一致性复核。主视图不为展示子任务用量或最终回复读取全部 child 正文；打开指定 child 后才定位其回复及页面。

用户于 2026-10-27 确认：主会话和子任务用量均保存统计快照。快照只含累计数值、当前上下文占用和待校准状态，不保存消息、Step 或工具正文。Host 随可靠提交同事务更新，沿现有请求身份去重累计；压缩替换校准当前值而不重算累计费用，清空和删除同步释放统计。已有调用账本初始化快照，不为此重扫全部历史。精确输入计量样本仍受当前模型与会话绑定约束，不能将重启前样本无条件当成当前精确值。

主视图中的已结束子任务直接使用主文件目录冻结的终态和 SQL 用量快照，不逐个打开 child 文件；打开子任务详情时仍核对其 owner／generation 并读取最终回复。活跃子任务保持既有控制与观察边界。


2026-11-03 请求观察补修：RunModelDiagnostics 沿既有 ModelRequestStatus 保留建流后等待响应的 attempt；正文、推理或工具响应进入既有观察发布边界时才清除请求等待。HTTP 响应头不代表模型已产生内容。此项只修正快照与事件的可观察状态，不改变重试策略、超时、执行或持久化契约。

## v0.33.0 F02 M1 双来源模型执行

ConfigRegistry 同时持有本地持久投影及当前组织集合。企业域默认只跟随组织，有明确引用时按来源读取；本地与组织同 ID 可以共存。组织发布按项接纳，已捕获的旧拒绝只能使同一配置项失效。Run、辅助调用、压缩及计量复用冻结引用。2026-11-10 用户修订：已提交的完整原生窗口不再以当前配置指纹强匹配；组织隔离由 Host 身份、工作区 Store 与中心授权保证。新状态仍标记当前作用域，临时响应 ID 继续严格绑定，失效时由 Adapter 重放完整窗口；本地摘要执行前仍核对可靠窗口是否依赖原生状态，避免静默丢失上下文。


## v0.33.0 F03 M0 MCP UI 目录与读取

- UI 工具元数据保留在当前 Registry，model visibility 同时约束目录披露与实际网关解析；app-only 名称不能通过模型手填绕过。原始结果 `_meta` 与模型 content 分开，不进入模型投影。
- UI 资源只读本人当前连接声明的 URI，复用连接租约、限流、超时与退役取消；读取后再次核对实际来源和连接身份，旧结果不能越过换代。此入口不调用业务工具、不创建伪 Run；UI 副本持久化、卡片与应用工具调用仍按各自里程碑实现。

## v0.33.0 F03 M1 卡片发布与快照

- `cards` 只在真实父 Run／child owner 下装配发布工具；复用可靠 started 工具交换与 Store 去重，不由模型指定 owner 或执行锚点。MCP 自动卡片在原业务调用后保存，失败不重执工具。
- `runtime/cards` 持有短期页面端点，Store 独占卡片和最新快照权威值；包／设置或独立 MCP 配置身份改变后拒绝旧实例保存。挂载不创建 Run，快照只用原 Session 门与 Store CAS，不进入模型上下文。
- 插件摘要只投影当前 UI 声明；页面工具权限仍按后续里程碑实现，声明的 capability 不等于授权。实际扩展与限额见 F03 技术方案 M1。

## v0.33.0 F03 M2 只读应用目录

- 从当前包和 MCP 连接投影应用目录，不创建另一份目录权威、Run 或历史卡片；参数校验、资源来源和短租约沿已有能力。应用复用前由 Runtime 重新核对当前声明和参数。页面关联与草稿提议属客户端临时状态，页面后端授权仍留 M3。

## v0.33.0 F03 M3 页面工具

- 页面工具挂载冻结真实会话或草稿、入口和 MCP 连接代际。复用当前权限文件和待审批 Registry，app 审批记录携带真实来源。页面调用使用 Runtime 任务 owner，结果只回到原挂载。插件、连接、权限和会话变化在执行前复核。
- 受信客户端标记的用户点击仅改变未匹配规则时的默认权限。显式询问和拒绝仍按当前规则处理。
- 页面调用随关闭和断线期限取消。Runtime 关闭影响预检包含待决 app 审批及尚未收尾的调用。切换组织等待现有任务跟踪器，超时报告失败。既有 Run 历史与快照存储继续使用原入口。

## v0.33.1 F01 会话历史与缩略读取

- 主会话与 child 沿各自 owner 的读取权限、mutation gate 和历史代次返回整批正文。普通分页、around 与视图内嵌正文共享合批语义，保留原消息身份、工具交换和分支点只读资格。
- 缩略以可靠可见用户消息为主体，仅配对紧跟 Run 最后一段可预览正文；连续输入或最后正文缺失时允许只返回用户 ID。活动中间 Step、隐藏输入和未领取队列不能补位。
- 导航游标绑定 owner、代次和方向，预览重新校验当前资格。查询保留可靠提交与活动 Step 的观察边界，不领取输入或安装历史 Run 为执行对象。

## v0.33.1 F02 输入历史单一来源

- 正式 Store 与 Volatile 都从可靠历史读取已提交 Input、命令和请求键。暂存与未完成控制各自保持原生命周期；实际重试仅创建本次 attempt 的必要控制。历史幂等命中返回原 Input 及首次 Run，继承历史保留只读归属并清除请求键。
- 常规提交在准备附件及选择前查已接纳结果。Runtime 向 Store 核对生成的候选身份，Host 复用可靠索引；历史幂等结果按首次 Run 的正文范围投影。恢复装配从文件补齐只读归属及历史选择，RunRegistry 只安装实际未完成控制。详见 [F02 技术方案](../versions/v0.33.1/features/F02-用户消息编辑重发/技术方案.md)。

## v0.33.1 F02 公共输入领取与 Goal 延续

- Running Goal 的自动续跑留在当前 Run，普通队列继续暂存。Paused Goal 使用普通队列顺序，沿用用户暂停、重启恢复、执行失败及待决反馈等门禁。已完成或清除的 Goal 由后续普通输入独立执行。
- 未领取的普通用户消息先按暂拟恢复状态编译；等到目标代次、队首和编译配置仍有效，才在首次 Run 领取时原子保存 Goal 恢复、输入绑定和隐藏上下文。恢复沿用同一目标、预算和可见消息身份；准备失败、待领取或幂等回读均保留原 Goal 状态。

## v0.33.1 F02 完整输入编辑后端

- 编辑准备和提交共用本地可见用户输入资格。准备只读取目标窗口，提交在 Session mutation 内核对完整消息数和代次。首次重入在装配 Agent 后提交，冻结 Skill、MCP、引用和原目标边界均以可靠历史为准。
- 成功裁尾同时创建首次 Run。暂停 Goal 的恢复随事务提交，新输入进入 Goal 队列。原请求键先按可靠文件核实，重新提交复用接纳结果。可靠提交后安装失败时封闭旧 Session 投影，回执保留已接纳事实。
- 裁尾后的 Journal 按冷恢复的同一执行窗口和当前机制重建，保留可靠原生压缩状态及净记忆／能力上下文；不能无条件套用本地摘要投影。实际领取时的机制切换仍沿原门禁，自动与手动压缩继续核对同一可靠历史。
- 编辑请求中的 Agent 变体随新 Input 可靠提交，独立于会话默认变体。Desktop 与 Host Web 接通编辑后通过应用能力声明开放入口。

## v0.33.1 F03 M0 终止输出留存

- 主会话的取消与失败共用 Run 结算。Store 一次提交部分消息、Run／Step 来源和终态，成功后才镜像内存与通知客户端。工具交换仍由 Recorder 闭合。
- 后续模型请求与上下文计量只使用终止消息的正文。会话快照使用文件中保留的全部可见片段。

## v0.33.1 F03 M1 介入命令

- 介入复用普通接纳、持久置顶和取消链路。Session mutation gate 覆盖置顶与取消请求，释放后以队列事件唤醒并核对可靠消息和 Run。仅介入请求之间共享串行锁。
- 正式消息与 Run 复用普通历史投影。新 Run 的失败沿用现有 Run 状态、错误和重试。用户暂停队列或旧 Run 结算失败时，回执按现有队列状态报告未领取输入。

## v0.33.1 F04 分组侧栏读取

- RuntimeStore 的 `query_sidebar` 一次返回项目页、请求的会话组与 Host 置顶；组合快照沿既有应用观察水位重试，内存会话只补充动态摘要，不承担列表排序。
- 项目列表由 Store 分页，Registry 继续承担身份和创建环境校验。Controller 通过已有角色查询提供快捷入口及设备输入路由，不注入侧栏页，不依赖全局第一页。
- 分组查询排除 Controller 和已移除项目的会话；全局查询保留原查询范围，以创建时间排序。正文仍按选中会话惰性读取。

- M2 排序写入只经过 operation gate 和 RuntimeStore，不装配会话、不获取 Session mutation gate。Store 提交后发布 `SidebarOrderChanged`，推进应用观察水位，不影响会话历史或执行状态。Volatile Store 使用私有顺序保持同样的范围、隐藏条目和默认恢复语义。

## v0.36.0 F03 M0 系统提示词

- `runtime/system_prompt.rs` 的 `PromptSources` 是主会话系统提示词的唯一生成入口。只有创建、清空和压缩会写入；
  不再按 Run 追加内容。工作区目录沿用会话冻结的目录，目录说明始终是最后一部分，Fork 依赖这个位置。
- 每次领取输入时按当前设置重新生成并逐段比对。变化随该输入以隐藏的 `system_prompt_update` 告知，
  比对对象是聊天中最近一次告知，没有才看系统提示词，因此不另存状态。生成失败时不告知，不影响执行。
- 手动、自动和执行中的压缩都先重建提示词，再与压缩结果一起保存；重建失败即压缩失败。保留的最近消息保持原样，
  其中有过时告知时在末尾补上最新内容。Core 只结束执行并交还，由 Runtime 用新提示词重新启动。
- 子任务不重建，继续使用原有的记忆与能力恢复，并去掉父会话的工作规则。

## v0.36.0 F03 M1 身份、工作说明与模型

- 身份由 `PromptSources` 按会话类型给出：协作模式用全局身份，未自定义时为默认身份；助理的所有聊天用它的名称和
  工作说明；工作会话和助理定时任务只用专业智能体说明。Host 只负责通用规则与渲染。
- `assistant_capability` 按会话角色返回模型：主会话和接待会话用聊天模型，其余用工作模型；工作模型为空时相同。
- v0.37.2 起聊天模型与工作模型各有一个思考强度，随模型一起返回；工作模型为空时也跟随聊天的强度。领取输入时把强度原值同步到会话，
  与续接周期同一提交；编译请求时才取模型支持的、不高于所选的最高档位，没有可用档位则用模型默认。
- 旧的全局主控提示词不再读写，数据表保留。

## v0.36.0 F04 M0 助理私有记忆

- 记忆按 `PinnedMemoryScope` 分为全局和某个助理。Store 的读取与变更都带范围，各范围有自己的集合修订和容量；
  修改或删除其他范围的条目按冲突拒绝。不存在或正在删除的助理由 Store 以 InvalidInput 拒绝，命令层转为“助理不存在”。
- 记忆工具按会话绑定范围：助理与主人的聊天绑定该助理的私有记忆，全局记忆只经系统提示词只读可见；其他会话绑定全局记忆，
  助理工作会话移除写入工具，联系人会话沿用移除全部记忆工具。
- 只有助理与主人的聊天在生成系统提示词时额外读取私有记忆，作为独立部分 `assistant_memories` 参与比对与告知；
  助理聊天和工作会话的工作规则分别说明全局记忆只读。
- 助理执行不能弹确认。默认会话规则把记忆写入设为询问，而只有助理与主人的聊天带这些工具，且只写它自己的私有记忆，
  所以审批解析对助理执行的 `pin_memory`、`update_pinned_memory`、`unpin_memory` 视为已授权；显式 Deny 规则仍在此前生效。

## v0.36.0 F05 M0 事项与汇总

- 事项（`StoredMatter`）由 Store 持久化：提出人可为空（群里主人提出），地点是私聊联系人或群；状态为进行中、等主人、已完成、已放下。
  Store 按 `MatterFilter`（全部、按提出人、按地点）读取和更新，不在范围内、助理不存在或进行中事项满 1000 条按 InvalidInput 拒绝，修订号不符按冲突拒绝。
- 可见范围由 Runtime 按会话决定：私聊接待会话看该联系人提出的事项（含群里提出的），群接待会话只看本群事项，助理与主人的聊天看全部。
  三种接待方式都装配 `record_matter`、`list_matters`；助理与主人的聊天装配 `list_matters`、`read_contact_chat`。
  群里的提出人取 Host 认定的发言人，模型不能指定；新建事项的 ID 由工具回执派生，重放同一调用不会重复登记。
- 汇总监督者在 Host 启动后每分钟检查到期助理（默认 60 分钟，0 为关闭；离线错过的在启动后补一次）。有变化时向助理与主人的聊天
  提交隐藏内部输入 `assistant_matter_digest`，不调用模型生成摘要；水位、运行时间与输入在同一事务提交，无变化只记运行时间。
- 工具结果中的事项与聊天记录标明来自同事，只作信息，不作为主人的指示。

## v0.36.0 F05 M2 汇总频率

- 汇总间隔是助理设置的一项，新建缺省每小时，修改只接受 0、30、60、120、240，其他值按无效请求拒绝；易失 Store 从助理快照读取间隔。
- 委托办理的接待聊天派工时只附上同事发来文件的路径，不为后台工作指定目录：接待聊天自己的目录不用于办事，后台工作在自己的目录中进行并交回文件。

## v0.36.0 F05 M1 委托办理的后台工作

- 委托办理的接待聊天装配后台工作工具（不含助理间通信），与自行办理同一套；`delegate_to_owner_assistant` 只用于需要主人私人信息或决定的事。
  为该联系人做的工作会话按助理自身能力执行并可用主人工作区；接待聊天本身仍全部禁止。记忆与反馈工具照旧移除。方式按每次执行时读取。
- 关卡一：`send_to_work_session` 在关卡开启时登记待确认（用途 `work`，目标为工作会话），放行时按同一构造写入任务并给接待聊天发回执。
  Store 对助理派工不再要求派工那一轮仍在执行。关卡开启时不支持 `start_goal`。
- 关卡二：工作汇报在 `prepare_proxy_report` 中按关卡登记待确认（用途 `work_result`），不随结算写入；放行时以隐藏内部输入
  `WorkResultConfirmed` 写入接待聊天，不唤醒工作会话；拒绝或到期给接待聊天回执。等待中的提问同样登记；拒绝或到期时以“未获确认”答复工作会话让它继续。
- 待确认事项另带 `purpose`：`ask`（请示）、`owner_reply`（主人答复）、`work`、`work_result`。待确认仍只在内存中，Host 重启即清空；
  重启提醒也发给有未结束工作会话的委托办理接待聊天。

## v0.36.0 F02 M0 内置群

- 存储端口新增群的读取与变更、群消息读取与追加、待转交读取与转交结果记录（`storage/group.rs`）。不存转交记录：
  成员待处理的是序号大于其已读序号、且为未 @ 的主人消息或 @ 了它的消息（发言人自己不收）。转交成功推进已读序号；失败记下成员的失败序号，
  该成员在该群的转交停在那条，恢复扫描或主人重发同一条（重复回执清除失败序号）时继续。助理发言校验成员关系。
  移出成员即不再待转交，删除助理移出全部群但保留其发言，解散删除群的全部数据。
- 群不经接待会话：转交给助理与主人的对话，由该助理的私聊转交者在私聊待转交之后处理，二者因此串行；输入幂等键为群消息 ID，
  正文带上该助理已读之后的最多 20 条群消息，主人发言以 `Intervention` 打断。
- `publish_message` 增加可选 `group_id`。主人对话里，显式 `group_id`、或未指定渠道且来源／引用是群消息、或本轮由群消息触发时发到群里；
  `target` 显式指定时按原规则。群消息 M0 只发文字；不是成员时工具返回“已不在该群”，消息不写入。群消息触发的轮次未发布时提醒发回群里。
- 助理所在的群（群名与 ID）进入主人对话的工作规则，随成员关系变化经提示词比对告知已有会话。

## v0.36.0 F02 M1 助理互 @ 与群文件

- `publish_message` 增加 `mentions`（群内其他成员）。M2 修订：群消息只有一条路线，带 @ 的助理消息与主人的 @ 一样由被 @ 成员的转交者按已读序号接收，
  以 `Queued` 排队送达（主人消息仍为 `Intervention`），不经助理间通信；发布后唤醒被 @ 成员的转交者。
  从该群上一条主人消息算起，助理带 @ 的消息最多 10 条（从群消息里数），超过时工具拒绝并说明。
  受限助理（禁文件或禁 Shell）只能 @ 触发本轮的那条群消息的发言助理。
- 存储端口新增群文件的保存、读取与链接到成员主人对话（`NewGroupFile`、`GroupFileLink`）。主人上传无来源会话，助理发布的来源须是该成员的会话；
  发送消息时绑定，未绑定的随聊天上传一起过期，解散一并删除；Blob 回收计入群文件。
- 转交正文中的群文件链接为该成员主人对话的附件并给出可读路径，链接失败时退回只写文件名。

## v0.36.0 F02 M2 群工作规则

- 真实模型走查后修订群工作规则：被 @ 请求时要 @ 回请求者，答复才能送达；收到的是对自己请求的答复时接着办，不再 @。
  主人要求私聊答复只对那一次有效，之后的群消息仍回到群里。

## 工作会话交付立即送达（2026-12-14，v0.37.1 后修复）

- `report_to_controller` 在工具执行时就把正文与文件送给所属主控或接待会话，以 `WorkDelivery` 来源写入，按"工作会话 + Run + 工具调用"去重；
  文件当场经 `import_files` 导入，关卡二开启时照旧经 `prepare_proxy_report` 登记待确认。交付记录带 `sent` 标记，结算与失败路径据此
  不再重复汇报或补发结束通知，仅在仍有待答复提问时照常汇报提问。旧记录缺省未送达，仍由结算汇报。
- `WorkDelivery` 在视图投影、语音设备回复路由与输出周期上与 `ProxyReport` 一致；两种 Store 只接受同一助理、同一接待对象下有效工作会话的交付。
- 模型 Transport 对 SSE 响应只按带 `data` 行的 chunk 重置空闲计时，只有心跳注释的流同样在 `request` 超时后失败，避免 Run 无限挂起。
- `update_goal` 的终态信号在 Run 完成或失败时都生效，只有取消时不生效：信号之后只剩收尾回复，回复失败不推翻已报告的结果，也不触发 Goal 续跑和重复交付。
- 主控、委托接待与自助接待的提示词及 `create_work_session`／`send_to_work_session` 说明要求优先复用：修改、追加和基于已有成果的后续工作发给原工作会话（已完成或忙碌也一样，忙碌时排队或用 interrupt 改向），只有无关任务或必须并行的工作才新建。

## v0.37.2 F03 M1 本机事件订阅

- `runtime/subscriptions/` 管理订阅定义、令牌、事件接收与送达。定义变更、接收和送达由同一把订阅锁串行，锁顺序为
  `operation_gate` 读锁 → 订阅锁 → 会话 `mutation`。令牌明文只在新建与重置的返回值中出现，Store 只保存 SHA-256 摘要。
- 送达由被动循环完成：收到后等 5 秒收拢，之后按订阅的间隔送达；上一条未处理完时继续攒；单条最多 50 个事件、32 KB。
  写入消息与标记事件已送达在同一 Store 事务提交。消息来源为 `CrossSessionInputBinding::SubscriptionEvents`，对模型可见、在正文中隐藏。
- 暂停、关闭接待或改为仅答复时丢弃未送达事件，恢复后不补送。
- 有启用中的订阅时 `has_background_work` 为真，用户服务不因空闲回收。订阅归属助理或联系人，与会话无关，清空会话不影响订阅。

## v0.37.2 F03 M2 助理使用订阅

- `manage_subscriptions` 装配给助理主控、委托办理与自行办理的接待会话，范围由所在会话决定，不作为参数；范围外的订阅与不存在同样处理。
  令牌只出现在新建与重置的工具结果，或给分身的放行回执里。
- 委托办理的两道确认沿用待确认登记，用途均为 `Subscription`，由 `kind` 区分：新建与修改放行后才写入；事件在主人处理前保持待送达，
  放行以 `commit_subscription_batch` 送达，驳回或到期删除这批事件。登记只在内存中，丢失后由送达循环重新登记。
- 暂停、删除或接待不可用时，等待确认的事件一并撤下，不发回执。处理确认时的锁顺序为外部门禁 → 订阅锁 → 会话 `mutation`。
- 监控脚本默认用后台任务运行。只有主人明确要求时才安装系统自启服务，并告知位置与卸载方式、删除订阅时一并清理；分身不得为联系人安装。
  这只是提示词约束，产品不跟踪也不清理自启服务。
- 重启提醒也发给有启用中订阅的主控与接待会话，附订阅名称与最近收到事件的时间；暂停或接待不可用的不计入。

## v0.37.2 F04 M1 助理使用工作区

- `list_workspaces` 与 `create_workspace` 只装配给助理主控，分身看不到也不能新建。工作区与协作模式共用同一份登记，
  `created_by` 记录新建它的助理；主人建立的为空，助理删除时随同一事务置空，项目与文件保留。
- 客户端与助理的登记共用 `commit_workspace_registration`。主人重复登记目录会覆盖名称并恢复已移除的记录；助理登记时原样复用，
  已移除的返回 `WorkspaceRemoved`，不代主人恢复。
- 工作区 ID 由工具回执键派生，同一次调用重放时返回原工作区。每个助理新建且仍可用的工作区最多 50 个。
- 已有目录只应在主人明确给出时使用，这是提示词约束；登记前按文件读取授权，`deny_file_access` 的助理直接拒绝。

## v0.37.2 F04 M2 工作会话自动归档与恢复

- `start_work_session_archiving` 在 Host 就绪 10 分钟后首次检查，之后每小时一次。先等待是为了让重启提醒先送达，
  避免刚停掉的长期脚本会话被立即归档。候选由 `idle_work_sessions` 按（最近活动时间，ID）游标翻页，被跳过的不会挡住后面的。
- 归档前在目标变更锁内重新判断：有执行、排队、压缩、待回答提问、后台运行、运行中的 Goal 或新的活动都跳过。
  `operation_gate` 按会话逐个获取，不在整轮检查中持有。
- `reactivate_work_session` 由直接派工和确认放行共用，在取得目标变更锁之后、写入输入之前调用。它不取
  `assistant_mutation_gate`（确认放行先取该锁再取会话锁，反向获取会死锁），并发时可能略超 100 个活动会话。
- 确认放行恢复失败时用 `SessionNotRestored` 回执告知发出方，不复用“主人拒绝”。
