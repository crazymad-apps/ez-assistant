# runtime-host 模块约束

> 在途演进：[v0.25.0 功能设计](../versions/v0.25.0/功能设计.md)与
> [技术方案](../versions/v0.25.0/技术方案.md)均已确认并定稿。M0 已实现访问配置、密码、普通登录及 HTTP／HTTPS 接入（M2 反馈统一为同一端口），已完成验证；M1 已完成正式 Web 内嵌、登录与访问设置；M3 文件读取与目录接口已实现并完成本轮验证；M4 Host PTY 已接入并完成本轮验证、待用户确认；
> 历史版本中的纯 loopback／进程 token 规则由文末 M0 说明覆盖，后续方案不能当作已交付能力。

## 模块定位

> C03 M0 更新：下文历史版本条目中的根 `config.toml`、个人 `data/` 等位置，由本页末尾的 v0.27.0 配置与用户域规则替代；其余既有职责继续有效。

`apps/runtime-host` 是 EZ Assistant 正式产品的 Runtime Host 进程入口。它装配
`assistant-runtime`、具体 Agent/Provider/Tool 能力和 HTTP 应用协议，但不持有 Session、Run 或
Conversation 的第二份权威状态。

2026-09-10 已确认产品方向：Desktop 与 TypeScript Client 是同级产品，各自分发包内置 Host，
可独立安装或同机共存。Host 是共有运行组件，不作为独立产品分发，其独立进程和业务职责不变。
同一用户、同一 Runtime Home 默认共享一个实例。Client、Desktop、Host 都携带当前版本及
应用协议最低兼容版本，同一发布版本使用一致的下限定义；每次连接初始化须检查双方当前版本
均达到对端下限。不满足时当前客户端提示启动／连接失败，保留已有 Host 及任务，不自动停止、
替换或另开实例。v0.25.2 M2 已实现应用准入并获确认；M3 生命周期完善已通过本机隔离验收。

2026-09-10 用户补充数据库准入方向：数据库独立持久保存最低兼容 Host 版本；Host 持有实例锁
后先只读检查，在满足下限前不得执行迁移、业务写入、修复、FTS 初始化或持久日志模式变更。
不兼容时沿用启动诊断且不开业务服务，保留原数据。存储下限与应用协议下限分开，结构、字段
语义及持久化格式均属于存储兼容范围。下限与破坏兼容的迁移原子提升，不自动降低；元数据
落点和现有高版本库拒绝、账本校验的衔接已在 v0.25.2 M1 编码，macOS 隔离数据库与真实旧 Host 回退验证已通过，M1 已确认。

Client 架构替换不得影响 Host 独立构建和运行。Host 不依赖 Client 的源码、构建脚本、随包
Node、配置草稿、心跳或生命周期代理；配置、discovery 与本机管理入口由 Host 拥有，契约
不绑定 Client 的实现语言。systemd 直接执行 Host，不能通过 Client 包装脚本或私有运行时启动。
Client 升级不能隐式迁移 Host 数据或替换在用 Host 来源；具体验收见 v0.25.2 技术方案 A23。

本模块不是 `tools/*` 验证宿主，也不因独立进程形态自动成为系统 daemon、LaunchAgent 或常驻
Worker 池。

修改前必须同时阅读：

- [`Agent 系统技术架构`](agent-system.md)。
- [`assistant-runtime 模块约束`](assistant-runtime.md)。
- [`assistant-protocol 模块约束`](assistant-protocol.md)。
- [`Rust 编程规范`](../specs/Rust编程规范.md)。

## 职责

- 解析并校验进程级启动配置，构造正式 `AssistantRuntime`。
- 装配具体 Provider、Agent Factory、工具 Adapter、Authorizer 和 Runtime 依赖。
- 承载 HTTP 路由、连接生命周期、流式上传、SSE 事件投影和安全边界。
- 把跨进程 Command 转交 Runtime，把 Runtime 快照、响应和事件投影到连接。
- 处理进程信号、停止接收新连接、调用 Runtime 受控关闭并清理自己拥有的 endpoint。
- 输出脱敏的启动、关联 ID、状态、耗时和错误信息。

## 数据与状态边界

- Session、Conversation、Run、Journal、取消和调度状态只存在于 `assistant-runtime`。
- Host 可以持有连接、传输缓冲、进程配置和具体资源句柄，但不能复制 Runtime 业务状态机。
- `SessionToolImage` 预览在重验 Session 边界、普通文件及 MIME/内容身份后直接返回已落盘原图；
  完整图片解码只发生在首次写入，不在预览请求中重新解码或实时生成缩略图。普通附件列表仍可使用
  独立的持久化缩略图路由。
- 跨层稳定语义使用 `assistant-protocol`；HTTP 路由、认证、请求体限制和 SSE 编码
  属于 Host 适配，不把 Web framework 类型或连接对象提升为公共 Protocol。
- 客户端连接断开只结束连接相关任务，不默认取消 Runtime Run 或关闭 Runtime。

## 传输与并发

- Host HTTPS 与设备网关加载 TLS 证书前，使用既有 `aws-lc-rs` 初始化 Rustls 进程默认提供者；
  已安装提供者时沿用原选择。不能依赖 Cargo 合并 feature 后仅剩一种提供者，避免工作区合跑
  同时启用 `ring` 时发生自动选择 panic；证书、私钥和客户端信任校验继续复用既有实现。
- 当前产品通信统一为 HTTP：默认唯一 IPv4 监听端口 7240，非本地访问默认关闭。
  v0.25.0 已确认外部访问默认关闭，显式启用后支持 HTTP／HTTPS，HTTPS 可选；两种模式
  均须认证，并复用同一组 Command、SSE、Streaming Upload 路由与业务 DTO。M0 已实现该能力，验证结果见本地开发进度。
- 传输任务使用有界队列并明确背压；慢客户端不得反压 Provider、AgentExecution 或 Runtime
  supervisor。
- SSE 订阅者落后于有界 Runtime 广播时，Host 必须显式发送 `stream_gap` 控制事件并关闭
  当前流；客户端重新连接后从 Conversation、Run、Session 等权威快照恢复，不能在丢失事件后
  继续假装增量连续。该连接恢复不得取消业务 Run。
- 每条连接拥有的 reader/writer/event 子任务必须被显式观察；正常取消是连接清理，意外
  `JoinError`/panic 必须上报为 Host 连接错误，不能用忽略返回值的方式静默吞掉。
- Host 只负责连接并发，Session 内串行和跨 Session 并发由 Runtime 保证。
- 本地地址、访问 Token 和实例身份通过 Runtime Home 私有发现文件交付；其创建、
  权限、stale endpoint 和所有权判断以当前版本技术方案为准。

## 安全与日志

- credential 只用于构造具体 Provider，不进入应用协议、普通日志、Demo 输出或子进程环境。
- HTTP 请求必须通过网络准入、登录凭据和接口权限校验；Cookie 执行同源保护，显式凭据采用无自动跨域凭据的 CORS。原生本机入口还接受每进程 bootstrap token，由 Tauri 注入受信任 WebView；bootstrap 不进入 URL、持久前端存储、事件或日志。普通登录 token 可用于已确认的 Web 快捷入口 fragment，页面立即移除后按登录规则兑换 Cookie。
- 普通日志不得记录完整 prompt、模型响应、文件内容、Shell 输出或工具参数。
- Host 通过 `RunToolFactory` 为每个 Run 同时冻结工具集和 Authorizer；未知或未匹配能力不得
  隐式放行，不能使用一份跨 Session 的可变 resolver 或全局可变权限状态。
- 默认 Host 注册正式文件与 Shell 工具，并统一交给 Runtime Authorizer 决策；不得因验证模式
  引入绕过权限规则或审批的 Allow All 产品路径。
- `read_file` 在主会话与子任务共用的工具工厂中冻结字符分页配置：`offset_chars=0`，
  默认 `limit_chars=10000`，最大 `limit_chars=20000`。数量包含换行；超限请求拒绝，
  长单行分页返回 `next_offset_chars`，不沿旧行数规则返回整行。
- Workspace 缺省文件能力由 Runtime 根据 Session 冻结的主目录和附加目录派生；Host 不因 Workspace
  注册、恢复或目录编辑创建、合并或改写普通 `permissions.json`。该文件只保存用户显式规则；缺失文件
  是合法空作用域。兼容恢复只在完整七条 `default-workspace-*` 规则逐字段匹配历史系统模板时移除它们，
  任一规则被修改、文档无效或文件安全诊断异常都原样保留。

## 不应放在本模块的内容

- Session/Run 的权威业务状态、Conversation Journal 或 Agent Loop。
- Tauri command、WebView 状态、窗口、托盘和桌面展示逻辑。
- Provider Codec、工具 Dispatcher、Context 算法或 Core Guardrail 实现。
- Runtime 业务数据库实体、跨层暴露的持久化记录类型或只为 Demo 服务的公共 Client crate。Host
  可以私有实现 RuntimeStore 的 SQLite/文件 Adapter，但不得因此持有第二份 Session/Run 状态机。
- 系统服务注册、开机启动策略与服务管理。v0.25.2 已确认由 Client 的本机平台适配提供
  可配置自启，默认关闭，主要面向 Linux 服务器；Host 仍是被启动的产品进程，不承担服务管理器职责。

## v0.8.0 实现边界

- 本节记录 v0.8.0 的历史实现事实；其 Unix Socket 传输已由 v0.11.0 统一 HTTP
  决策替代，不再是当前新增功能的约束。
- M0 只建立 package、无副作用 `--help`、依赖方向和本文档。
- M5 实现 macOS-first Unix Domain Socket、私有 frame/握手、单活动客户端、命令/实时事件转发、
  owned endpoint、单实例识别、受控关闭和 feature-gated Ratatui Demo。TUI 只持有选择、输入、
  滚动和临时提示等展示状态，不能成为 Session、Conversation 或 Run 的第二事实源。
- endpoint 父目录必须为 `0700`，稳定 lock 文件与 socket 为 `0600`；Host 通过进程生命周期内
  持有的内核独占锁识别单实例。取得锁后可以替换同一私有目录中的 stale Unix Socket，但必须
  保留普通文件、目录、符号链接等未知类型；退出时只清理 inode 仍匹配本实例的 socket。
- M5 只装配 `echo_text`，其余已注册或未来工具默认拒绝；未引入文件、Shell、持久化、daemon、
  自动重连或事件回放。

## v0.9.0 配置装配边界

- 默认 Runtime Home 是当前用户主目录下的 `~/.ez-assistant`；Host 在 bootstrap 时将其解析为
  绝对路径。`--runtime-home` 仍只接受绝对路径，不建立旧目录回退或并行配置源。
- Host 从 Runtime Home 安全读取唯一 `config.toml`，将解析结果交给 Runtime；不再从环境变量、
  `.env` 或模型 CLI 参数读取 endpoint、model 和 credential。
- Host 的 ModelServiceFactory 根据 Runtime 已编译的 provider/protocol/capabilities、endpoint、credential 和
  transport 构造具体 OpenAI-compatible 服务，不自行保存第二份模型配置或选择状态。
- Chat Completions 的 `provider = "vllm"` 显式装配 vLLM 方言；`provider = "local"` 仍使用
  普通 OpenAI-compatible，Host 不根据 loopback endpoint 猜测具体服务实现。只有模型能力声明
  reasoning 时才启用该方言的 reasoning 解码和 effort wire 映射。
- 私有 Ratatui Demo 可以查询/reload 配置、选择 model key、创建 Session 和显式触发连接验证；
  v0.10.0 又增加全部 Session 列表、持久化 Run 查询、应用选中模型和归档/恢复入口。连接验证
  必须先提示真实请求与可能费用。该状态只服务交互，不成为 Runtime 业务事实源。
- 进程关闭由 Runtime 的有界受控关闭保证最终返回；Host 同时观察信号任务与连接子任务，
  区分预期取消和异常退出。

## v0.10.0 本地存储装配边界

- Host 私有 `storage` 模块实现 SQLite 与每 Session Conversation JSONL 的物理格式、一致提交和
  启动恢复；这些路径、表、offset、generation 和 worker 命令不进入应用协议。
- Conversation JSONL offset 索引同时维护物理消息位置与产品展示位置：隐藏 Runtime User Message
  保留物理 offset，但不生成 display offset；分页总数、Around 的 display ordinal 与 Recall FTS
  均只使用产品可见消息。SQLite `sessions.message_count` 继续表示物理 JSONL 消息数。
- 单一命名阻塞线程从打开到关闭独占 `rusqlite::Connection` 和文件 I/O；Tokio 侧通过有界命令
  队列等待结果，不能直接执行阻塞数据库操作。
- `storage/worker` 按适配职责拆分：`command` 定义类型化队列消息，`client` 实现异步
  `RuntimeStore` 代理与 worker 生命周期，`thread` 只负责在阻塞线程上把命令分发给
  `StorageEngine`。拆分不能改变命令顺序、背压、连接所有权或关闭语义。
- `rusqlite` 只属于 Host，并使用关闭默认 feature 的 `bundled` SQLite；`assistant-runtime` 只依赖
  RuntimeStore 端口。
- Serve 启动先取得 endpoint 单实例所有权，再打开 Store 并等待 Runtime 完成结构化恢复；只有
  `AssistantRuntime::open` 和配置加载成功后才进入 accept loop，因此客户端不会观察半恢复状态。
- Runtime Host 把同一个 `LocalRuntimeStore` 注入 Runtime。受控关闭先等待 Run supervisor 结算，
  再由 Runtime flush 并 join 存储 worker；bootstrap 失败也显式关闭已经启动的 worker。
- M2 已由私有 `input_state` 与 `run_state` 模块接管 Input 准入、Session 内幂等 key、持久 queue
  order、Run attempt 和重启投影；Host 仍只实现 RuntimeStore，不持有第二份队列执行状态。
- M3 的私有 `tool_exchange` 模块实现 begun/ready、整批 staged append 和启动修复；begun 恢复生成
  outcome unknown 错误结果，ready 恢复保留已记录结果，完成正文提交后立即删除 pending，且从不
  自动重新执行工具。存储 worker panic、reply channel 关闭、join 失败与 Runtime 侧关闭超时统一
  表现为可观察错误；只有 Shutdown 命令进入 worker 队列后才关闭后续 Store 准入。
- M4 的私有 `session_management` 模块实现归档/恢复、模型 key 更新和历史重新输入：归档及模型切换
  在 SQLite 写入时再次复核 lifecycle、queued Input、非终结 Run 和 pending exchange；历史重新
  输入先写完整新 generation，再在单一 SQLite 事务中 CAS 切换正文、级联删除尾段 Input/Run/引用
  并创建新的 committed Input/Accepted Run。事务提交后旧 generation 只做 best-effort 清理，清理
  失败不能把已经成功的权威切换回报成业务失败。
- v0.10.0 自动化回归继续驱动正式 Host 与临时 loopback fake Provider；v0.11.0 已用默认关闭的
  私有 Web Demo 取代 Ratatui Demo。不得为验收另建第二套 Runtime、Session/Run 状态机或产品 fake 模式。
- 离线端到端回归使用 `tempfile` Runtime Home、临时 loopback Provider 和真实 Host
  进程；客户端只使用正式 HTTP Command/SSE/Streaming Upload 入口。验收结束后以只读方式核对 SQLite 与权威 JSONL，
  不读写 `~/.ez-assistant`，也不连接真实 Provider。

## v0.11.0 HTTP 与附件入口边界

- 删除 Unix Socket、自定义 length-prefixed frame 和握手双轨；项目尚未对外稳定发布，
  不为旧 wire 保留兼容 server/client。
- `POST /commands` 承载有界 JSON 命令，`GET /events` 使用 SSE，附件路由使用
  multipart 流式请求体；禁止把附件 Base64 或本地源路径塞进 Command。
- Host 在流式接收前调用 Runtime 准入，完成 staging 后再调用 Runtime 提交；Host 不持有
  Attachment 的第二份业务状态。
- 本地只绑定 `127.0.0.1:0`，所有路由都需进程级 Token。发现文件必须原子更新，
  退出时只清理仍属于本 `instance_id` 的文件。
- v0.25.2 统一规则覆盖早期来源白名单：显式 Token 不依赖 Origin、产品名称或构建类型，
  CORS 可使用通配符但不允许跨源自动凭据；Cookie 执行同源保护。
- `serve` 删除 `--socket`，不提供任意 `--listen` 或公网绑定开关；本地客户端和验证客户端
  都从 Runtime Home `run/runtime.json` 发现地址与 Token。
- v0.11.0 用默认关闭的 feature-gated 私有 Web Demo 替代继续迁移 Ratatui Demo。Web Demo
  只在显式启动时由当前 loopback Host 提供简单静态页面，直接调用正式 HTTP API，
  不持有 Session/Run 第二份状态，不进入公共协议，也不引入前端框架或单独服务进程。
- v0.11.0 只实现本地 Host；远程能力默认关闭，其 TLS、用户认证、多租户和运维
  不在本版本范围。后续如实现可选远程 Runtime，不得另造一套业务 API。
- M1 的本地 Store 以用户目录 canonical path 作为 Workspace 身份，SQLite 保存 Workspace
  与 Session 绑定，Runtime Home 保存 Workspace 私有目录、Session 私有目录和 Session
  附件目录。Workspace 假删不得删除上述目录或用户目录；同一 canonical path 再次登记时
  恢复原记录。
- Host 的 `SessionEnvironmentFactory` 是稳定目录到冻结 `SystemPromptSnapshot` 的唯一
  装配点，只注入目录信息，不枚举 Workspace 文件。启动时在开放 HTTP 前为旧 Session 幂等
  补建 unbound 资源行和目录，不改写既有 Prompt、Conversation、model 或 lifecycle。
- M2 的存储 worker 串行提交 staging、内容 Blob、Session 稳定附件视图和 SQLite 元数据；
  Host 启动开放 HTTP 前修复缺失的已知视图，并把无法安全修复的附件标记为 `unavailable`。
- Attachment Blob 文件名使用 `<内容身份摘要>.<原始安全扩展名>`；摘要身份仍由原始文件名与文件
  字节共同决定。Session 可读路径可以继续使用软链接，但其真实目标必须保留扩展名，以便 macOS
  LaunchServices 等系统类型识别机制正确打开文件。Host 启动时原地迁移旧的无扩展名 Blob，并只
  重建指向该已知旧目标的稳定视图；不得为系统打开另建需要生命周期管理的展示副本。
- M3 不增加 Message/Part 表；File References 直接随完整 User Message 进入既有
  `queued_message_json` 和 Conversation JSONL，Host Store 只沿用现有原子提交与 generation 切换语义。
- v0.12.0 M3 由 Host 顶层固定装配 `agent-tools-local`；默认 `serve` 为每个 Run 注册
  标准文件工具和 Shell，再由 Runtime 唯一 Authorizer 完成 Plan 硬边界、
  分层规则和审批决策。Host 不保留“安全工具集/危险工具集”双轨，也不提供绕过审批的启动开关。
- v0.12.0 M4 在 `pending_tool_exchanges` 下增加级联的 `pending_tool_starts`，只保存
  receipt、call ID 和开始时间。正式 Tool Result 通过 staged append 提交并清理 pending 时，
  started 记录一并清理；不形成永久工具审计表。
- 启动恢复先完成 staged append，再修复 begun/ready pending：没有 started 的调用形成
  “重启前尚未执行”错误 Tool Result，已有 started 但没有可靠结果的调用形成
  `outcome_unknown`，ready 结果按实际成功或失败结算；恢复不重新执行工具。
- 相对路径固定解析到该 Session 冻结工作目录；绝对附件路径可供文件工具
  按需读取。结构化文件 Authorizer 对 Runtime Home 下任意 Session 的附件目录执行
  Write/Edit/Delete 均拒绝，但允许 Read/List/Search。该逻辑路径规则不能阻止 Shell、同一
  OS 用户或 symlink 目标绕过，因此不得描述为不可绕过的附件隔离。
- Workspace 的缺省信任由 Runtime 从 Session 冻结目录派生，Workspace `permissions.json` 只承载
  显式规则。Session 私有目录与附件目录的默认信任仍由 Host 生成普通 Session 权限文档：Session
  创建、Fork 和启动恢复只在文件缺失时生成，Plan/Build 默认读取当前 Session 私有目录及附件目录，
  Build 默认变更 Session 私有目录；不得覆盖或合并既有文件，不得授权 Session 父目录或其他 Session。
  Session 权限文件位于可写私有目录中，因此 Host infrastructure policy 必须拒绝结构化
  Write/Edit/Delete 直接修改该控制文件；Shell 边界仍按当前用户权限如实说明。
- 新 Session 的基础 System Prompt 只要求按需使用本 Run 可用工具，不把某一种 Host 模式或
  工具名单冻结进正文；旧 Session 已持久化的 Prompt 不在恢复时改写。
- v0.11.0 M5 扩展私有 Web Demo，覆盖 Workspace 登记与选择、Session 创建、附件先上传后提交、
  历史 File References 可见投影、流式 Assistant 消息以及 Session 归档恢复。Demo 只读取
  正式 HTTP 快照和 SSE，不持有第二份业务状态。
- Web Demo 展示当前 Session 最近一次完整模型请求的 Input、Output、Provider Total 和
  Cached Input token：在线时读取 usage SSE，选择 Session、刷新或断线恢复时从权威
  Conversation 中最近的 Assistant usage 重建，不在页面自行估算或累计。
- Web Demo 按 `call_id` 实时投影 Tool proposed/running/output/completed 事件；每个模型 Step
  的临时 Assistant 输出在进入工具阶段后关闭，下一 Step 使用新的临时消息。Run 终结后仍以
  权威 Conversation 覆盖临时投影。Reasoning 使用独立可见区域消费实时 `reasoning_delta`，
  并从权威 Assistant Reasoning Part 恢复历史内容；模型 attempt/retry 状态和最终脱敏失败
  摘要同步展示。
- v0.12.0 M5 在同一私有 Web Demo 中增加 Plan/Build、Ask/Auto、权限显式重载和 pending
  approval 投影。页面只按 `available_decisions` 生成决策按钮；模式切换写入 Runtime，提交仍
  显式携带当次 variant，“继续调整计划”和“开始实施”只填充普通输入，不引入工作流协议。
- 页面刷新、SSE gap 或重连后，Demo 必须重新读取 Session、Run、Conversation、Attachment 和
  pending approval 权威快照；不得用页面内存恢复审批或推断当前变体。Permission reload 只展示
  Runtime 返回的文件状态和安全诊断，不在前端解析或合并权限规则。
- Web Demo 的高频正文、reasoning 和工具输出增量必须按浏览器帧合并，不能逐 chunk 重写累计
  全文或强制同步布局；历史快照应离屏构建并限制同时挂载的展示规模。展示裁剪只影响私有 Demo，
  不能修改 Runtime Conversation、持久化内容或公共协议。
- v0.11.0 正式端到端验收必须至少启动两次产品 Host，通过正式 HTTP 接口完成 Workspace、
  Attachment、File References、真实文件工具和归档恢复，并在关闭进程后只读核对 SQLite、
  Conversation JSONL、Blob 与稳定视图。不得用 Demo 私有状态替代该证据。
- 正式端到端验收必须在同一 Session 连续完成至少两次工具 Run，并核对 Conversation 中所有
  Message ID 唯一，防止只覆盖首个工具 Run 而遗漏跨 Run 的持久化冲突。
- 默认忽略的真实 LLM smoke 可以只读使用用户显式提供或 Runtime Home 中的模型配置，但所有
  Runtime 数据、Workspace 和测试文件必须位于临时目录；错误与 Host 输出不得包含配置源文本、
  API Key、访问 Token、测试文件内容、Prompt 或完整模型回复。

## v0.13.0 子任务存储基础

- SQLite 只保存 `child_tasks` 关系/状态以及 child 版 pending、started、staged append 临时事实；
  子 Conversation 继续使用规范 `ConversationMessage` JSONL，位于所属 Session 的
  `child-tasks/<child_task_id>/body-<generation>.jsonl`，正文不复制进 SQLite。
- 父 Run 与 child 共用同一 staged append 和 pending tool exchange 状态机。目标适配只选择表、
  所有权与正文路径；begin、started、ready、commit 和重启补偿算法不得复制成两套实现。
- `child_task_id` 全局唯一，一个父 Tool Call 只拥有一个 child；所有创建、读取、工具交换和结算
  都核对 Session 所有权。旧数据库通过兼容性新增表和投影校验升级，不改写旧 Session/Run 行。
- Host storage worker 继续独占 SQLite 与文件 I/O；M1 自动测试只使用隔离临时 Runtime Home，
  不启动真实子 Agent、不访问真实 Provider 或用户业务数据库。
- M2 由 Host 实现 `ChildTaskWorkspaceFactory`：在系统临时根创建每任务独占目录，Runtime 只获得
  lease 和 UTF-8 绝对路径；子终态可靠提交后 Drop lease 清理目录。该临时目录不进入 Runtime Home、
  SQLite 或公共协议，也不能替代 Workspace/Session 私有持久目录。
- M3 不增加第二套 Host 调度器：并发 permit、活动 child 与取消原因都由 Runtime 持有，Host 继续只
  装配临时目录和 Store Adapter。SQLite Run 错误码投影兼容 `timeout`/`cancelled`。
- M4 启动恢复严格先修 child staged append/内部 pending tool exchange，再中断非终态 child，最后
  根据 child 终态修复父 `delegate_task` 结果并中断父 Run；缺失关系不伪造 child，已完成 child
  从其最终规范 Assistant Message 重建父成功结果，任何步骤都不重放副作用。
- M4 的 `/commands`、`/events` 继续只是 Runtime 公共 child 查询/取消/事件的薄适配。完整 child
  Conversation 只通过 Host-private 查询服务 Web Demo 验收，不公开物理 JSONL 路径，也不提升为
  `assistant-protocol` 的产品 DTO。
- M5 的私有 Web Demo 使用公共 child list/cancel 与 SSE 事件，并仅用 Host-private child
  Conversation 查询重建展开内容；前端按父 Run 动态汇总父、子 usage，不向 Runtime 写入聚合字段。
- 父 Run 与 child 共用 Runtime 自动 Rolling Summary；Host Store 只提供 generation 原子切换和
  规范正文提交，不在存储层复制窗口判断、摘要策略或剩余预算计算。
- child 卡片折叠时不累计正文和工具输出 DOM；展开后从权威 Conversation 加载稳定内容，实时增量按
  animation frame 批量写入，工具输出仅保留有界展示尾段。页面刷新和 SSE gap 后均重新查询，不能
  根据本地事件推断终态。

## v0.14.1 正式产品投影与私有 Web Demo 退役

- 本节是当前构建约束，并覆盖上文 v0.11.0 与 v0.13.0 中仅用于当时验收的私有 Web Demo 描述；
  历史段落保留用于解释版本演进，不代表当前 Host 仍提供这些入口。
- 主 Conversation 与 child Conversation 均通过 `assistant-protocol` 的有界产品投影读取；child
  使用 `GetChildTaskView`、统一 Conversation 游标分页和 Tool Detail，不提供整份 Conversation
  Host-private 命令，也不暴露 JSONL 路径。
- `web-demo` Cargo feature、`--web-demo` CLI、`/demo` 路由、静态资源、Host 状态字段、capability
  和专用验收测试已从当前产品删除。默认构建和 `--all-features` 构建都不得重新带入该能力；
  `--web-demo` 必须被参数解析明确拒绝。
- Host 只薄适配正式 child view/list/cancel、Conversation 分页、Tool Detail 和 SSE 事件；子审批
  继续归入父 Session 的唯一 Runtime 审批队列，不建立 Host 或 Desktop 私有审批状态。
- child Usage 只投影到对应任务和子视图；Host 不计算父子聚合值，右侧当前上下文继续以主 Session
  为 owner。

## v0.16.0 随包模型目录边界

- 只读目录位于 `apps/runtime-host/resources/model-catalog.json`，通过 `include_str!` 随 Host
  构建；运行期不读取用户副本、不写回、不远程更新。
- Host 在打开 Store 和对外发布 endpoint 前严格解析目录，并把已校验目录注入 Runtime；目录错误
  直接阻止启动，不能回退为猜测能力。
- Host 模型工厂只消费 Runtime 已编译的 provider、protocol、capabilities 和 Route 连接信息，
  不持有第二份目录或模型选择状态。

## v0.17.0 会话 Tool Image 存储基础

- Host 从 Session ID 唯一构造 `data/sessions/<session-id>/tool-images/`，并在创建、Fork 和
  启动恢复时与 `attachments/`、`private/` 一并准备；不为该可推导路径新增 SQLite 列。
- Host 图片模块保存通过签名嗅探、实际 MIME、静态性、完整解码、像素、边长、宽高比和
  64 MiB 字节上限校验的原图字节。稳定文件名为 `<sha256>.<规范扩展名>`，同目录随机
  `.part` 经刷新后以不覆盖提交发布，目标已存在时必须重验普通文件、哈希、MIME 和解码限制。
- 相同 Session 的相同字节串行或并发物化只保留一个稳定文件；稳定文件设为只读只是防误操作，
  不是 OS 沙箱。结构化文件工具对任意 Session 的 `tool-images/` 执行 Write/Edit/Delete 必须
  fail-closed，Shell 仍保持当前用户权限边界。
- 启动恢复在 staged append 与 pending exchange 修复后扫描图片：删除普通 `.part`；从当前主、
  child Conversation generation 标记引用；仅当全部 Conversation 可读时删除合法未引用稳定文件。
  Conversation 不可读时保守保留稳定文件；非法名称、非普通文件、损坏文件或缺失引用将 Session
  标记为资源异常，不自动覆盖或猜测修复。
- Fork 在目标 Session 内复制并重新校验字节，不创建跨 Session hard link、symlink、全局缓存或
  引用计数；复制失败不得提交半完成的新 Session。Session 删除自然回收本 Session 全部图片。
- M2 的 `SessionImageMaterializer` 组合 `agent-tools-local` 有界二进制读取与 Host 图片校验/存储，
  每个 Run 只绑定当前 Session 的 `tool-images/` 根。`read_image` 是否注册完全服从 Runtime 已编译
  的精确路由能力；Host 不按 Provider/model 名称再次猜测。
- Tool Image 模型预处理每次重新验证 Session 根形状、单层引用、普通文件、哈希、实际 MIME 和
  解码限制，再生成请求期有界 JPEG；请求期转换不写入 `tool-images/`，也不制造第二份稳定图片。
- 普通附件进入模型图片预处理时，先用有界文件签名嗅探排除非图片；Excel 等普通文件不受图片
  64 MiB 上限约束，也不为判断类型完整读入内存。实际图片仍按内容识别并保留原解码限制。
- `inspect_images` 的本地路径在 Runtime 完成统一文件 Read 授权后进入 Host 公共图片预处理；
  Host 支持相对路径解析后的绝对普通文件，不再要求它属于附件 Registry。结果只进入当次辅助
  `ModelCallContext`，不得复制到 `attachments/` 或 `tool-images/`，也不得产生产品资源投影。
- 随包模型目录 schema v2 为 DashScope `qwen3.8-max`、Moonshot `kimi-k3`/`k3` 和 DeepSeek
  `deepseek-v4-flash-vision-exp` 的 Chat 路由启用 `AggregatedUserInput`。DeepSeek 的非视觉
  Flash/Pro、GLM 和未真实回证的 OpenAI Chat 路由保持 `Unsupported`，即使其附件图片输入能力为真
  也不注册 `read_image`。
- Host 模型工厂对 `openai_chat_completions` 与 `openai_responses` 做穷尽式协议分派，分别构造
  `OpenAiChatCompletionsService` 和 `OpenAiResponsesService`；不能先请求一个协议再失败回退另一个。
  Responses 使用同一条已校验 Route 的 `/responses`，credential、Transport、超时和 wire observer
  继续复用共享基础设施。
- 随包目录对 Responses 只启用已验证的精确路由：DeepSeek Flash/Pro（reasoning、无图片）、
  DeepSeek `deepseek-v4-flash-vision-exp`（原生 content-parts function output 图片）、DashScope
  Qwen `qwen3.8-max`（聚合工具图片）和 Moonshot Kimi `k3`（原生 function output 图片）。GLM
  保持未启用，OpenAI 官方方言只供 fixture 和用户显式配置，未进入默认目录。
- Host 只按精确 provider/protocol/model 构造具名 Responses Adapter；route fingerprint 在已校验
  endpoint 与 model 上确定性计算。切换 endpoint、provider、protocol 或 model 不得把旧 opaque
  payload 发往新路由，也不得根据 Provider 一次成功/失败修改目录能力。
- Tool Image 预览路由同时编码 Session owner 和可选 child task ID，再由 Runtime 回查可靠引用；
  WebView 提交的 message/resource ID 不能直接转换为任意路径。
- 每次预览重新验证单层文件名、普通文件、内容哈希、实际 MIME 与公共解码限制，并只在内存生成
  最长边 320 的 JPEG。不得在 `tool-images/` 写 `.thumbnail.jpg` 或其他派生文件。
- Session Tool Image 不提供 native-path 路由能力；系统打开和目录揭示继续只适用于普通工具文件。
- Runtime Home 整体移动后，Host 启动恢复只重定位可严格验证为旧 Session/Workspace 固定布局的
  Runtime 私有绝对目录，并同步迁移有效 Session 权限文件中位于旧 `private/`、`attachments/`
  根下的 File matcher；用户 Workspace 目录不变，非法或无法归属的路径不得猜测修复。

## v0.18.0 M1 WorkPlan 存储边界

- 正式 SQLite 使用 `session_work_plans` 保存每 Session 当前唯一 WorkPlan；item 作为单列 JSON 整体
  读写，不拆成可单项查询表。旧数据库只增量创建空表，不扫描、推断或回填既有 Session。
- Host Store 在单一 Immediate transaction 内实现 revision CAS 与 `last_operation_id` 幂等；重复
  operation 返回首次结果，旧 revision 不得覆盖新计划。JSON 和不透明 ID 在恢复边界重新校验。
- Fork 在创建目标 Session 的同一 SQLite transaction 内复制当前 WorkPlan 为 revision 1；源和目标
  后续独立更新。Session 删除依赖已启用的外键级联清理，归档不删除或改写计划。
- WorkPlan load/mutate/clear 继续经单一有界阻塞 Store worker 执行；Host 不复制 Session 内存状态，
  不实现 `update_plan` 工具、Agent 决策或 Goal/自动续跑状态机。
- 迁移、CAS、重启、Fork、clear 与删除测试只能使用 `TempDir` 隔离 Runtime Home，不读写用户实际库。

## v0.18.0 M2 Goal 恢复存储边界

- 正式 SQLite 增量创建 `session_goals`，每 Session 最多一行，保存 objective message ID、有序载荷 JSON、
  版本化 hash、三态、暂停原因、generation/turn、冻结预算、累计使用和时间事实；Session 删除通过外键级联。
- Host 启动在加载 Runtime 投影前，以单一 Immediate transaction 将所有 Running Goal 持久切为
  Paused(RecoveryRequired) 并将 generation 递增一次；已经暂停或完成的 Goal 重复启动不得再次递增。
- Host 只解析 SQLite 形状和稳定 ID/数值；objective hash、预算常量、状态机和 latch 由 Runtime 领域层
  校验。非法 JSON 或存储范围立即 fail-closed，不把损坏行降级为空 Goal。
- 易失 Store 与 SQLite Store 保持相同的恢复暂停语义。M2 不提供独立 Goal insert/update 通用端口；
  Goal 的首次持久创建必须等 M3 与 Goal Input/Run 在一个高层原子操作中完成，不能先写控制器再入队。
- 所有 schema 与恢复验证仅使用 `TempDir`/内存 fixture，不打开、迁移或写入用户实际 Runtime Home。

## v0.18.0 M3 Goal 首次接受存储边界

- `inputs` 增量增加 origin、GoalId、generation 与 turn 列，并以约束和唯一索引保证 Runtime
  continuation binding 的基本形状；旧行安全缺省为 User/no binding。迁移只增加列和索引，
  不扫描 Conversation 猜测 Goal 归属。
- Host 在单一 SQLite Immediate transaction 内插入 `session_goals`、Goal-bound Input、首次 Run
  并更新 Session；任一步失败整体回滚，幂等 key 命中优先返回首次事实。Host 只校验跨表身份与
  存储形状，不复制 Goal 状态机或注入内容决策。
- 加载时重新校验 Input origin、binding 与 queued UserMessage 的来源/可见性组合；Goal 孤儿、
  generation 超前、同 Session 多条待领取 Goal Input 或非法消息组合均 fail-closed。
- 迁移、原子回滚、幂等与损坏行测试继续只使用隔离 `TempDir` SQLite，不访问用户 Runtime Home。

## v0.18.0 M4 Goal 事务与恢复存储边界

- `settle_run` 的 staged append 同时携带可选 Goal 终态 effect；M9 新增的活动 Run 内提交复用同一
  staged append/Immediate transaction 预检，在 Run 保持 running 时原子追加候选消息、隐藏推进消息和
  可选 Goal progress。两条操作都必须先验证跨表身份、CAS 与 generation，再发布 JSONL。
- 自动 Goal progress 不再插入后继 Input/Run。Volatile Store 与 SQLite Store 使用相同活动 Run、消息
  顺序和世代门禁，Store 结果是 Runtime 内存投影的权威输入。
- Stop 在单一 transaction 中暂停 Goal、递增 generation、删除该 Goal 旧 queued Runtime Input/Run，
  并记录活动 Run cancel intent；Clear 只删除控制器行。`inputs.goal_id` 是历史绑定而非控制器所有权
  外键，因此 Clear 后历史 Input 继续可读；Session 外键仍负责永久删除时的整体级联。
- Resume 新消息、无消息 continuation 和 held Input 复用分别有显式 Store 操作；held 路径只更新已有
  Input binding/queued message injection 和 Run，不产生重复队列项。历史重入的 Conversation rewrite
  与 Goal RecoveryRequired/generation 转换同事务提交。
- 启动恢复暂停 Running Goal；自动推进不再产生 queued Runtime continuation。Fork 在目标
  Session/WorkPlan 创建事务中按 Runtime 已验证的前缀条件插入新 GoalId 的 Forked 快照，Host 不自行
  推断 objective 是否属于前缀。
- 所有恢复、回滚、Fork、Stop/Resume/Clear 与 schema 用例只使用隔离 `TempDir`/内存 Store，不打开或
  迁移用户实际 Runtime Home。

## v0.18.0 M5 Goal/WorkPlan 正式 Host 边界

- `/commands` 薄分发 ClearWorkPlan、StopGoal、ResumeGoal 与 ClearGoal，业务准入和状态转换仍由
  `assistant-runtime` 持有；Host 只做 DTO 路由与稳定 HTTP status 映射，不复制 Goal 状态机。
- WorkPlan/Goal changed 复用正式 SSE RuntimeEvent 通道作为 invalidation。断流、未知事件或 sequence
  gap 继续要求客户端重新读取 SessionView，不能用事件负载拼装权威快照。
- 正式离线 Host E2E 使用 Fake Provider 和隔离 `TempDir` Runtime Home，覆盖 WorkPlan 工具更新、
  三次 continuation、blocked/resume、Stop 取消以及进程杀死/重启后的 RecoveryRequired/显式恢复；
  测试不访问用户 Runtime Home，也不向真实 Provider 发请求。

## 验证

```bash
cargo tree -p assistant-runtime-host --depth 3
cargo check -p assistant-runtime-host -p assistant-runtime -p assistant-protocol
cargo run -p assistant-runtime-host -- --help
cargo clippy -p assistant-runtime-host --all-targets --all-features -- -D warnings
```

## v0.21.0 M0 Host 运行框架

- `HostSupervisor` 是 `runtime-host` 内唯一的进程级长期子系统 owner，持有根关闭令牌、每个子系统的
  child token、受跟踪 task group 和 Host 子系统关闭 deadline；它不保存 Session、Run、Device、
  托管或 Store 的第二份业务状态。
- Desktop HTTP 是关键子系统：未进入关闭流程却返回、报错或 panic 时触发整体 Host 受控关闭。
  Device Gateway 与 Speech 等后续可选子系统使用降级策略，其失败不得停止 Desktop/Runtime 主链；
  M0 不实现自动重启，后续如需要必须基于真实故障和明确退避策略另行设计。
- connection reader/writer 等短任务不直接登记到进程 Supervisor，必须由所属 transport/Gateway 的
  有界 task group 拥有、取消和等待，避免单连接故障被误判为进程级故障。
- 关闭顺序为：根令牌停止 Host 新入口并限时回收 Host 子系统，再显式调用 Runtime shutdown 结算
  Run、flush/join Store；即使 Host 子系统异常或超时也不得跳过 Runtime shutdown。超时后的 task abort
  是 Host 资源回收兜底，不替代 Runtime 自己的可靠恢复语义。
- Ctrl-C 不再由临时 detach/abort 的信号任务管理；HostSupervisor 直接观察信号。HTTP ShutdownRuntime
  Command 继续通过根令牌结束 Host，并复用 Runtime shutdown 的幂等语义。

## v0.21.0 M2 Device Gateway 运行边界

- `DeviceGatewayService` 是 HostSupervisor 管理的可降级长期子系统；它持有安装 TLS 身份、
  mDNS、WSS listener、配对窗口、pending 候选、在线连接、心跳和当前输出偏好，但不保存第二份
  Device/Session/Conversation 权威状态。
- 安装身份只在首次启用设备接入时写入 Runtime Home `device/`；私钥和元数据使用私有权限与
  同目录发布，损坏、类型异常或权限过宽时 listener fail-closed，Desktop HTTP/Runtime 仍可用。
- WSS 仅提供 `/device`；未配对连接只能走 5 分钟窗口内的 SPAKE2 流程。设备在双向 PAKE
  确认后才生成 Ed25519 长期密钥，Host 只在 bind commit 通过后调用 Runtime 登记公钥。
- mDNS 只发布定位、版本、证书指纹和配对可用性线索，不构成认证。配对窗口开关或自然过期
  都要刷新发现投影。同一 Device ID 新连接替换旧连接；撤销后立即通知在线连接，后续挑战认证
  统一 fail-closed。
- Device Gateway Command 是 Desktop 到 Host 的交互意图，不是 Runtime Agent 指令。Host 组合 Runtime
  的稳定设备记录和 Gateway 在线/pending 状态返回单一快照；关闭 Gateway 不改写已配对设备或
  PC 输出托管事实。
- M2 只协商当前真实可用的文字/显示能力，屏蔽语音输入、PCM 输出和播放取消；设备业务
  文字输入与回复派发属于 M3，不得在 M2 未认证连接上提前开放。

## v0.21.0 M3 Device 文字交互边界

- 已认证 WSS 的 `text_input` 只携带稳定 `client_input_id`、正文和本轮输出偏好；Device ID 来自
  当前认证连接，目标 Session 由 Host Device Channel Router 从 Runtime 权威 Session 投影选择，设备不能提交任意
  Session、reply target、附件、Goal 或 Skill 意图。
- Host 把设备输入转换为 `SubmitSessionInputRequest`，并与 Desktop Command 一样调用统一
  `submit_session_input`；可靠接受后才返回 `input_accepted`；
  相同 Device/client identity 重试由 Runtime 返回首次 Input/Run，不在 Gateway 建幂等缓存。
- `DeviceChannelOutputDispatcher` 是 Runtime 传输中立输出端口的 Host Adapter。它只弱绑定 Gateway
  在线资源，避免形成 Runtime/Gateway 所有权环，也不保存正文、delivery、connection ID 或离线队列。
- 每个 Device delivery 在发送时独立核对当前认证连接、协商能力和偏好来源；来源轮次使用冻结偏好，
  PC 托管使用目标连接当前偏好。离线、能力不足或有界连接队列满只产生脱敏诊断，不修改已结算 Run、
  规范 Conversation 或其他 delivery。
- Device 只接收 `input_accepted`、有限状态和允许的 `text_output`；完整规范输入/输出继续由 Desktop
  HTTP/SSE 与 Conversation 投影保证。M3 不开放 PCM、ASR、TTS、播放或 Desktop 设备管理 UI。

## v0.21.0 M4 Desktop Gateway 观察边界

- Host 的 Gateway Command 继续组合 Runtime 稳定设备/托管事实与 Gateway 易失状态，并将结果作为
  Desktop 唯一设备快照；重命名、撤销和托管先由 Runtime 完成权威变更，再刷新组合投影。
- Gateway 内部 broadcast 只发布 `Changed` 失效信号；HTTP SSE 将它与 Runtime 事件并行投影为
  `device_gateway_event`。任一广播 lag 都沿用 `stream_gap` 后断开，要求 Desktop 重连并读取快照。
- 接入启停、配对窗口、候选变化、认证连接、在线偏好和稳定设备变更都会触发失效通知。Host 不将
  这些易失事实写入 Runtime Store，也不要求 Desktop 按心跳或本地时钟猜测状态。
- M4 的 ASR/TTS 投影固定为 unavailable；实际 SpeechService 生命周期、配置解析、降级原因和 PCM
  处理仍属于 M5/M6，不能因 UI 已能展示状态而提前声称语音能力可用。

## v0.21.0 M5 PCM 与 Host ASR 边界

- `SpeechService` 是 HostSupervisor 管理的可降级平行子系统，与 DeviceGateway 共享同一个安全
  `RuntimeConfigSource`，但独立持有 Provider、请求任务、取消和 readiness；它不进入 Runtime Core，
  也不从 Gateway 连接生命周期派生服务生命周期。
- Host 私有 `[speech.asr]` 配置编译 DashScope Adapter；缺失、非法或不可构造时只把 ASR 投影为
  unavailable，Desktop、Runtime 和设备文字能力继续可用。M5 只校验 TTS 配置形状并保留平行 SPI，
  在 M6 Adapter 落地前不得投影为 ready。
- 已认证连接每次只允许一个 `ReceivingPcm/Recognizing` 上行周期。16-byte 网络序 header 与固定
  PCM16 LE、16 kHz、mono、20 ms payload 必须逐帧校验；stream、sequence、格式、尾序号或 60 秒
  字节上限不一致时 fail-closed，不把媒体帧包装成 Runtime Event。
- `listen_stop` 封口后才调用整句 ASR；成功 transcript 经非空与长度校验后，以原
  `client_input_id` 调用统一 `submit_session_input`。取消、空结果和识别失败不创建 Input；
  同连接及重连重试最终都由 Runtime 的既有幂等事实返回首次 Input/Run。
- 开发构建只有在配置显式绝对 `speech.debug_audio_directory` 时才尽力写入上行 PCM；Release 强制
  不保存。写入失败不影响 ASR 或 Runtime 结果，不增加数据库、TTL、容量管理或 UI。

## v0.21.0 M6 TTS 与设备播放边界

- `[speech.tts]` 与 ASR 通过平行 SPI 编译 DashScope Adapter；配置缺失或非法只投影 TTS unavailable，
  不影响 Runtime、Desktop 或设备文字能力。Provider 返回的音频 URL 必须是受信 DashScope OSS HTTPS
  地址（测试只额外允许 loopback），PCM 下载受超时、取消和 60 秒字节上限约束。
- Gateway 为每次 `speak` 先向目标认证连接预留队列位，再合成该片段；同一连接使用最多 20 个
  位置的有界 FIFO
  严格保持 Tool Call 顺序，前一段播放结束后才开始下一段。队列满、目标离线或能力不足时该次
  Tool 明确失败，不建立无界缓冲或离线补播。
- 下行使用与上行共享的 16-byte 网络序 header，direction kind 为 `2`，PCM16 LE/16 kHz/mono 按
  20 ms、640-byte 固定帧发送；尾帧补零，`playback_start.sample_count` 给出真实样本数。慢连接通过
  有界命令队列和单帧发送超时终止本地播放，不建立无界媒体队列。
- `playback_cancel`、新设备输入、连接替换/断开和 Host 关闭只撤销该连接当前及待播队列，
  不调用 Runtime Run cancel。`playback_start/frame/end`、PCM 与当前播放状态都是 Host 易失传输状态，
  不写入 Runtime Store 或公共 SSE。
- H5 播放端把 PCM 连续重采样后送入单一长期 AudioWorklet 流，由渲染线程执行 120 ms 首缓冲和
  80 ms 下溢恢复，并在相邻 `speak` 片段之间保留 160 ms 气口；本地 marker 排空后才显示完成。
  浏览器本地容量或处理器故障不得冒充用户取消并清空 Host 后续播放队列。
- 输出周期结束仍无成功 `speak` 时明确返回 `no_speak_text`，不得退回朗读完整 Assistant 正文。开发构建只在
  显式绝对 debug 目录下尽力保存 `*-tts.pcm`，Release 默认不保存。

## SpeechService 健康、预算与恢复边界

- ASR/TTS 配置表分别反序列化和编译，单侧字段缺失、类型错误或 Provider 构造失败只令该能力
  unavailable；整个 TOML 或共享 speech 配置无效时整体 fail-closed。
- ready 表示 Adapter 已可用或最近调用成功，不代表后台探测已验证远端。auth、timeout、请求失败
  和 panic 只使所属能力 degraded；空 transcript 不代表服务故障，取消与本地满载不改变健康。
- degraded 仍允许下一次显式请求；成功恢复 ready。没有后台收费探测、失败请求重放或自动重试循环，
  因此不引入隐式退避等待。配置不可用须显式 reload；actor 退出后 unavailable，进程监督仍不自动重启。
- 入口以独立 Semaphore 限制 ASR 4 个、TTS 2 个已接纳请求，命令排队、执行和完成回收共用许可；
  满载返回 Host 内部 Busy，并映射现有设备错误，不新增 wire code。ASR 单句不超过 1,920,000 byte，
  TTS 文本不超过 120 字；现有 Adapter 仍限制 JSON 1 MiB、TTS 输出 PCM 1,920,000 byte。
- 上述上限约束 SpeechService 持有的请求载荷和任务，不是整个 Host RSS 上限。ASR WAV/Base64/JSON、
  HTTP 缓冲和已交付 Gateway 播放队列另有内存成本；Gateway 队列不能因 Provider 许可释放而取消上限。
- 默认 30 秒、最大 120 秒的配置超时包围完整请求（包含 TTS 合成和下载），取消包围 debug 音频 I/O。
  调用方取消或丢弃结果时停止等待并回收 Provider future；不得自动重放可能已发送的请求。
- 配置重载保留在途请求的原快照；完成时用 Provider Arc 身份核对是否仍为当前实例，旧结果只回复
  原调用方，不覆盖新配置的健康。不新增 generation、持久化状态或服务端会话。
- actor 拥有两组有界 JoinSet；先停止入口、置 unavailable、取消队列及在途请求，再等待回收。
  强制 abort/panic 也使最终快照不可用；Gateway/Runtime/终端不复制这份权威状态。

## Device Gateway 播放接纳与媒体诊断

S3.2 联调的内部播放接纳与诊断约束：

- `PreparedPlayback` 仅拥有尚未交付的连接预留；合成失败、PTT、连接替换、确认超时或调用方
  Future 丢弃均取消原槽位。内部 `StartPlayback` oneshot 必须在 connection owner 实际附加 PCM
  后才成功；仅进入 command channel 不算接纳，重复/缺失/已取消槽位不得覆盖现有输出。
- 每连接 FIFO 保持最多 20 段，确认等待最多 1 秒。PCM 接纳后由连接 owner 管理取消和发送；
  已形成成功回执优先于短音频完成时取消的令牌。没有 detached 取消 watcher、自动重放或 wire ACK。
- `speak` 成功只表示 Host 队列接纳，不表示 WSS 全部发送、终端消费或扬声器物理完成。
- `media_diagnostics` 对 request/run/input/device ID 做固定长度 SHA-256 摘要关联；普通诊断仅有
  时间、静态原因、深度及字节计数，无 PCM、正文、密钥或完整标识。Provider 记录整次请求耗时，
  Gateway 记录下行首帧和发送完成；不得据此声称具备 Provider 首包或声学完成指标。
- 部署沿用用户明确选择的 Runtime Home；联调自动化使用独立临时 Home 和本地测试 Provider，
  不借验收重启覆盖正在运行的用户配置或数据库。

## v0.21.0 M1 设备与 Channel 存储边界

- SQLite `devices` 只保存 Device ID、当前展示名、Ed25519 原始公钥、paired/revoked 生命周期及配对、
  更新、撤销时间；不保存配对码、连接 Token、设备私钥、在线状态、能力、当前偏好或媒体数据。
- `sessions.pc_output_device_id` 只保存 Controller 到设备的可选稳定关系；恢复时通过 Device Registry
  解析当前名称。设置托管在单一 Immediate transaction 内重新核对 Controller 与 paired 设备；撤销
  设备在同一事务清除全部托管引用，历史 Input 不随撤销删除或改写。
- `inputs.channel_source_json` 随既有 Input/首次 Run 接受事务保存通用来源；旧 User 行缺失时按 Desktop
  Text/Text 读取，旧 Runtime 行保持无外部来源。Device User Input 在同一接受事务内再次核对目标
  Session active 且设备仍 paired，避免认证后到落账前的撤销竞态；Controller 选择只属于 Host Router。
- Goal continuation 所需的报告返回依据只随既有 Goal/Input binding 保存；旧行缺失按
  `SessionDefault` 解释。Host Store 不建立 Channel、Reply 或 Delivery 表，也不保存 OutputCycle；
  投递失败不会触发 SQLite Conversation 或 Run 回滚。
- M1 当时尚未接入的正式设备连接、能力协商和在线投影已由 M2 Device Gateway 接入
  HostSupervisor；业务文字输入和回复 dispatcher 仍属于 M3。M1/M2 的 schema、重启、撤销和历史
  来源测试只使用隔离 `TempDir`。

## v0.21.0 M9 活动 Run 续跑存储边界

- Host Store 通过单个 `commit_run_continuation` 业务操作，在既有 JSONL staged append 与 SQLite
  transaction 中提交活动 Run 的消息增量及可选 Goal effect；Run、Input 和 Queue 生命周期保持不变。
- 该操作要求 Run 仍为 running、Session/Run 所有权一致且无 pending Tool Exchange；v0.21.0 当时将
  消息写入 `run_message_refs` 并绑定当前 AgentExecution 的最终 step。v0.32.1 F02 已将此归属改为
  会话文件帧并删除该表；下方 F02 边界为当前实现依据，不增加 Loop ID 或 revision。
- 进程在 Loop 间中断时只从已提交 Conversation/Goal 事实恢复，并按既有规则终结非终态 Run；Host
  不持久 continuation 决定，也不为 Goal 或 Speech 建立恢复队列。
- Context replacement 写入的新 JSONL generation 必须包含完整产品 Conversation：保留全部旧轮次，
  在原样 recent tail 之前插入新的 ContextSummary。SQLite `message_count`、产品 offset/Recall 索引和
  分页均基于这份完整正文；旧 generation 只能在新正文与 SQLite 切换成功后 best-effort 清理。
- replacement 的 System prefix 与 recent tail 必须和当前权威正文严格一致，Store 不接受模糊匹配或
  客户端补偿拼接。Runtime 重启后从最后一个 ContextSummary 派生 Agent 上下文，因此不增加第二份
  Conversation、边界表、revision 或同版本兼容字段。

## v0.19.0 内部上下文兼容存储

- Host Store 把 `InternalContext` 与所在规范 UserMessage 一起写入既有 Conversation JSONL 和
  queued message JSON；不增加 Provider request-only 信封表或第二份消息正文。
- 恢复校验同时接受旧 `Injected` 与新 `InternalContext`；新结构的 boundary、kind、retention key
  在 `agent-types` 反序列化边界校验，非法正文令恢复 fail-closed。
- Recall/FTS、产品分页、导出和展示继续排除两类内部 Part，不能把结构化内部正文索引成用户内容。

## v0.19.0 本地 Skill 扫描与名称状态存储

- Host 只扫描 Session 冻结的有序 Workspace 根目录和用户 Home 各自的
  `.ez-assistant/skills`、`.agents/skills`；每个 Root 只认直接子目录，不沿工作区祖先或其他客户端
  目录扩展。
- `serde-saphyr` 仅在 Host 反序列化 frontmatter。YAML、必填字段或边界不可确定时跳过候选；
  可选字段无法采用时使用缺省并生成诊断，不修改源文件，也不执行包内脚本。
- 发现扫描只读取 `SKILL.md`，对候选数、定义/frontmatter 大小和候选特殊类型设固定上限；
  候选项只保留源目录，不枚举或读取普通资源，Root 不可完整遍历令整次投影不可用。
- SQLite `skill_name_states` 只保存通过校验的名称、布尔开关和更新时间；单行 upsert 使用
  Immediate transaction。测试只打开 `TempDir` 或内存数据库，不访问用户实际 Runtime Home。
- v0.25.0 起不持久化 Session 技能目录。旧 `skill_catalog_json` 列仅为既有 SQLite 结构保留，新记录写空占位，恢复不读取它；不批量清理安装版数据。精确已激活正文继续保存在对应消息中。
- 普通资源按 Skill 指令通过既有文件/Shell 工具读取共享 Root 中的当前文件，并继续服从具体
  工具的路径与权限规则；Host 不增加 Skill 级权限门禁。
- 系统提示词只随清空和压缩更新；恢复与 Fork 根据消息和 Activation 账本保留历史，不扫描当前文件修补历史。

## v0.19.0 用户 Skill Activation 持久化

- v0.19.0 当时以 `inputs.skill_activation_json` 保存 Input 的冻结 Activation，以
  `skill_activations` 保存历史 ledger。v0.32.1 F02 将这两处限定为待消费选择；用户接纳仍原子写入
  Input、首次 Run 和待消费选择，可靠消费后仅文件承载历史，详见下方 F02 边界。
- Host 校验 user Activation 的 Session/Input/Run/Message、owner、trigger 和 `skill:<name>` retention
  关系，但不执行 Skill 级权限判断；真实工具调用继续进入既有 Authorizer 与审批链。
- 启动恢复同时读取 Input 关联与 ledger；Runtime 还会按 activation id 核对两份结构完全一致，并验证
  目录 revision 与 definition digest 格式及消息、归属关系，不要求历史定义存在于当前目录。旧 Input 缘由缺少字段时按无 Activation 读取。
- Queue 取消、Goal 清理、历史尾段替换和 Session 删除同步删除不再属于规范 Conversation 的 ledger；
  Fork 事务只插入前缀内已改绑目标 Session 的 Activation，不建立 Skill 目录或复制共享文件。
- `list_skills`/`set_skill_enabled` 通过正式 HTTP Command 调用 Runtime；SSE 只发布
  `skill_settings_changed` 失效提示，不成为开关或 Catalog 的第二份权威状态。

## v0.19.0 模型 Skill Activation 原子恢复

- parent/child pending exchange 的 ready 载荷同时冻结完整 Tool Results、可选隐藏 Activation Message
  和 Activation ledger；旧版本只含 Tool Result 数组的载荷继续兼容读取。
- staged append 把 Tool Call/Result、隐藏 Runtime UserMessage、相同 Run 全局 step 引用和 ledger 写入
  同一次 SQLite transaction；只有 JSONL 已发布且 SQLite finalize 成功后才清理 pending。
- 启动恢复按同一 ready 载荷重放全部事实，不能只恢复成功 Tool Result 而遗漏其 Skill Activation；
  owner、Session、parent Run、message id、Model trigger 与 `skill:<name>` retention 关系均需交叉校验。
- parent 与 child 复用同一原子提交协议，但分别写入各自 Conversation owner；共享 Skill 包仍留在
  扫描 Root，不因激活复制到 Runtime Home 或 Session 目录。

## v0.22.0 M0 兼容迁移基线

- SQLite 对 Workspace label/附加目录、Session 冻结附加目录、可空唯一 materialization key、自动
  标题 pending 和旁路 usage 聚合采用 additive migration；重复初始化必须幂等。
- 旧 Workspace label 由主目录 basename 回填，Workspace 与 Session 附加目录默认为空，旧 Session
  不补自动标题。目录 JSON 在 Store 边界按绝对路径、顺序、去重和数量上限 fail-closed。
- 迁移与损坏数据测试只使用内存 SQLite 或隔离 `TempDir`，不得以版本开发为由打开或修改用户实际
  Runtime Home。

## v0.22.0 M1 Workspace 多目录装配边界

- Host 在 Store 边界对完整 Workspace 表单做 canonicalize，并验证目录绝对、存在、可读、UTF-8、
  数量上限与无 canonical 重复；活动 Workspace 主目录全局唯一，附加目录允许跨 Workspace 共享。
- 新 Session 的系统上下文明确写入 label、主目录语义、有序附加目录和“工作区不是强沙盒”；根
  `AGENTS.md` 按主目录到附加目录顺序读取并标注来源根。Skill 扫描使用相同根顺序，根内仍保持
  `.ez-assistant` 优先于 `.agents`，用户来源顺序不变。
- SQLite 保存 Workspace 当前目录与 Session 冻结目录两类事实。恢复 Session 只要求关联 Workspace
  仍存在，不用当前 Workspace 目录覆盖或否定历史冻结环境；相关迁移与恢复测试只使用隔离目录。


## v0.24.0 Session 文件资源与模型交付约定

- Session 资源根的可用身份由 Runtime 提供；Host 按 locator 校验主目录、附加目录序号和精确 Session 私有根，负责有界列举、媒体识别、预览及本地操作前解析。每次读取重新验证 canonical 路径、符号链接和根归属，不把展示路径或缓存当作授权。
- 未知扩展名经过内容检查可作为普通文本预览；二进制不得因改后缀被当作文本。图片与 PDF 必须通过类型校验和字节上限，不返回任意本地路径给网页。
- 新建/清空 Session 冻结一次 file URI 交付约定；继续使用原 System Prompt，Fork 复用冻结指令并重建目标 Session 目录部分。模型请求捕获测试覆盖这些边界，不以静态 Prompt 断言替代真实 Provider 文件交付验收。
- 浏览器、用户终端、页面 LRU 和右栏快照属于 Desktop，不进入 Host 的 Session/Run/Conversation 或 Agent 工具定义。

## v0.25.0 M0：Host 访问控制

- `access/` 拥有有界配置命令队列、Argon2id 密码计算、64 项内存登录表与远程访问策略；由 HostSupervisor 作为可降级子系统监督。唯一 HTTP 服务仍为关键子系统。
- 本机与远程共用唯一端口、Runtime 和处理函数。非本机来源永不接受进程 bootstrap；所有 Web 使用普通登录。`/auth/login`、`/auth/logout` 和 Command 的 `host_access` 分支不进入设备配对或 Runtime 会话领域。
- `[host_access]` 与模型、语音配置共用 `LocalConfigSource`；同源写入锁覆盖阻塞 CAS 全过程，避免并发覆写。配置已保存后刷新 Runtime 配置 revision，密码哈希不进入业务投影。
- 访问开关先 CAS 再发布策略；关闭只停止远程请求的所属连接，已接纳的 Run 继续。普通登录在改密、退出、到期、Host 重启时失效；SSE 正常结束，上传中断并清理暂存，提交前再次校验登录。
- Cookie 为 Host-only / HttpOnly / SameSite=Strict；名称区分协议和 Host 端口，避免同一 IP 不同 Host 进程的 Cookie 相互覆盖，HTTPS 才标记 Secure。Cookie 写请求需要同源 Origin。Bootstrap 要求真实 loopback、精确本机 authority 和实例私有凭据，不依赖 Origin 自报身份。
- `serve --password-stdin` 在持有实例锁后读取至多 1027 字节，移除一组行结束符并校验 1—1024 字节密码；不提供命令行明文密码或找回密码命令。


## v0.25.0 M1：包内 Web

- `build.rs` 只在 OUT_DIR 生成静态文件索引与嵌入代码；显式 `EZ_ASSISTANT_WEB_DIST` 必须为绝对路径且版本一致。Release 缺少页面拒绝构建，调试缺少页面明确返回 503；排除 source map、源文件和配置凭据，拒绝符号链接。
- `http/web.rs` 服务同一前端构建，API 路径不落入 SPA fallback，保留 CSP、禁止 MIME 嗅探、referrer 与缓存规则。构建顺序为前端 → Host → sidecar／Tauri，Host 随桌面级或服务器级应用交付。
- `/auth/session` 提供当前普通登录的脱敏状态；Web Cookie 请求与既有 Command／Snapshot／fetch-SSE 共用同一权限检查。退出、改密和失效触发客户端清除旧业务投影，不新增会话状态或登录刷新体系。


## v0.25.0 M2：统一端口反馈

- 取消第二监听，默认 7240，配置使用 port／server_names。IP 直接访问；域名精确允许，Host 端口与
  实际监听一致。真实 TCP peer 和本机 authority 同时成立才走本机路径；bootstrap 再校验实例私有 token，页面来源不提升权限。
- 开关及域名更新即时生效，端口／协议／证书启动时冻结；设置返回 restart_required，复用显式重启。
- 同一 HTTPS 证书需覆盖 loopback IP 与外部访问名；不提供额外 HTTP 救援监听，不自动降级或随机换端口。
- 端口探测及真实监听由 server 负责；macOS 对 wildcard／loopback 的重用行为需显式检查本机端口冲突。


## v0.25.0 M3：Host 目录与文件

- `http/resources/files.rs` 是现有资源路由共用的私有文件读取基础，Host 任意绝对路径与 Session locator 分别准入；Session 的根来自 Runtime，不因增加任意目录入口而放宽原有边界。没有增加文件管理进程或第二份 Runtime 状态。
- 路径先解析规范目标，再通过 rustix 安全 API 逐级 `openat`／`NOFOLLOW` 打开；普通文件与目录类型从同一描述符核验，`NONBLOCK` 避免 FIFO 替换阻塞。链接替换不允许切换到未经校验的路径。本版仍以现有 Unix Host 平台为实现范围。
- 新增 Host 列目录、选择、预览与下载，以及 Session／附件／工具资源下载；都走同一认证中间件。单层最多扫描 2000 项，UTF-8 无法表示的条目计入 `skipped_entries`，不伪造可操作路径。
- 新的目录／预览与下载请求最多 8 个并发；阻塞任务持有 permit 到闭包结束，下载持有到响应流结束。下载按 64 KiB chunk、初始长度发送，增长部分不追加，缩短报错，设置 attachment／nosniff 与安全文件名；不存在巨型 base64 下载路径。
- 文本 4 MiB、图片／PDF 16 MiB 按实际读取限制；媒体按内容识别并沿用图片解码预算。附件与 tool-file 保留 Runtime 身份解析，工具图片下载继续校验冻结内容哈希。
- 既有 streaming upload／materialization 与 Session 持久语义不变；本里程碑不新增数据库表或数据迁移。


## v0.25.0 M4：用户终端所有权

- 私有 `user_terminal` 子系统归 Host Supervisor，单 socket 单 PTY；不进入 assistant-runtime、Agent Shell、Store 或会话 SSE。连接控制 DTO 在 assistant-protocol，字节 I/O 走二进制帧。
- `GET /user-terminals/socket` 复用真实来源、Host、Origin 和 Cookie／Bearer 校验。首帧 5 秒认证，未认证不创建 Shell；普通登录失效取消对应连接，原生凭据同样受限额约束。
- Host 总计 32 PTY、单登录 8、未认证握手 32、全部 socket 64；输出每块最多 32 KiB 且等待 ACK，输入每块最多 16 KiB 且写完才 ACK。控制和心跳不等待 PTY 输出 ACK；10 秒心跳、30 秒失联、3 秒写入与清理预算。
- 关闭、断线、来源删除、登录撤销与 Host shutdown 都结束所属 PTY。创建来源查询／启动与既有删除命令共用短期 gate；删除成功后取消匹配来源，不复制业务权威状态。失败保留受控进程句柄和脱敏诊断，不能跳过 Runtime 最终 flush。

- HTTP/2 `:authority` 与 HTTP/1 Host 头统一后再进入同一鉴权；拒绝相互矛盾或重复的 Host，Cookie 端口隔离与 Web CSP 使用统一后的地址。

## v0.25.0 M5 会话 refresh 存储补充

Session Command 接纳、结果提交与恢复不限制 Standard/Controller。Skill 刷新沿用输入结果与 Conversation 提交事务，仅保存控制结果与消息，不写系统提示词或目录。
旧目录列不读取，新写入为空占位；不增加目录历史、SQL 表或迁移清理。测试仅使用临时 Runtime Home／Store。


## v0.25.0 启动读取范围

本节取代上文存储恢复条目中的全局“启动”触发时机，不改变既有事务和数据校验规则。
生产启动使用 load_runtime_globals，只加载全局事实；Session 目录、附件和工具图片的扫描／
恢复，以及 Input、Run、命令、Goal、子任务和 Activation 装配均按目标会话进行。
列表直接查有界元信息，不解析历史正文或 Input／Run JSON。会话详情读取不执行写入恢复；
prepare_session_execution 在手动操作前处理目标已记录提交，不重放工具，不恢复旧审批。
全量 load_runtime 只留给已有存储验证，不得用作生产加载失败后的回退。全局孤儿文件清理
不再属于 Host 就绪路径；测试数据只在隔离目录中构造，生产历史数据修复需独立授权。

v0.34.0 各登录用户域独立处理助理命令、私聊文件及头像；企业登录沿用中心、组织与用户绑定的 Runtime、存储和事件流。每个用户域在启动私聊转交前续办带删除标记的助理。Host 发布 Ready 后，用户域的存储 worker 核对会话附件、私聊文件和头像三处引用，回收无引用的登记正文及受管摘要目录内无登记的正文。上传与回收共用该 worker。

跨会话文件交接复用接收方 Session 的附件。Host 在同一事务内登记附件和交接 ID 到实际附件 ID 的映射。相同文件按原始文件名和正文摘要去重，重试按首次映射恢复可读路径。映射随附件删除，Blob 仍由既有引用决定保留时间。


MCP 连接与工具发现不再阻塞监听发布。Host Supervisor 管理可降级的 mcp_startup 子系统；
初始化结束后等待 Host 关闭，初始化中收到关闭则取消，连接资源仍由既有 factory 统一回收。
基本配置／Store 故障仍阻止启动；不得把它们随 MCP 一起后台化或忽略。启动分段日志不含凭据。

MCP Adapter 必须区分单次 JSON-RPC 请求拒绝、取消、超时与 Transport 断开或协议故障；只向 Runtime 返回静态脱敏分类，不转发底层错误正文。单次请求失败不能被投影为整条连接失效。

v0.32.1 建连诊断补充：失败信息使用中文并带实际候选来源（用户添加／插件标识／内置资源）。stdio 沿原 stderr 排空任务逐行识别已知配置错误，单行缓冲最多 8 KiB；只输出固定的安全说明，包括旧版 DeepSeek 缺少原生 JSON、api_key 无效和 JSON 格式错误，不转发任意 stderr、私有路径或凭据。stdout EOF 后最多等待 100 ms 排空诊断，任务仍由原 Transport／cleanup 回收；未知原因保持中文握手失败说明，不猜测缺失配置，不自动切换来源。

## v0.25.1 M0 在线模型发现（部分实现）

- Host 在既有 ModelServiceFactory 中实现单次在线发现；网络与原始 JSON 解析位于
  `resources/model/discovery`，不引入第二份服务商配置、默认选择或模型目录持久化。
- 当前覆盖 OpenAI 风格列表、vLLM max_model_len、百炼原生分页 model_info、Kimi Coding 参数。
  请求提供可为空的 models_path 覆盖与格式；留空由适配器选择默认路径，不按名称猜路径。六个远端连接列表解析与一次显式固定参数
  的最小文本调用已通过；本地 vLLM 未连接，完整规格和产品调用方尚未接通。
- 每次调用独立获取，整次超时覆盖所有分页与响应体；调用方丢弃 future 即取消，无独立分页任务。
  单页 1 MiB／整次 8 MiB／100 页／10,000 模型为资源上限，超过时失败而非截断成功。
- 不自动重试或重定向；分页链接不来自响应，只构造同一显式 Endpoint 的页码查询。错误时丢弃
  全部本次结果，不返回上次列表，错误正文不进入可展示消息。凭据请求不实现 Debug。
- 未声明字段保持未知，非法限制单独标识；发现解析禁止用模型名、静态目录或手工值补齐。用户显式固定参数由独立来源解析处理。
  正式 UI、数据库、TOML 与旧字段切换属于 M3；上文既有行为在完成切换前仍是当前产品路径。


## v0.25.1 M1 迁移与备份基础（未接入生产启动）

- `storage/migrations` 是 Host 私有的版本链、独立快照备份和事务执行能力；M1 仅 cfg(test) 接入，
  engine::open 仍运行现有 schema 初始化。M2/M3 前不向正式产品注册测试 manifest 或目标模型表。
- 版本记录必须是固定 manifest 的完整前缀；逐版本事务内校验、记账，高版本和缺口拒绝继续。
  校验只读，迁移 SQL 不能自行 COMMIT、关闭约束或写版本表。失败只回滚当前版本，不执行后继。
- 备份采用既有 rusqlite 的 Backup API；源快照与独立只读备份精确比较普通表数量、全字段摘要和
  schema，检查完整性与外键；配置另存原件并回读核验。附件与 Conversation 不包含在 SQLite 备份内。
- 真实生产调用必须持有 RuntimeInstanceGuard，早于 worker 业务准入；M1 隔离验证不代表已接通
  这一启动顺序。完整初始 SQL／旧字段消费者切换归 M3，分类依据见
  [数据库初始化分类](../resources/v0.25.1-数据库初始化分类.md)。

## v0.25.1 M2 启动诊断

认证配置、进程独占锁与唯一监听先于业务存储初始化；HttpState 的 Starting/Ready/Unavailable
原子发布真实 Runtime、Gateway、Speech 句柄，不创建占位 Runtime。health/capabilities 保持认证，
未 Ready 时业务命令、事件、上传及终端返回不可用；仅本机原生受控关闭属于进程控制例外。
存储 worker 经有界 watch 报告实际阶段，客户端轮询不会取消、重启或重试数据库初始化。
故障后保留同监听诊断，修复后的显式 Host 重启重新初始化；监听前认证／TLS 故障仍明确失败。


### v0.25.1 M3 模型与迁移入口切换

本版已删除随包 model-catalog.json 和启动目录装配，前述 v0.16 目录说明仅记录历史实现。
StorageEngine 在打开日常业务连接前执行唯一 migrations manifest，终点使用 CARGO_PKG_VERSION；
无账本从 0.25.1 开始，已有库先独立备份并完整回读核验。schema.rs 仅保留日常 FTS 初始化，
旧完整 DDL 只作为 tests/legacy_v0_25_0.sql 人工升级夹具。数据库成功后再执行配置 CAS 清理；
文件收尾失败关闭业务 Store、保留已提交数据库和诊断监听，不自动还原数据库。

## v0.25.2 M1 数据库写前准入

- `migrations/admission` 先核对普通文件、身份、SQLite 头和伴随日志，再建立只读连接；
  WAL／SHM、非 DELETE 模式及非空 rollback journal 均拒绝，不执行恢复、checkpoint 或删文件。
  > **2026-11-30 调整（v0.34.0 版本验收，用户确认）：** 非空 rollback journal 不再一律拒绝。
  > 进程在写事务中途被终止会残留日志，原规则使 Host 此后每次启动都失败且用户无法处理。现在持有
  > 实例锁后、准入检查前，`recover_rollback_journal` 对 DELETE 模式数据库交给 SQLite 标准恢复：
  > hot journal 打开即回滚；头部未同步的残留日志通过写回相同 `user_version` 的写事务清理。随后
  > 做完整性检查，日志仍在则继续返回 `UnsafeJournal`；恢复后照常走全部准入与迁移。WAL／SHM、
  > 非 DELETE 模式与主库缺失的情况维持原规则拒绝。
- 无账本的既有库必须通过已知 v0.25.0 投影检查；仅文件 NotFound 可创建新库。
  下限表损坏或与已提交 manifest 不符时拒绝，不补表、不改值；保留高版本账本拒绝。
- `database_compatibility` 仅由控制器在版本事务中创建／提升，v0.25.2 首值为 0.25.2；
  业务迁移回调不得修改此表或账本。相同下限不写，异常事务不继续后继迁移。
- StorageEngine 先完成准入和迁移，再准备业务目录、FTS；HostResources 和 Recall 密钥也在准入后准备。
  失败继续使用现有认证诊断，Ready 保留存储线程实际核验的版本和下限。
- M1 在 macOS arm64 完成 32 项存储／备份／进程定向验证，含真实 v0.25.1 Host 拒绝升级后库。
  数据与文件、备份回读结果见本地进度；M1 已确认，不等同于完整产品或跨平台验收。

## v0.25.2 M2 应用软件版本准入

- 认证之后、业务或正文读取之前检查双向兼容；缺失／非法／双向过低统一返回 HTTP 409
  和安全版本对。重复或不完整版本头拒绝；显式头不兼容不得回退 Cookie。
- health、capabilities 保持认证但豁免版本门禁；静态页、合法 CORS 预检、logout 保留各自
  来源与认证边界。SSE、命令、上传、目录、原生资源均必须声明当前请求版本。
- 普通 LoginSession 保存本次登录的不可变版本对；快捷 token 交换创建属于当前页面的普通
  会话，不修改原 token 的声明，仍受现有 TTL、容量与改密撤销约束，不新增连接注册库。
- 只有路由注册处媒体组中的八条 GET 媒体／下载路由可复用所属登录声明；原生凭据无该回退。
- Desktop／Web PTY 在五秒 Open 首帧期限内完成认证和兼容检查，再解析目录、创建 PTY。
  显式 HTTP 版本头存在时还须与首帧一致。Device Gateway 的智能终端握手保持原有规则。
- 非数据库测试及 13 项真实 Host／浏览器／原生连接隔离实测通过，14 组源库和备份核验通过；
  范围与原生 GUI 限制见[开发计划](../versions/v0.25.2/开发计划.md#m2-隔离实测结果2026-09-10已确认)。M2 已确认。

## v0.25.2 M3 本机管理边界（实装，本机验收通过）

- Home 按显式参数、环境变量、产品默认值解析并规范化路径别名；所有调用方共享原内核实例锁。
- discovery 私有记录实际可执行路径与 SHA-256，不进入业务 DTO 或远端 capabilities。
- launch 子进程在 Tokio 初始化前调用安全 setsid，关闭标准流；SIGINT／SIGTERM 进入既有监督关闭。
- access read／configure／set-password 是 Host 所有的本机 JSON IPC；复用配置校验、Argon2、
  CAS 与原子保存，不创建 Store、Runtime、Agent 或业务目录。read 不创建文件或收紧权限，
  write 持原实例锁，竞争返回 busy；具体契约见在途技术方案第六节。
- --build-info-json 仅输出构建版本对，不解析 Home 或创建异步 Runtime。系统服务管理仍属于 M5。

M3 已通过 macOS 四组真实 Host 隔离验收（后台与信号、双启动、原来源重启、来源缺失／变化拒绝），四库与八份备份逐表核验一致；不代表 Linux／SSH 或完整 Desktop GUI 已验收。

## v0.25.2 M4 Client 接入补充

- `access probe` 只读核验现有 `run/runtime.lock` 的内核锁；缺失返回 false，拒绝不安全类型、权限和归属，不创建文件、不修复权限、不打开数据库。它是 Host 所有的本机管理契约，任何客户端都可调用。
- Node Client 经既有原生认证 HTTP、Host 短命令和 launch 接入；Host 不依赖 Node、Client 包或菜单状态。实际 macOS 双产品来源复用与受控启停已验证；系统服务仍归 M5。

## v0.25.2 Docker IP 转发准入

非本地访问显式开启后，普通 Web IP 目标不按地址类别过滤，适配 Docker 端口映射／隧道；域名继续显式登记。访问地址配置接受 IPv4、IPv6、大小写和国际化域名，校验及请求匹配共用规范化结果，只检查地址格式而不禁止 IP 输入。普通目标准入不授予原生权限；真实 TCP 来源、原生 authority／凭据与 Cookie 同源保护继续独立执行。Host 无需信任 X-Forwarded-For 或代理伪造的本机来源。


## v0.25.2 统一访问规则

- 普通 Cookie 和 Bearer 共享登录会话、过期和撤销；Authorization 存在时只使用该凭据，失败不回退 Cookie。
- Cookie API 带 Origin 时必须同源；Cookie 建立、状态变更和 WS 握手必须显式同源。
- 通用 API CORS 使用 `*`，显式列出 Authorization／内容类型／兼容头，不返回 Allow-Credentials；预检不代表已认证。
- WS 升级无凭据只能进入既有限额和五秒首帧认证；首帧复用 HTTP 凭据验证，已认证握手不允许切换身份。认证及兼容检查完成前不创建 PTY。
- 本机特权仍由真实 peer、authority 和私有进程凭据共同证明，不用客户端名称、Origin 或 debug 标志授权。

## v0.26.0 M0 模型目录存储与迁移

- `v0_26_0` 迁移只给 `providers` 增加可空目录 JSON、刷新时间与连接变化标记三列；不新增目录表，
  不扫描或改写 Session、Run、Input。旧 Provider 升级后是未刷新空目录，启动不联网回填。
- 目录 JSON 与刷新时间必须同时为空或同时存在，JSON 必须是数组，时间非负；无目录时变化标记必须为
  false。可通过表约束但无法解码为 `DiscoveredModel` 的内容只降级为
  `stored_snapshot_invalid`，Provider 连接仍可加载，Host 不在启动时修补源库。
- Provider 普通 upsert 保留目录列，只有发现输入或凭据改变才把已有目录标记为 stale；目录替换在
  worker 所有的 SQLite 连接中执行完整连接 CAS，失败不清空旧值。v0.25.3 的旧 upsert SQL 不会覆盖
  增量列，但旧 Host 会因较新迁移账本明确拒绝打开 v0.26.0 数据库。
- 软件和迁移终点为 `0.26.0`，数据库最低兼容 Host 仍为最小必要值 `0.25.3`：本迁移是增量列且旧写
  夹具不会破坏目录；该最低值不等同于允许旧 Host 忽略较新的迁移账本。升级沿用独立备份、只读回开、
  全表精确计数／摘要和逐版本事务，M0 自动化只使用 TempDir 隔离库。

## v0.26.0 M2 Run/Input staged 收敛

- Host `settle_run` 在 queued 来源 Input 场景把原 `UserMessage` 放在 staged append 批次首位，并在
  SQLite 完成点同事务校验 Run/Input/Session/message、清空 `queued_message_json`、提交 Input 和终结
  Run；预检冲突发生在正文写入前，不允许只写 JSONL 或只改结构化状态。
- `reconcile_terminal_run_input` 复用 staged append，只接受终态 Run 自己的 queued Input。恢复提交只
  追加原用户消息并提交 Input，保留 Run 原终态；相同或新的恢复操作再次看到 committed 状态时直接
  返回成功，无关 queued Input 保持不变。
- Host 打开目标 Session 时仍先完成既有 staged append，再把状态交给 Runtime 的单 Session 恢复；
  进程可在 staged、正文已写或 SQLite 已提交后的任一点重开，最终正文和关系投影都只出现一次。
- M2 没有数据库 schema、应用协议或 minimum 变化，也不在迁移中扫描、批量修复 Run/Input；历史
  异常只在目标 Session 被 `prepare` 时定向处理。

## v0.27.0 C03 M0 配置与个人域基础

- 版本迁移统一放在 `storage/migrations/v<主>_<次>_<修订>/mod.rs`；该版本的测试、SQL 等配套文件同目录收纳，不在 `migrations/` 根同时放置同名版本入口文件。
- `host.toml` 是 Host 的布局版本、模式、中心配置和 `[host_access]` 的唯一持久来源；原生发现与实例锁仍在根 `run/`。用户业务配置和数据装配到 `users/_personal/`，不能继续读取根个人配置或另建替代库。
- 持有整个 Home 的实例锁后、监听前执行具体 `host_layout::upgrade`。缺少 host.toml 进入 v0.27.0 升级，空 Home 共用入口；先核验独立整套备份，逐项移动，最后发布 host.toml。版本未知、源目标冲突、损坏库或缺库但仍有配套数据时停止，重入依据固定备份和实际文件核对，不自动恢复覆盖。
- SQLite 定位字段、v0.27.0 账本和最低 Host 版本在同一事务提交；已提交 Conversation、冻结 Prompt、C02 历史及派生快照保持原内容。历史附件仅由本域 Store 核实后提供旧路径映射，已记录文件资源仍校验 owner 和 Session 目录范围；不扩展任意 Host 文件请求。
- 个人 Skill 主来源为 `_personal/skills`，根 `skills` 是低优先级补充；自定义 Home 保留原操作系统用户 `.ez-assistant/skills` 兼容来源。旧根 Skill 必须先迁入个人域，不能因升级变为公共资源。
- `access read` 只读预览，不创建 Home、布局或数据库；停服写操作先校验输入和 CAS，再持实例锁完成布局升级，写入 Host 配置。在线 Host 设置不触发用户模型配置重载。
- 构建变量 `EZ_ASSISTANT_DEFAULT_CENTER_URL` 由 Host build.rs 校验并内置。仅首次创建企业配置时使用，显式输入优先；换包保留已有中心地址/身份及模式，不读取目标机器同名环境变量作为配置覆盖。
- M0 尚未接入企业登录和用户 Runtime。企业模式启动明确拒绝业务装配，不得回落个人域；M1/M2 继续完成该入口。真实 Windows/Linux 安装升级和正式制品分发由 C06 验证。

## v0.27.0 C03 M1 企业身份

- `access/enterprise/` 私有适配现有 Center 身份协议；协议版本与软件版本分开核验，首次中心 UUID 经 Host 配置 actor/CAS 绑定。禁止重定向，普通核验 5 秒、登录/改密 15 秒、响应体 64 KiB；不返回中心原始错误或秘密。
- 复用 `Credentials` 登录表及 `AccessPermit`。每用户键（center_id/user_id）只保存当前 Center Token/key；Desktop/Web 新登录原子替换同一状态。网络不持锁，同凭据正在进行的核验共享 future，结果提交比较对象身份；取消最后一个核验请求即释放 future，不缓存授权结果。
- Host Token 仍为七天；自然过期只结束客户端访问。身份失效结束同用户全部 Host 登录；2026-11-02 v0.32.1 热修复调整为中心暂不可达保留已有访问和凭据，后续核验仍按原周期继续。Host Supervisor 单一复核循环只关注活动访问；后台工作和 Runtime 收尾在 M2 接入，不能以本阶段声称已取消业务任务。
- 企业主动退出先清本机用户状态及全部相关 Host Token，再尝试撤销退出时捕获的当前 Center 凭据；中心失败不恢复本机状态。Cookie 被新登录替换时只结束旧浏览器登录；快捷兑换不执行新的 Center login。
- 企业 bootstrap 只做本机 Host 管理；native 登录参数只选择 Token 响应，不授予管理权限。身份、改密、退出、Host 配置独立于业务就绪。M1 企业 Host 健康只表示身份服务可用，不打开个人数据库；企业业务、文件和终端在后续用户路由接入前保持不可用。
- Host 模式由 capabilities 公开；本人身份响应使用 no-store，Web 继续 HttpOnly Cookie。login_context 由既有登录 ID 派生，不能作为凭据；企业 Cookie 写入已有边界核对，个人/企业正式客户端及资源/WS 上下文整合在 M3/M4 完成。

## v0.27.0 C03 M2 用户 Runtime 与生命周期

- `user_domain` 由 Host Supervisor 监督，按稳定用户键缓存现有 `ReadyServices`；同用户装配与关闭共用异步锁。个人根为 `users/_personal`，企业根为 `users/<center_uuid>_<user_id>`，Store、Runtime、MCP、Gateway、Speech 使用同一个共用装配函数，根目录不能被业务请求替换。
- v0.31.0 起企业登录成功会排队预热本人用户域，响应不等待装配或同步完成；首次装配和同用户重新登录自动刷新模型、智能体，并检查已安装的同中心插件。个人登录保持既有行为。`POST /runtime/ensure-ready` 等待本人装配完成后返回 204；命令、快照和事件复用同一服务获取入口。管理操作不先初始化业务；停止 Host 的命令等待全部用户域收尾完成后才返回 stopped。
- 客户端断开不取消受监督的初始化，失败先收尾再允许重试；退出或 Host 停止后晚到的结果不能重新开放业务。部分资源也有明确 owner，关闭失败保留失败事实并阻止再次开库，不能用 Drop 冒充成功关闭。
- 主动退出取消本人 Runtime、关闭相关访问并等待回收，其他用户继续。客户端 Token 到期只结束相应访问，既有 Runtime 任务 owner 的工作通知和 Gateway 活动事实决定是否仍需保留资源；活动工作继续参与中心身份复核，无有效登录且工作结束后关闭企业用户域。个人本机 bootstrap 保持既有 Host 生命周期，不因普通 Token 到期失去本机管理入口；个人主动退出仍关闭当前业务域，后续本机访问经同一入口重新装配。
- 回收复用 Runtime 操作门禁复核工作与当前登录，避免接纳任务和关闭竞态。不新增空闲回收、任务级登录映射、用户域配额或第二份 Run 状态。Host 停止并行收尾用户域，保留既有总关闭期限。
- 2026-11-02 v0.32.1 热修复调整：中心暂不可达保留已有访问连接、登录、用户 Runtime 与已接纳工作；2026-11-03 用户进一步确认普通请求使用本地鉴权，就绪等待不依赖中心在线核验。明确身份失效才结束该用户登录。Runtime/Core 不接收 Center Token/key，企业模型工厂统一返回配置未就绪且禁止个人模型编辑；真实代理归 C04。
- M2 只完成核心业务路由及用户服务装配。文件、终端、原生设备及工具路径的完整归属检查仍归 M3，正式 Desktop/Web 登录和退出确认归 M4，不能将当前阶段视为完整产品隔离验收。

## v0.27.0 C03 M3 资源入口与路径保护

- `http/routes.rs` 是 HTTP 路由与准入中间件的统一装配处；按用户资源、原生路径、媒体、账号与管理入口分组。`auth` 和 `compatibility` 不重复维护路径名单。来源与凭据解析在最外层，普通业务先完成登录、账号上下文与本地企业用户域绑定，再检查版本并获取本人服务；退出不依赖中心复核或版本准入，终端仍在有界首帧中完成认证与版本检查。

- HTTP 资源路由在认证后等待并固定本用户 ReadyServices；上传暂存使用用户根的 `data/staging/uploads`，预览、下载、导出与原生路径在本人 Runtime 校验完整资源归属。业务流随访问凭据或用户域结束关闭，不取消已接纳的普通 Run。
- `UserPaths` 按 Host 布局生成默认文件权限规则；Host 文件入口、结构化文件 SPI、图片工具授权和 Workspace 注册共用 Runtime 的规则匹配器，禁止再为用户目录增加独立授权分支。按路径组件及真实目标保护兄弟用户、Host 配置、发现文件、备份和 TLS 私钥，公共 Skill 只读；当前生效及待重启私钥随管理配置更新。递归搜索在 rg 遍历前排除保护树，不读取后再过滤结果；Shell/PTY/MCP 仍具备进程的操作系统权限。
- Cookie 业务请求携带 `x-ez-login-context`，浏览器直接 GET 资源可用同名语义的 `login_context` query，PTY Open 首帧携带 `login_context`；该标识不是凭据。已固定身份的 Bearer 不需要此提示。原生路径还要求真实 loopback 和本机 bootstrap 证明；用户凭据选择用户域，`x-ez-host-bootstrap` 仅证明本机管理来源。
- PTY 的 TerminalOrigin 固定用户键；相同 Session/Workspace ID 的删除清理不能跨用户。退出等待旧域进程关闭，重登的新域不受迟到清理影响。保留原 Host PTY、握手、socket、文件读取额度，Speech 的既有额度由用户服务共用，不新增用户配额。
- MCP 的配置、凭据、连接与默认进程目录按用户装配。Skill 在装配时给出有序来源，工作区优先于个人，Host 公共目录为补充；仅个人装配保留旧 OS Home 来源，扫描按 canonical 根去重。Gateway 与 Speech 继续使用本人配置、Runtime、设备登记和生命周期；不增加企业业务禁用清单。

## v0.27.0 C03 M4 客户端管理配置

- HostAccess 状态返回已保存的模式、中心地址/绑定及重启要求；在线与停服入口复用同一配置校验。当前进程模式和企业中心仍使用启动时的值，保存不能即时换域。
- 配置中的模式、中心地址及清除绑定字段只允许本机管理证明提交；个人 Web 原有访问设置权限不能由此提升。切换身份配置前先关闭非本地访问，重启后显式重新开启。
- 企业配置保存先通过目标中心公开信息核实中心 ID；同 ID 复用登记，不同 ID 选择对应登记，旧登记不注销。读取失败不保存；个人模式切换不访问中心。设备登记按中心 ID 留存在原私有文件中，只有当前中心可以接入；设备凭据发送前核对目标 ID。只读 `GetStatus` 使用有界独立请求队列，中心登记同步等待期间继续从本机配置源读取，不缓存第二份配置事实；配置写入沿用原 actor 串行化和 CAS。
- Desktop 业务凭据与 bootstrap 独立；企业用户退出不妨碍本机管理，但 bootstrap 不能自动恢复成企业用户或初始化个人业务域。

## v0.27.0 C04 M2 中心模型接入

- 企业用户域装配唯一 `CenterModelLoader`，初次启动、当前登录变化和显式刷新触发配置获取；并发意图合并，页面取消等待不取消用户域任务。owner 持有加载任务并在关闭时取消、等待收尾，加载器不另存有效配置。
- 获取时检查中心能力、协议版本、中心身份与同源固定代理路径；网络获取不持身份锁，发布在 Runtime 门禁内核对当前登录及用户域，拒绝迟到结果。
- 企业 Transport 复用既有 Adapter，每次发送取得当前 key，禁用重定向与底层隐式重试；普通响应交原 Adapter。只有中心标记及已知错误码触发控制处理：配置拒绝失效匹配 Arc 并刷新但不重发模型请求，凭据拒绝仅清除匹配的当前登录。
- 个人模式仍使用本地模型工厂；企业模式的主调用、标题、压缩及 child 共用 Runtime 外部准备路径，不回退个人 Provider。

## v0.27.0 C05 子任务窗口存储

现有 v0.27.0 迁移在 `child_tasks` 增加可空、非零正整数 `context_window_tokens`；新任务写入实际装配窗口，旧行保留 NULL。不得以当前模型配置回填，不持久化已用 token 或百分比。升级沿用现有独立备份与事务校验流程；未发布版本的中间数据库不建立兼容迁移。

## v0.28.0 C02 M0 Workspace 存储迁移与 Runtime Home 重定位

- v0.28.0 迁移将 `workspaces.user_directory` 改为 nullable，并保留非空目录的唯一约束；SQLite
  表重建必须保留 Workspace ID、lifecycle、时间与 Session 外键关系，沿用独立备份、事务校验和
  重复启动幂等门禁。数据库最低 Host 版本同步提升到 0.28.0。
- Store 只对非空用户目录做 canonicalize 与身份复用；无用户目录登记每次写入新 Workspace ID。
  removed 列表与按 ID 恢复属于正式 Store 契约，恢复 active 记录必须幂等。
- Runtime Home 整体移动时，Host 仅重定位可严格验证为旧固定布局的 `agent_directory`。同一事务内，
  只把相同 Workspace ID 且 `working_directory` 精确等于旧 `agent_directory` 的 Session 改为新私有
  目录，再更新 Workspace；外部用户目录及其他冻结路径不改写。任一校验或写入异常必须整体停止，
  不得留下 Workspace `agent_directory` 与作为 cwd 的 Session 路径指向不同 Runtime Home 的半完成状态。

## v0.28.0 C02 M1 冻结资源与正式 Host 消费者

- Workspace 当前有效目录为 `user_directory.unwrap_or(agent_directory)`；文件、Shell、Workspace
  终端和 Skill/AGENTS 发现共享该语义。Session 终端、文件和 Shell 使用持久化冻结根，不读取
  Workspace 后续编辑的主目录。
- 新 Session 写入前须匹配 Workspace 当前有效目录；Fork 写入前须与来源 Session 冻结根一致，
  不能用当前 Workspace 目录校验旧会话。无 Workspace 的 Fork cwd 改为目标 Session 私有目录。
- 恢复仅私有目录 Workspace 时，先在原固定布局准备并验证 `agent_directory`，失败不更新
  lifecycle；Runtime Home 重定位仅修复可证明的受管路径，不替换外部冻结 cwd。

## v0.28.0 C02 M2 物化结果只读恢复

- Store 依据 `sessions.materialization_key` 唯一索引定位已提交 Session、首次 Input/Run、附件与 Goal；
  查询不写入数据库或重新执行副作用。HTTP Command 复用当前用户域身份，返回附件摘要前清空 Host
  物理路径，与正常首次物化响应保持相同脱敏边界。

## v0.28.1 F04 问答持久化

Host 只转发问答命令，权威状态仍归 Runtime。每个用户域的既有 SQLite 增加 `session_feedback`，Session/Run 外键管理清理，pending 状态比较更新；轮后回答与 Input 接纳共用事务。迁移版本和数据库最低 Host 版本为 `0.28.1`，使用既有迁移框架的独立备份与验证。

## v0.29.0 F06 M0 连接持久化

个人 `providers` 增加 `server_history_enabled`、`server_history_support_override` 和内部 `server_history_key`；旧记录默认关闭、默认能力判断、无绑定。启用周期绑定与连接同事务保存，普通查询不暴露内部绑定。迁移与数据库最低兼容 Host 均为 `0.29.0`，复用既有事务、账本和独立 SQLite 备份验证。消息与附件文件不在 SQLite 备份范围，升级后回退必须恢复同一时点完整 Runtime Home，禁止原地降级。Host 装配 Responses 时接收 Runtime 的 owner 绑定，M0 当时未启用企业模型，当前企业接入见下文 M2。

## v0.29.0 F06 M1 持久失效周期

同一未发布的 v0.29.0 迁移在现有 `sessions` 增加内部 nullable `server_history_key`，初始/旧会话为空；实际 Session ID 仍保证 owner 唯一。显式选择与 reasoning 设置同时提交周期；默认选择仅更新默认跟随者，固定参数写入/重置仅更新使用该模型的显式会话与当前默认跟随者。全局生成参数接纳前通过同一 Store worker 原子更新全部会话的周期，写入失败不发布新配置。任何事务失败均回滚参数与周期，恢复必须读取持久字段，不从当前路由或时间戳推导是否经历切换。该字段不加入公共 Session DTO，不对 M0 临时数据库形态建立降级或中间迁移。

## v0.29.0 F06 M2 企业续接配置与传输

Host ↔ Center 企业协议及最低版本均为 2，旧版本拒绝混用。加载器继续检查中心身份、同源代理路径与当前用户域，使用中心下发的实际上游能力、启用策略及不透明绑定；不能用代理 URL 推断服务商能力。启用只接受 Responses、Supported 及有效绑定的完整组合，企业普通用户继续只读。

企业 transport 使用冻结配置的私有绑定头和当前登录 key；剥除调用者自带的授权/绑定头，不向上游传播中心绑定。绑定接入 Runtime 既有 owner/ProviderState；同主体换 Token、普通 Host/Center 重启不换链。中心拒绝旧绑定沿用配置失效与刷新机制，不自动重发模型请求或重放工具。

## v0.29.0 F02 M1 交互 Shell 解析

`GET /user-terminals/shells` 归已登录、账号上下文、应用兼容和用户 Ready 保护的资源路由，阻塞探测复用 file_reads 预算。目录和启动共用 user_terminal 的固定解析器，过滤不可执行或不适用项；默认不可用不暗中回退。Unix 默认解析 SHELL/系统用户登录 Shell，明确程序以 -l 启动，显式 zsh/bash/sh 以 -i 启动；Windows 保持既有 PowerShell 默认与固定探测。Created 从本次解析取得实际类型和程序名。Agent Shell 设置和 Session/Run 持久化不变，既有 PTY Supervisor、来源鉴权、限额、回收与背压保持。


## v0.29.0 F02 M2 交互提示符

提示符仅在 user_terminal 创建真实交互进程时配置，不参与目录探测、不变更 Agent Shell。已知 Shell 使用进程局部环境或固定启动脚本，目录文本不拼入可执行代码；未知默认 Shell 保留自身语义。bash/zsh 仅转换标准路径片段并尊重用户动态主题覆盖，sh 显示目录尾名，PowerShell 保留 PS 前缀，CMD 使用盘符提示。

zsh 使用本次受管私有启动文件转发原配置，在进入真实用户配置时恢复其 ZDOTDIR；不写用户启动文件。临时目录归现有 PTY 监督任务，失败启动释放，进程和 I/O 回收后显式清理，关闭回执等待清理完成。该适配不新增协议、持久化结构或独立生命周期服务。具体主题和平台验证边界见 [F02 技术方案](../versions/v0.29.0/features/F02-跨平台桌面与终端体验/技术方案.md)。


### F02 M2 补充：Agent 与 PTY 同源固定目录

resources::shell 统一维护 ShellKind 的可用程序，Unix 支持 sh/bash/zsh；Agent 与 user_terminal 共用探测，可执行校验与 UI 显式目录必须一致。Agent 使用非交互参数和对应方言快照，PTY 独立保留交互启动及提示符，不混用配置。v0.29.0 最终迁移扩展 sessions/inputs/agent_shell_settings 既有 Shell 列的 CHECK；正常升级仍由迁移执行器统一备份与事务管理，旧在途 0.29.0 结构拒绝并要求确认后单独对齐。

## v0.29.0 F04 反馈接入

- `access/enterprise/feedback` 以稳定 UserKey 取得 Credentials 的当前登录，和 Agent/插件共享
  `current_center_login`；不保存第二套 Token Map。手动命令同时绑定原 AccessPermit，工具只绑定用户域，
  每次调用读取最新凭据。能力查询后、POST 前与回执后复核登录代际，不持锁进行网络 I/O。
- CenterClient 的反馈适配固定路径、禁止重定向/自动重试，3 秒连接、5 秒请求、64 KiB 响应上限。
  未取得可靠写入回执时返回 `submission_unknown`，不能推断未落库或后台重放；明确凭据失效才撤销该登录。
- 四个反馈 Command 在 Host 分发，Center 是记录、归属、幂等、状态和审计的唯一权威；Host 不增反馈 Store、迁移或事件。
- `resources/feedback` 只在企业用户 Run 工具集中装配 `submit_feedback`，主/子 Agent 共用用户域。
  resolve 无 I/O；execute 每次生成独立 UUID，复用同一提交服务。工具输入不含身份、环境、中心地址或处理状态。
- 工具使用 General facts 与 Serial 执行。默认 Allow 与文件保护规则一起注入现有 Authorizer；显式 Deny/Ask
  优先级不变，Plan/Build 定义相同。失败返回真实工具错误并提示继续原任务，不产生问答、待办或递归反馈。

## v0.29.0 F01 M0 发布构建信息

`--build-info-json` 保留原软件版本字段，追加目标 `os`、`arch` 及 `enterprise_protocols`；
协议数组与实际中心准入使用 `access::enterprise::SUPPORTED_PROTOCOLS` 同一常量。
该入口不初始化 Runtime Home 或存储，仅供发布脚本读取实际随包二进制的构建事实。
本阶段不改变 Host 停止、替换或登录门禁流程，后续按 F01 里程碑接入。

中心模型控制响应中，503 的 `llm_proxy_unavailable` 与 `llm_record_unavailable`
映射为模型暂时不可用，交由现有有限重试策略处理；400 格式错误、413 请求过大、
鉴权和配置失效保持各自的永久错误或显式刷新语义，不能笼统放宽重试。

## v0.30.0 F01 M1 存储与兼容基线

唯一 v0.30.0 迁移入口为 sessions 增加可空冻结机制、child_tasks 增加冻结机制，旧记录统一恢复为 local_summary；新 Session 未执行前允许未绑定。既有 model_request_records 的 CHECK 扩展 context_compaction，保留全部记录、列、主键与索引，不另建费用账本。压缩消息按用途只登记一次调用费用，不重新统计 ProviderState 中的旧窗口项。

迁移与最低 Host 0.30.0 同事务提交，沿既有独立备份、精确内容核验和旧 Host 准入门禁执行。启动与布局迁移共用同一版本清单。User append 的既有可靠效果同时提交机制；旧 pending 效果缺省 local_summary。冲突的机制不能开始 Run，重启继续读取可靠值。M1 不读取或升级用户 Runtime Home，产品原生状态提交编排仍在后续里程碑。

## v0.30.0 F01 当前可靠提交与代理

原生自动压缩复用 JSONL staged append，消息计数仍对应完整历史；中断恢复不重复计费。手动压缩保留原历史并提交新 generation、费用与幂等回执。v0.30.0 同一迁移调整 Provider CHECK，生成并保留独立配置周期，关闭 ID 续接也可绑定原生状态；保留旧 Provider、凭据、关联固定参数和索引，提交前核验外键。

企业传输只允许已可信绑定 origin 上的固定普通、compact 和计量路径，分别检查当前能力；按配置快照注入绑定，不接受任意辅助 URL。本体不建立 WS 客户端。当前企业协议为 3，最低 Host/正文存储为 0.30.0，旧端拒绝进入。

## v0.31.0 企业登录后同步

- 用户域 Supervisor 监督登录同步任务；模型沿用当前登录变更通知的加载器，智能体沿用共享目录刷新。快捷登录和普通身份复核不重复同步，真正重新登录会再次检查；HTTP 断开不取消后台任务，退出与 Host 关闭沿用户域生命周期收尾。
- 已安装且来源为当前企业中心的插件逐个解析最新兼容包，只升级更高版本及不同摘要，不自动安装市场中的其他插件、不替换手动上传包、不降级。既有 Runtime 安装器负责幂等回执、下载校验、旧包 CAS、安全切换、失败保留及事件通知；用户参数、启用状态和插件数据沿原更新语义保留。
- 更新遇到正在进行的插件操作时等待，使用中的包等待既有使用锁释放。清理阻塞停止本轮自动升级，目录或解析失败记录脱敏诊断；已接纳更新的失败通过插件操作记录展示。各项独立失败不撤销成功登录，不无限重试网络；后续登录重新检查，现有手动刷新与更新入口保留。没有增加协议字段、数据库表或迁移。

## v0.32.0 F01 M0 本机登记管理

`POST /host-network/registration` 接受 `get_status`、`apply`、`withdraw`、`exit` 意图；
真实本机来源与 bootstrap 证明由既有中间件核验。申请额外要求当前企业用户，其他管理操作可仅用
本机 bootstrap，不依赖业务 Runtime 装配，不改变普通访问开关或本机业务权限。

`access/registration` 在既有 HostAccess actor 中执行，与中心绑定和配置变更串行。
Host 根 `network/identity.json` 持有安装标识、按中心 ID 索引的登记材料及各自发布／撤回／退出／已解除意图；
复用 LocalConfigSource 私有读取、CAS 和原子替换。文件受既有 Host 根文件规则保护；秘密不传给 UI。
先保存再发送，结果未知保留同一身份；退出未确认时阻止在线及停服配置入口换中心或模式。

状态查询只返回本次中心事实和明确错误，无中心状态缓存。待退出恢复在 M0 通过同一 HTTP 查询
继续；若原申请尚未到达中心，需要本机企业用户核实原申请后完成注销，不能把 null 当成已解除。
M1 才接入受监督连接、心跳及自动恢复；M0 不阻断本机任务，不新增 UI／业务代理。


## v0.32.0 F01 M1 设备控制连接

`access/registration/network` 是进程级连接 owner，由 Host Supervisor 降级监督。Access actor
继续独占持久登记和中心查询；传输只持有当前身份快照。退出保存后立即取消连接，终态经原接口核实
并保存；中心不可达保留意图，用户退出或 UI 关闭不取消设备连接。

同一中心地址派生 WS／可选 WSS，设备秘密只放认证头，协商校验中心与登记身份；控制帧有界，
读写与心跳期限并行，旧目标取消时 socket 和退避一起释放。连接失败不终止 Host 或本机任务。
登记状态新增 `connection`，本机 `GET /host-network/events` 复用 SSE 提供合并失效提示，
仍校验真实本机来源与原生凭据，无用户 Runtime 前也可订阅。仅调用模式由下述 M2 接入；业务转发仍归 F02。

## v0.32.0 F01 M2 用户访问准入

`POST /host-network/access` 是用户级设备目录、打开／查询／关闭访问入口，沿用现有认证分组，
禁止 bootstrap。界面只传意图；中心凭据及 WS 仍由本机 Host 持有。未登记调用者按出向需求使用
唯一组网 owner，登记连接可复用；换连接取消旧许可，不自动重放 open。

`access/enterprise/network` 在既有 Credentials 内串行同用户首次初始化，现有登录只复用；
新凭据由中心按已准入访问签发，显式本机登录／退出优先，迟到结果按对象身份回滚。
目标通过既有 UserDomains 激活本人 Runtime；访问 Permit 无原生管理权，单许可关闭只结束自己的
LoginSession。账号停用、目标退出及中心身份失效继续沿既有用户收尾，不由设备授权替代。

控制请求、访问初始化和双端续期均归连接 owner；帧、队列、并发和超时有界。有效窗口 45 秒，
20 秒复核，设备心跳不续用户授权；失联和取消释放连接内请求及访问。业务流与媒体尚未接入，
F02／F04 需要继续消费同一许可及取消边界。


## v0.32.0 F02 M0 普通命令代理

`http/proxy` 在原认证之后、用户 Runtime 激活与业务正文消费之前统一消费目标头／query；无目标沿原路径。当前仅开放 `/commands` 普通白名单，两端共用准入函数；目标使用访问 permit 调用原 handler。`GET /capabilities` 通过 `x-ez-network-proxy: 2` 表示目标路由支持，JSON 与已发布能力枚举不变；调用方必须先发现能力，不能把目标参数发给旧 Host 后误执行本机业务。

`access/registration/network/streams` 归同一连接 owner，Source 按本机登录／目标／能力合并准入，流绑定原许可取消。控制与数据分别有界、控制优先、数据轮转；过期／reset 只结束对应流。协议 2 同步中心与两端 Host；异常 TCP 关闭属于可重连传输故障，协议不兼容仍明确停止。禁止自动重放业务写入；响应正文完成须验证 FIN，不能仅依赖 Content-Length。M0 时文件、SSE 和终端目标路径明确拒绝，后续按里程碑扩展。


## v0.32.0 F02 M1 文件与事件代理

文件、媒体与首次物化由 `http/routes` 共用原路由装配；组网内部入口只接受原访问许可，不开启监听或递归代理。`http/proxy` 两端白名单检查方法／路径和业务头，本机消费目标与登录上下文；浏览器 GET 媒体可沿用本次登录的版本声明，凭据不透传。

上传与响应并行、由 HTTP owner 持有，支持提前拒绝和单请求取消；SSE 不设空闲总期限，不维护事件镜像或历史。响应必须校验 FIN 和声明长度，零长度响应提前校验 FIN。附件／首次物化的 staging 以临时路径 guard 清理，取消不删除已提交 Blob。原本机与直接 Host 登录仍走原鉴权、用户域、处理器和存储规则。终端随后由 M2 接入，跨机器与混合负载由 M3 验证。

## v0.32.0 F02 M2 远端终端

目标终端复用原 `/user-terminals/socket` 和首帧契约；`http/proxy` 只注入已校验目标，原 Upgrade 来源边界和首帧账号／版本校验先执行，再打开 Ordinary 访问。本机凭据不转发，目标使用已有可信 permit 及原 Shell 目录、来源解析和 PTY Supervisor。

`user_terminal/socket` 为唯一执行循环，`transport` 仅适配 WS／桥接消息，`bridge` 持有源端双向传输并将目标任务交给原终端 owner。控制连接断开只取消流，不丢弃创建中的 PTY future；目标 owner 取得结果后显式 close 并等待回收。终端 Text／Binary／Ping／Pong／Close 保持消息边界，ACK 与桥接信用独立；终端失联预算不能由中心心跳代替。断线只允许重新创建，不重放输入或恢复 PTY。本机登录与直接远程 Host 登录保持原入口。


### v0.32.0 发布迁移登记

本版用户数据库结构沿用 v0.30.0，版本入口仍显式登记到 v0.32.0，存储最低兼容 Host 保持 0.30.0。该版本仍在唯一迁移清单末尾登记；升级沿用执行器的独立备份与事务，仅增加版本登记，不改业务表。打包前版本检查核对实际清单终点和入口版本；当时的定向测试以编译软件版本验证新库初始化及重复启动，避免仅检查构建信息而遗漏存储准入。

## v0.32.0 F04 M0 原生采集基础

`desktop_media` 拥有原生采集子进程和有界编码帧。helper 与 Host 同目录，按需启动，stdin EOF／显式停止结束采集，关闭必须等待子进程回收；不绑定 Runtime Session／Run，不持有企业授权或新持久状态。M0 仅本机隐藏诊断使用，正式远端调用等待 F04 M1 绑定既有访问生命周期。

macOS helper 使用 Swift／ScreenCaptureKit／VideoToolbox；Windows 使用现有 MSVC／Windows SDK 编译 C++／DXGI／Media Foundation，不扩大 Rust unsafe 例外。采集与输入分离，M0 不注入输入。Windows 当前软件编码降档、交互会话要求及未测边界见 F04 技术方案。Host 最低构建工具链经用户批准调整为 Rust 1.98，软件版本及存储／应用兼容下限不变。

## v0.32.0 F04 M1 授权桌面查看

`desktop_media` 由 Host Supervisor 管理目标采集和两段 WebRTC，消费既有 DesktopView 许可及撤销。UI 通过同一监听的 loopback `/desktop-view/socket` 发起查看，首消息认证，不经普通 HTTP 代理。中心仅转发有界协商；跨设备媒体直连，本机段核验 loopback，不启用 TURN 或二次编码。两段反馈、队列和并发有界，关闭须显式回收 peer 与采集子进程。当前只读主屏最高 720p15；多屏、控制和共享采集归后续里程碑。STUN 只接受显式 `EZ_ASSISTANT_DESKTOP_STUN` 配置，无默认公共服务。


### F04 M2 高清分辨率补充

人工测试反馈后的媒体规格取代 M1 临时 720p 上限：长边 1920／短边 1440、保持比例且不放大，NV12 尺寸向下对齐偶数；两段协商 Baseline Level 5.0。WebView 先核验高清 WebRTC 解码能力，本机 Host 核验 answer 后才允许目标启动采集。初始与最高码率为 8Mbps，继续按两段反馈下调。Mac 使用显示模式物理像素，Windows 软件编码仍最高 15fps、旋转显示限制未解除；本项不引入唤醒、Windows 服务或新持久化状态。详细实现与未测边界见 F04 技术方案／开发计划。

## v0.32.0 F05 OpenCode 接入边界

个人目录发现继续复用同源绝对 `models_path`；企业下发的 `opencode` 身份通过严格枚举及 ExternalModelConfiguration 接纳，即使 endpoint 为中心地址也选择同一具名 Chat／Responses 方言。Host 使用 Runtime 提供的稳定路由构造不可变 OpenCode 请求身份，发送 `x-opencode-session` 和实际 `ez-assistant/<版本>` User-Agent；缺失路由在发送前拒绝。其他 Provider 不发送这些头。

M0 的临时执行门禁已由正式方言替代；OpenCode 当前使用 HTTP／SSE、本地完整历史及摘要，暂不开放服务端续接、原生压缩、输入计量或 WS。SQLite Provider 沿用 TEXT，无新增表、列或迁移。应用准入下限为 0.32.0，存储下限仍为 0.30.0，企业协议仍为 3。

## v0.32.1 发布登记

`v0_32_1` 沿用现有版本链、备份与事务机制，只追加发布账本记录，不改变业务表、用户配置或存储兼容下限。软件版本为 0.32.1，应用下限保持 0.32.0、存储下限保持 0.30.0；旧版本回退仍须遵守现有迁移账本准入与备份恢复规则。

## v0.32.1 Sub2API 模型发现

Host 与 Center 对照共享夹具解析 `sub2api` 增强目录；推理继续使用现有 OpenAI-compatible Adapter。未知限制保持未知，不将 `none` 或不支持并行错误投影成不支持思考／工具。应用兼容下限为 `0.32.1`、支持企业协议 4；既有测试候选的存储账本不回改。

## v0.32.1 随包搜索程序

Host 私有 runtime_tools 只负责从当前可执行文件位置解析随包 runtime-tools/bin：macOS App Resources、Tauri Linux usr/lib/ez-assistant-desktop 资源以及 Client／开发构建相邻目录。文件搜索使用该目录内 rg 的绝对路径；未装配资源的直接 Cargo 开发环境沿用 PATH 查找。Agent Shell 复用 EnvironmentPolicy 的 PATH override，PTY 与 MCP 仅在其 Command 环境前置私有目录，保留原 PATH 并去重，不修改进程全局环境、系统 PATH 或用户配置文件。Bash／Zsh 复用已有终端提示符钩子，在用户启动文件重置 PATH 后补回当前终端工具路径。

构建脚本固定 ripgrep 版本、目标平台、归档长度及 SHA-256，校验成功才装配并携带许可证；运行期不下载。macOS 辅助工具在 App 签名前完成自身签名。Host 协议、模型能力与数据库不参与该分发修正。

## v0.32.1 F02 文件历史与升级边界（M0 已完成）

- 历史帧编码属于 Host 私有实现；正文、Run／Step 归属和可靠历史共用同一 generation 文件，不建立 SQL 历史副本。帧内消息序号与字节位置共同定位，格式头、元数据提交和隐藏消息不得增加可见总数；读取核对完整 owner 与 generation，坏尾行、未知格式和混写均失败。
- F02 切换事务在全部文件迁出、回读和指针核对后删除 `run_message_refs`、`message_feedback`，正常 schema 不保留空表作兼容。旧源准入仍要求原始完整布局；目标准入复用各发布版本保留部分的校验，再明确拒绝这些历史表或视图。旧评价和消息关联仅能在已备份的升级上下文读取，普通查询、评价更新和清空会话不访问它们；失败回滚指针、schema 和账本，不能根据缺表猜测版本。必要队列、未完成控制与独立记账／检索继续保留。
- 当前新建与父／child／控制结果及 Fork 的 generation 写入均使用帧格式；首次启动、retry、Run／child 零消息终结共用 staged append，元数据不增加消息数。消息反馈使用无 Run 的零消息回执，仅写文件事实；待提交尾帧不向普通正文、分页、定位和历史读取发布，回执恢复另走底层原语。分页和完整事实读取复用同一 LRU 的位置，不缓存完整正文或落盘历史索引。旧纯消息读取仅供已备份的迁移源；控制 schema 与 Volatile 语义已按 M0 收敛，完整 Fork 轮次／child 继承继续由 M1 完成。
- 输入队列继续由 SQLite 临时保存待消费正文、顺序、优先级和必要接纳／控制状态；可靠提交前不得提前释放或当作历史写入文件。首次可靠提交冻结只读 Input 来源及顺序，后续 attempt 沿用文件事实；已消费正文及临时优先级在提交效果内释放。正常 Run／Step 归属由现有文件位置缓存读取，旧 SQL 关联只供备份后的迁移源使用；正常追加、恢复与读取拒绝无格式头的文件。
- 消息 Input 在最后一个未完成 Run 可靠结束后，仅保留最小幂等身份；消息 ID、接纳时间、variant／origin、Goal／跨会话／渠道／Shell 字段与回执、Run 控制在同一完成事务释放，失败整体回滚。另一真实 attempt 仍使用时保留必要控制。历史 Input 借用同一位置 LRU 按 ID 读取一条文件事实，不整份解码正文，不回写 SQL；过期 SQL 历史字段不作为读源，下一次准入拒绝残留。真实新 retry 才从文件恢复当前执行所需字段，与 accepted Run 同事务，完成后再释放。重新输入按文件位置核对原 Input，并由最小 SQL 身份取得裁切顺序。不可读会话的诊断装配省略历史值，精确查询仍失败。
- 普通输入与控制命令在幂等命中返回后，先用当前 owner／generation 的位置唯一键检查新 Input、Run 及消息 ID；命令共用原 Input 键索引，继承身份同样保护。拒绝碰撞后不接纳队列、不写回执或新文件；实际未完成身份继续由 SQL 约束保护，不扫描其他会话。重新输入不能借截断复用旧 ID，retry 则沿原文件核对新的 Run ID。首次物化保证新 owner 为空，Goal held Input 复用已有队列身份。
- 新接纳还核对本 Session 保留的 `materialization_input_id`，即使 clear／reenter 已移除原 Input 行和当前文件消息，新消息或命令仍不能复用该身份。该核对只读最小原始绑定，拒绝时不写数据库或文件；首次物化及合法原 key 命中沿既有路径，不补造或重新绑定历史。
- 代理报告在源回执准备前及最终 SQL 完成前均检查目标文件身份；源回执不能锁定另一个会话的历史。暂存期间目标新增同名历史时，源完成事务和报告接纳均不得发布；原回执及控制保留，重开仍拒绝冲突，不覆盖目标或重造历史。EndTurn 新输入属于原 owner，沿自己的唯一回执保持边界，不读取未完成尾帧。
- Skill／MCP SQL 选择只查询真实 queued Input；User 开始或启动前终结的原完成事务释放本 Input 选择及激活 JSON，另一个待消费输入保持原件。模型激活和 Fork 继承只写 owner 文件；正常读取不解码被污染的历史 SQL，下一次准入明确拒绝残留。全部旧 owner 准备后才清除已迁出的选择，失败回滚 schema、选择与指针；会话装配从主／child 文件补齐已消费选择的内存值，不回写数据库。Fork 校验及物化重试改读文件，不依赖已清理的 SQL 历史。
- 控制命令完成后，原 Input 只留下幂等身份和已消费标记；正文、结果、消息 ID、接纳时间、variant／origin 与优先级均清空。普通加载只读取 queued 命令，完成值由文件装配；提交及幂等查询按 Session／原 Input 精确定位，不解码另一排队载荷。Fork 仅复制文件结果，重新输入按文件命令身份裁切 SQL key。换代失败只在旧指针可确认时清理准备件，不因提交结果未知删除权威文件，也不重新执行外部配置／MCP 动作。
- F02 使用既有被引用表重建机制收敛 `inputs` 约束；临时关闭 FK、切换事务、备份、逐表完整性／FK 校验及恢复 FK 均由原迁移器负责。逐列复制真实队列与身份，保留 SQLite 计数上限；已结束命令与消息 Input 的历史字段先迁入文件，再在该事务释放；真实队列及未完成控制保留，失败回滚全部输入、引用、指针和 schema，不以级联删除代替迁出。
- 接纳幂等只定位目标 Session 的原接纳身份；首次 Run 尚未完成时返回真实控制，终态则返回当前文件的只读 Input／Run。物化重试与按 key 查询复用同一结果，不读取终态 Run SQL；原 User 只按消息位置读取一条，未消费的其他队列载荷保持 SQL 原件。Goal held Input 与新代理报告的返回也只读取对应控制，正常产品不再调用全量 SQL Run 加载器；该加载器仅供隔离夹具核对，旧迁出有单独显式入口。终态观察与 Volatile Store 沿同一文件事实及控制边界。
- Run 终态帧同步后，在同一完成事务先精确删除原回执，再检查 child、工具交换及激活依赖并释放当前 Run 控制；任一步失败回滚状态及回执，不靠级联删除掩盖未完成工作。有活动 child 时预检拒绝父结算，不改正文。正常 Run 控制查询只读 accepted／running／cancelling，不解码残留终态；幂等、重试与历史从文件读取。升级依次释放已迁出的 child 和 Run，目标拒绝任何残留终态 Run；旧终态 queued Input 修复仅在已备份升级源启用。列表活动时间使用结算事务更新的 Session 元数据。
- F02 同一切换事务在完整迁出并释放终态后，物理删除 Run 的错误／结束时间列及 child 的最终消息／错误／结束时间列。正常创建不再传入这些字段，可靠结算只更新事务内的状态和取消标记，再显式释放控制；终态值归原文件帧与未完成回执。旧来源布局仍严格核对原列，旧恢复只在备份后的迁出上下文读取和写回；目标拒绝空列重新出现。活动控制携带未知终态值时拒绝升级，删列失败回滚 schema、控制、指针和账本，不静默裁掉源值。
- 独立用量表已物理移除 Run 关联列，真实 request 的 owner／唯一键、类型、模型、token 及时间保持；Session 汇总不变，正常写入不再传入 Run。旧来源布局仍严格核对原列，目标拒绝空列重新出现。主会话、child 与手动压缩换代按可靠源的位置索引排除已有消息，只记录本次新增调用，费用与指针同事务；继承 usage 不补进目标账本。新增摘要／系统边界只冻结真实本地来源，不伪造 Run／Step，也不将未知旧消息改为本地。历史回填只接受有明确非继承来源的消息，旧辅助调用原账本保留，缺失证据不推算；回填、重复提交和重启不重复费用。
- Session 的 `materialization_input_id` 仅绑定原接纳身份，与首次物化同事务提交；没有 Input 外键，用户移除原历史后保留过期身份而不改绑后续输入。正常查询只定位该 Input；缺失或旧身份未知通过现有 `snapshot_stale` 返回，不回退队首、不新建会话或执行。升级只为未换代且原接纳身份可证明的来源补齐绑定；绑定与 generation、schema 及账本一起切换，不改写已发布条目。该列不保存历史正文、时间或结果。
- 按需会话恢复仅查询未完成 Run 控制；首次／最近 attempt 的引用以文件历史核对。旧终态尚待提交的 queued Input 仅在已备份升级源修复，正常库不自动修复违规终态。已完成 Run 不再恢复成执行记录；内存观察同样不重新装配终态执行对象。
- 问答 SQL 只留 pending，归属校验不依赖已结束的父 Run 控制；回答、取消和失效沿原 staged append 将终态写入文件，最终事务删除原 pending。EndTurn 回答与新输入接纳共用零消息回执，文件只含回答事实，Input／accepted Run 和优先级变动同事务完成，新输入正文及选择继续留在 SQL 队列。普通读取合并可靠文件和 pending，未完成尾帧不发布；重试不重复回答、追加消息或调整队列。升级先迁出终态问题，再重建只允许 pending 且仅依赖 Session 的控制表。
- child 启动中断沿用零消息 staged commit，文件终态可靠提交后才恢复父工具结果；回执恢复保留原结束时间，失败不继续中断后续 child。旧无头格式仅在已备份的迁移上下文先收敛 SQL，随后整体迁出。会话恢复只返回未完成 child 控制，终态 child 通过父文件的阅读绑定及其独立文件查询；SQL 控制已释放时仍可定位、分页和回读正文，执行提交仍须有真实控制行。终态控制与已消费 Input 字段按本节规则释放。
- 父 pending 复用 `pending_tool_starts.delegated_child_json` 临时保存 child ID／文件 generation；位置与 child 结算同事务提交，父交换可靠闭合后随原 receipt 释放。正常恢复逐次核对独立 child 文件中的 owner、父 Run／call、generation 和终态，最终正文只取一条 raw message；父工具结果的恢复不再依赖终态 child SQL，不把它恢复为执行记录。child 结算未可靠完成时阻止父交换提前提交 unknown；位置或文件损坏时保留失败，不用 SQL 兜底。旧 SQL 结果恢复仅供已备份的升级源收敛；此改动不表示剩余控制行与历史表已经全部释放。
- 正常父帧也只通过当前工具回执冻结可靠 child 文件描述，普通消息追加不扫描终态 child 控制。完整旧库迁出保留已知 child 目录，即使父正文缺少对应 call；独立文件一并校验换代，不补造父消息和缺失时刻。用户裁尾仍按新前缀的真实关系筛选，不能把该裁切规则套用到整库保存。
- 完整旧库迁出只排除可由 queued Input 身份证明的 Skill／MCP 待消费选择，保留其 SQL 原件；已知历史的正文／Run 绑定缺失则拒绝迁移，不能通过裁尾筛选静默丢弃。准备失败保留原 generation、账本和可读配套备份。
- 有父 pending 的 child 在自身可靠结算事务中先显式删除原 child 回执，再释放终态控制，并同事务提交临时文件位置；不等待父交换结束。失败保留原控制、回执及未更新的位置。父交换完成后文件目录承接，旧控制如已释放无需重建；仍有 child 尾帧或交换时拒绝删除。Run 释放沿本节同一完成事务规则，剩余输入字段及 schema 仍待 M0 收敛。
- 升级源的终态 child 在全部 parent／child 文件准备并切换后，同一事务删除；派生索引的 child 外键及 FTS 触发器先移除，仍有原回执或工具交换的行不得级联删除。最终校验拒绝未清除的终态，失败回滚指针、schema、账本及控制行，配套备份保留。正常 child 控制、执行目标和图片扫描只查询未完成行，阅读回退文件目录；终态 SQL 的载荷或错误 generation 不能充当指针。已对齐库若被注入终态 child 行，下一次准入明确失败，不通过普通恢复自动删除或补造历史。
- 无父工具回执的 Store child 沿原 staged append 同时准备 child 终态及主文件零消息目录；目录回执只关联原 child operation ID 和冻结阅读事实。两个文件同步后复用同一 SQL 完成算法，应用效果并精确删除全部回执，再释放 child 控制；元数据回执同时核对 purpose 与冻结历史一致，不接受回执身份碰撞或另一 owner 的依赖。任一入口可恢复同一提交，失败保留原控制与两份回执，普通读取不发布半份结果；不伪造父工具消息、不增可见消息，也不引入另一套历史日志或执行恢复。
- 定位单个 child 文件时，通过既有有界 LRU 中已归并的 child 最新事实只读取目标条目；全目录消费者仍读取完整目录。owner／generation、未完成尾帧及 pending 位置核验保留，索引不缓存历史正文、不写入历史表。
- child 阅读目录合并主文件绑定与未闭合父交换的临时位置；临时位置逐一核对 child 原件的完整 owner、generation、父 Run／call 和终态，不作为执行恢复或第二份历史目录。详情、标题、Recall 和删除影响使用同一临时阅读边界，跨会话重复 ID 不共享绑定。位置损坏时明确失败，不从已释放的控制行补齐。
- 工具图片恢复合并主文件的历史 child 目录、父 pending 文件位置与在途控制指针，再核对各 owner／generation 的正文引用；child 自身终态提交释放控制后仍保留尚未进入父文件的图片。主文件、已知 child 或 pending 位置不可读时停止完整图片的孤儿清理，只清理明确的临时 `.part`，不通过缺失 SQL 行推断资源已无引用。
- Recall 历史 child 的位置与标题读取主文件目录，尚未闭合父交换的在途 child 只读未完成控制的最小字段；目录读取复用现有有界 LRU 的 child 最新元数据，不拼接整份 owner 历史。head、文档键及更新／重建／失效均包含 Session；移除活动 child 外键后，终态控制释放不影响文本检索，Session 删除仍级联清理。查询先以权威目录过滤完整 owner／generation 再应用结果上限，索引不能自行创建历史身份。F02 切换事务重建普通派生表并移除 FTS 触发器，正常 FTS 初始化发现不完整触发器时一并重建虚拟索引；失败只使 Recall 不可用，不使历史提交失效。历史结构消费者不以该索引代替文件事实。
- 标题检索按 Session／Workspace 范围读取文件 child 目录及未完成控制的最小标题，保留归档语义与结果上限。坏目录通过既有检索页报告局部失败，SQL 会话标题和其他 owner 仍可返回；不从终态 child 行或文本索引补历史标题。删除影响复用文件位置索引的唯一身份，与未完成控制及上传取并集；终态控制移除后计数不减少，文件损坏或尾帧未清时明确失败，不把未知数量显示为零。
- 重新输入比较源／新 generation 的文件 child 目录，裁掉后缀对应的检索 owner，并在提交后清理该 child 目录及位置缓存；保留前缀不依赖终态控制行。切换事务分配新 Input 的真实顺序后，将已提交的替换 User 归属和 accepted Run 同步到未发布文件，再提交指针；重开可恢复归属，真正领取只补开始事实，不重复 User。队列、child 或交换未完成时拒绝裁切；错误后只有确认旧指针仍权威才清理准备件，不自动补写数据库。已消费激活／选择及终态 Run 已按上方规则释放，Volatile 保持同一历史／执行边界。
- generation 准备与回读逐条消费正文，写入批次以完整工具交换为界；追加前校验继续使用可靠源的同一作用域，不复制整份正文或整体 JSON 往返。工具配对及跨帧调用 ID 校验复用 `agent-types` 的同一增量规则，读取结束必须闭合。升级对照源和目标逐条比较规范消息及归并元数据，不以数量或首尾样本替代完整核验；旧终态 queued Input 的收敛只加载该 Input，不预读全库待消费正文。准备只保留单 owner 的规范键／元数据及必要切换清单，不保留全库正文或 child 执行载荷。
- 升级目录通过完整主会话／child owner 游标分批读取，每批最多 64 项；不再通过全库 `StoredChildTask` 装配请求及配置，旧终态 queued Input 也按有界批次收敛。全局只保留必要切换清单与 child 目标代次，逐 owner 的原文件核验及最后单事务切换保持；目录读取本身不写源库，不把分页当作分批发布。
- 升级前独立备份使用 SQLite Backup API 快照、受管主／child 历史及既有小型配置；2026-10-22 用户要求改为历史路径白名单，包括删除恢复暂存历史，不扫描 private、项目、依赖、缓存或未被迁移修改的附件／工具图片。文件不使用硬链接，不跟随符号链接到外部工作区，复制后核对历史清单，清单最后发布并声明 session_history_only。历史坏字节只按原件保存，备份验证不等于原历史健康。此前版本条目中“不含 Conversation／附件”只描述旧备份行为。
- 迁移器使用静态 manifest 的 `(version, migration_key)` 追加身份；原发布项固定 release，原始版本及时间保持。在途 F02 入口先闭合旧 pending、准备并核对全部 owner 文件，再于同一事务复核源／准备件、切换指针、桥接账本和提高存储下限。布局迁移的内存投影只执行 SQL 发布链，文件迁出在布局发布后执行。M0 的迁出、正常读写和控制 schema 已完成验证；M1—M4 及 Feature／版本验收仍须完成，不据此发布当前版本。
- 实际 F02 前的同版本 0.32.1 Host 已验证在新账本上拒绝业务，个人域文件保持不变；该旧程序将未知账本诊断为 `migration_failed`。验证同时核对旧版原账本、新版追加身份、原 release 时间及可读配套备份；不以版本号或模拟 manifest 代替实际旧程序证据。

- F02 M1 Fork 先准备目标主／child 文件、附件改绑和工具图片，再沿原事务发布 Session 与资源绑定；不插入继承 Run／Input／child 控制。child 文件重绑目标 owner 与固定代次，来源删除后仍独立可读。源正文不可用时只在目标父文件保留带 `body_unavailable` 的描述，不写空文件；缺失图片由目标资源入口报告不可用。child 的故障缓存和恢复诊断使用完整 `(Session, child)`，不能以同名 ID 阻断另一个会话。
- F02 M1：Run 可靠终结时，`finished_after_message_id` 冻结本 owner 的实际正文尾位置；零输出 attempt 也有可靠边界。位置由已有文件索引取得，不为独立 Tool 尾消息构造正文窗口；旧数据无此事实时保持未知。Fork 在同一 Store 操作内裁切相关事实与复制资源，继承 child 目录继续保留身份，即使其正文不可用、没有对应物理目录，也不能用新 child 覆盖该身份。

## v0.32.1 F02 请求等待诊断

显式设置 `EZ_ASSISTANT_REQUEST_DIAGNOSTICS=1` 后，Command ingress 使用一次请求的临时 task-local 关联普通 stderr 阶段日志。鉴权前以 Host 实例及请求序数生成摘要标识，JSON 解码后再关联客户端 request_id 的摘要；不提前消费正文，不增加 Header、协议字段或持久追踪表。日志只含固定阶段、单调耗时、摘要关联和 HTTP 状态，不含凭据、正文、Session ID、SQL 或路径。阶段覆盖本机鉴权、企业身份复核、用户域准备、SessionLoader／执行准备、Session mutation 等待、Store 入队／回包、快照投影及响应序列化；Store 回包时间包含 worker 排队与工作，不单独代表数据库执行。默认关闭，派生后台任务不继承请求作用域，取消离开不表示成功。该能力定位等待阶段，不宣称已重现历史现场根因。


### F02 初始化进度补充（2026-10-22）

登录后的 ensure-ready 维持单次等待；已认证的 /health 只读本人已有用户槽位的启动投影，初始化中不等加载锁，也不主动打开数据域。槽位共用加载锁与启动句柄，关闭后释放 Ready 的服务引用。SQLite 页、历史文件、owner 迁移及校验项进度沿已有 watch 发布，阶段切换清空计数，不持久化进度、输出用户路径或暴露其他账号状态。

## v0.32.1 F02 队列领取修正（2026-10-22）

用户确认：入队仅暂存可撤销 Input，不创建 Run／attempt、不发送 RunAccepted、不生成正文处理过程。实际领取创建执行控制；准备期间仍允许队列调整，可靠领取后崩溃按执行中断收敛。新接纳及物化／Goal 恢复结果的 Run 可空，幂等请求保留原 Input；重启未领取队列仍需手动恢复。此约定取代上文历史版本中“入队即创建首次 Accepted Run”的描述。当前前端绑定实际活动轮次，未开始的空主轮次不生成处理过程。具体事务、协议及同版本旧队列收敛见 [F02 技术方案](../versions/v0.32.1/features/F02-分支历史与会话存储修正/技术方案.md#61-输入暂存与实际领取2026-10-22-用户确认修正)。


### F02 升级备份生命周期（2026-10-22 用户确认）

正式数据库启动入口在本轮全部迁移与目标校验成功后删除本轮独立配套备份；失败时保留。清理只作用于本轮返回的确切目录，不枚举旧备份、不跟随顶层链接，不删除原历史 generation。清理失败记录诊断，不回滚已提交数据库，也不把它误报成数据库迁移失败。底层版本执行器继续把已核验备份交给调用方管理；Host 布局迁移及独立配置备份生命周期不在此次调整范围。


## v0.32.1 F05 M0 插件 MCP 文件来源

- Host 只读取包、平台描述符及目录并展开已声明参数，交回 Runtime 单次定义事实。禁用／缺参数的服务仍交回管理定义；占位展开只用于安全投影，ready=false 时不可启动。查询不握手或创建执行状态。
- 插件服务覆盖在本用户 plugins/<name>/config/mcp-overrides.json，结构为 servers.<server_key>；内置及独立来源仍使用本用户 mcp.json。复用 LocalConfigSource 的私有文件、安全读取、原子替换与 CAS，插件来源共享阻塞替换任务持有的文件写门，不另造文件发布器或数据库表。
- mcp-overrides.json 从通用原生配置列表及上传目标排除，防止绕过受管配置校验；其他任意格式原生文件契约保留。已有同名坏文件不自动覆盖或迁移，包升级保留用户 config，读取失败由管理诊断表达。
- stdio 构造显式剔除用户移除的继承变量；受管 env／HTTP headers 已由来源解析，不再将其中形似环境引用的用户值展开成父 Host 秘密。独立服务保留原显式环境引用契约，未改进程全局环境。
- Host 继续薄转发配置、临时测试和目标刷新命令；M0 不包含实际内置搜索子命令或 Skill 内容，不增加产品进程、监听或管理旁路。


## v0.32.1 F05 M2 首批内置资源

- Host 私有 builtin 装配直接提供默认禁用的 deepseek-search 及内嵌 skill-creator；资源随当前二进制交付，没有插件安装行、Python、解压缓存或独立更新任务。用户域把只读 MCP 定义注入 Runtime，用户值仍沿原 mcp.json 的 managedServers.builtin 保存。
- `mcp deepseek-search --stdio` 只启动标准 rmcp 搜索服务，不解析 Runtime Home 或打开数据库、实例锁与产品监听；唯一凭据入口是连接 Adapter 显式注入的 DEEPSEEK_API_KEY 和 DEEPSEEK_BASE_URL。原 stdio 环境清理／白名单不继承父 Host 同名值，无模型 Key、.env 或原生 JSON 回退。
- 搜索按 HTTP attempt、重试、响应体、消息序列化及并发上限收口；取消与 EOF 沿当前请求／进程 owner 终止 HTTP 工作。握手不搜索，保存 Key 不启用；标准 MCP 测试候选仍由原管理生命周期关闭。
- skill-creator 使用仓库维护的原创产品正文，经原 frontmatter／摘要解析和 SkillPackageSource 返回 Builtin 候选；来源标签 builtin:skill-creator 不对应磁盘路径，新技能使用运行环境提供的用户目录或用户指定工作区。


- F05 M3 内置 MCP 描述符遵循现有 normalize_server 的 displayName／toolTimeoutMs 字段，管理投影中的工具超时为 180000 ms；不以未识别字段或 UI 文案代替实际连接配置。


## v0.32.1 F06 M0 运行身份与冻结环境

- `HostResources::for_user` 将实际用户域的 `personal` 传入环境工厂，工厂私有保存并在最后的 `runtime_directories` 部分输出 `runtime_mode`。模式不从全局启动偏好、模型、客户端或路径名称推导；执行与目录属于当前连接的 Host／用户域，模式描述不授予权限。
- Fork 只整体替换 Host 最后的完整环境部分：精确核对外层边界并拒绝内部重复边界、尾随正文、缺失或非末尾部分；不扫描用户指令，也不盲目丢弃最后一部分。符合原边界但缺模式的旧部分可以重建，无法识别则沿环境构建错误失败。工作区保持冻结，会话私有目录按目标新建。
- 恢复直接使用原系统提示词；显式清空沿已有工厂重建并校验目录不变，不因升级回写旧身份。未新增模式配置、公共 DTO、数据库字段或历史副本。

## v0.32.1 F06 同源离线手册

- 内置 `ez-assistant-guide` 复用原候选解析与名称优先级。短入口导航四个虚拟主题；`builtin:` 标签和主题键都不是文件路径，不解压或生成资源目录。
- 环境、Skill、MCP 与插件开发正文直接由官网 Markdown 源编译进 Host，静态映射精确键并剥离网站元信息；编译期限制单页 64 KiB、合计 256 KiB。更新同一正文源，不维护另一份规则或运行时网络回退。
- Host 来源端口核验内置名称及入口定义摘要后返回完整正文；任意路径、URL、旧定义和其他 Skill 均不可命中。Runtime 决定当前冻结 Winner 是否允许读取，Host 不绕过其选择；可靠历史仍归原会话文件。

## v0.32.1 长会话读取与追加性能修正

- 历史头确定格式后直接反序列化规范记录，避免整帧正文经过通用 JSON 树中转；未知格式、混写、残缺尾行和 owner／generation 校验保持。
- Store 的有界位置 LRU 同时保留消息位置、工具调用 ID 校验状态和已归并的最新历史元数据，不缓存完整正文或落盘索引。元数据与位置共用冷扫描及可靠追加边界，查询不再解析带有历史正文的旧提交帧。缓存以路径、文件长度及修改时间核对；不匹配时完整重建。
- 候选追加沿可靠前缀校验新增消息的 ID、调用作用域和工具交换闭包。只有文件同步、SQL 完成事务提交并删除回执后才推进派生位置；恢复时无匹配前缀、异常长度或校验失败即丢弃缓存。待提交尾帧仍由原有读取门禁隔离。
- 冷恢复的有效窗口与位置索引共用一遍扫描；遇到压缩点立即释放此前无效正文，完成 EOF 校验后把有效窗口所有权交还 Runtime。图片只在实际使用时校验，不在会话装配时解码全部历史图片。旧迁移源沿原迁移入口处理。输入仍先进入可撤销队列，领取时才创建 Run，历史不回写 SQL。

- 主会话与子任务的用量数值归 `conversation_usage_snapshots`，历史请求账本沿原 `model_request_records` 保持幂等身份。统计快照与文件追加完成事务同步推进；列表直接查询统计，不遍历 child 正文。新增同版本具名迁移从已有用量账本构建快照，遵循原备份与事务流程，不迁移或复制消息历史。


## v0.32.2 请求失败与 Runtime 断连分离（2026-11-02）

用户确认请求失败与客户端连接中断分别处理，中心网络故障不应关闭正常的 Host 连接。既有 UserState 的 connections 表达用户身份撤销，不表达中心可用性；网络核验失败只返回请求错误，周期核验失败留待下次继续，均保留已有连接和 Run。明确凭据失效、主动退出及 Host 停止仍关闭用户域。2026-11-03 用户确认后，新普通业务请求亦复用有效本地会话，不逐请求在线复核；不增加授权缓存或独立 domain_lifetime 信号。

模型装配与每次发送核对当前用户域和当前 Center 登录，中心网络故障不再被误报为模型认证失效。真实模型请求失败沿既有有限重试和超时策略收敛，失败耗尽产生终态，不触发 Runtime 重建或重放已执行工具。后台活动继续参与中心复核；已有 SSE 持续传递任务事件，只有真实 Host 断连或事件缺口才需要重连和状态同步。


## v0.32.2 本地准入与中心保活收敛（2026-11-03）

普通 HTTP Command、资源、SSE、身份查询及本地 WS 首帧统一同步绑定既有企业用户撤销域，保留 Host 凭证期限、账号上下文、来源、版本和资源归属校验。无网络 I/O，不签发/延长凭据。首次企业登录、凭证兑换/签发和真实中心业务仍执行各自在线契约；组网代理源端复用本地身份，目标访问签发仍由中心准入。

既有 30 秒周期继续复核活动用户：瞬态失败保留本地访问、用户域和工作；明确凭据失效/身份不符按现有流程撤销。同一 UserState 只以 watch 保存最近核验可用性，旧登录结果不得更新新登录；此值仅展示，不作授权缓存。断网期间无法立即获知中心撤权，本地凭证仍按原期限过期。

现有 SSE 新增 Host 控制事件 `center_status`，data 仅为 `{ "available": boolean }`；订阅先发送当前值，再发送变化，不加入 Runtime sequence、不落盘、不暴露身份或凭据。个人域不发送；旧客户端忽略该事件，新客户端未收到时保持未知。订阅结束随现有访问取消和 SSE 生命周期释放，不新增后台轮询或恢复任务。

## v0.33.0 F02 M1 组织模型集合与个人直连

Host 接受中心协议 `[6,6]`，核对模型响应的中心及组织身份、Provider ID 与代理路径。组织模型请求使用本次登录的中心模型凭据。个人模型复用原直连装配，仅使用个人密钥，发送前沿 F01 身份核验区分明确撤权与网络暂不可达。SQLite 保存会话及辅助选择的来源，旧 `managed` 保留原引用和历史以便重选。

来源迁移沿用独立备份和事务。迁移完成后存储兼容下限为 0.33.0。纯本地默认、个人
Provider 与固定参数按原归属保留，空会话选择继续由所属域解析默认。


## v0.33.0 F03 M0 MCP UI 静态沙箱与 Adapter

- `/ui/sandbox-proxy` 是唯一监听上的固定 GET／HEAD 静态入口，忽略 Cookie／Bearer，不取得用户服务，不返回凭据或 Set-Cookie，不接收页面内容参数；真实 TCP／Host／远程访问开关仍校验。响应 CSP sandbox 强制 opaque origin，不使用同源 Blob 或放宽主应用脚本策略替代隔离。
- `rmcp` ClientInfo 协商 MCP Apps UI MIME；工具元数据、结果私有 metadata 及资源分别转换并有界。`resources/list/read` 不成为任意 URL 抓取服务；MCP、UI 与用户生命周期仍使用原连接与 Runtime 权威状态。

## v0.33.0 F03 M1 插件 UI 包与卡片存储

- 中心／Host 的 v2 UI 清单使用共享正反例；包 HTML 必须为 resources 下声明的有界 UTF-8 文件。读取拒绝链接／reparse 和越界，阻塞文件操作在既有 Adapter 中完成，Runtime 不直接读文件。
- 当前用户域 `message_cards` 由原迁移执行器创建，兼容下限保持 0.33.0；receipt＋call＋owner 去重，快照 CAS 使用同一 SQLite 事务。查询只投影摘要，不触发正文／FTS 或 HTML 扫描。
- 卡片清理、分支和重写接入原历史事务；历史 Run ID 只是展示关联值，不继承活动控制或页面端点。所有 HTTP／远端转发仍由原鉴权选择用户域。

## v0.33.0 F03 M2 应用读取

- MCP 资源列表保留有界的项目入口声明；Runtime 核对实际连接、资源 URI 与 app 类型，未声明资源不进入应用目录。新只读命令复用现有身份路由与远端许可，不增加数据库或传输监听。
- 正式 Web 的 `frame-src` 开放 HTTP／HTTPS iframe，外部应用由客户端核对来源并取得用户确认。浏览器按自身的混合内容规则处理嵌入，静态沙箱代理使用独立的响应 CSP。

## v0.33.0 F03 M3 页面工具

`UiTool` 沿正式 Runtime 命令和远端许可传输，使用当前用户域鉴权。Host 的组织切换预检、确认和关闭沿 F01 流程读取 Runtime 工作快照，包含真实页面工具任务及待决审批。


## v0.33.1 F01 历史读取与数据库准入

- 可靠 Conversation 位置索引沿原提交路径维护完整 Run 批次边界，按相邻可见 Assistant 的可靠 Run 归属合批。正文页与 around 读取共用索引，原始 Recall 窗口仍按原始消息位置读取。
- 应用软件与应用兼容下限升至 0.33.1。数据库目标独立于应用软件版本，F01 阶段数据库目标及最低 Host 均为 0.33.0。构建与启动按数据库目标校验迁移清单，应用协议升级不追加数据库账本记录。
- 正式 Host 的导航 ID 查询使用可靠文件索引，热页不扫描正文。预览只解码已核验 owner、代次和资格的目标消息帧；可靠追加、元数据提交、代次替换与进程恢复遵循原索引更新和失效路径。
- Host Web 和远端授权代理消费同一 Runtime 导航查询。完整 owner 与当前用户域由正式命令及代理边界校验。

## v0.33.1 F02 输入历史单一来源

- 本地已提交 Input 与请求键随会话文件可靠发布，命令接纳键沿已提交命令事实读取。SQLite 只保存暂存输入及未完成控制，发布时释放已交接键，末个 Run 结算且依赖闭合后删除输入行。保留独立的 Session 首次物化身份约束。
- 请求键、首个 Run 和输入身份复用会话位置 LRU；正常提交与幂等查询沿当前 owner 和可靠 generation 核对。历史重试从文件恢复必要控制，分支清除继承事实的请求键，裁尾和清空移除对应历史事实。
- M0 的数据库目标及最低 Host 为 0.33.1，可靠历史格式为 2。启动迁移复用配套备份和旧回执恢复，按 owner 流式准备新文件；单个 SQLite 事务发布目录指针、清理 SQL 身份并更新账本。搜索索引随后按新代次增量重建，配套恢复覆盖数据库和会话文件。具体边界见 [F02 技术方案](../versions/v0.33.1/features/F02-用户消息编辑重发/技术方案.md)。
- 普通输入首次领取可附带暂停 Goal 的恢复转换；SQLite 在同一事务中核对原代次和暂存输入归属，保存 Goal、输入绑定及首次 Run。正文随后通过原可靠发布路径写入会话文件，失败或重复领取沿原回滚与恢复边界处理。

- 历史编辑重入复用正文换代，SQLite 同时核对原代次、完整消息数和空闲状态，并原子发布新代次、首次 Run 与可选的 Goal 恢复。新输入身份、来源编辑目标、请求键和消费后的 Skill／MCP 选择随正文文件保存。引文按实际分配的代次重定位，子任务与卡片按可靠保留范围清理。
- 编辑重入从已核验的旧代次索引取得身份和历史事实；新正文同步后在同一遍回读中核对完整内容并生成位置索引。新输入事实单独同步和回读，索引随 SQLite 代次提交后进入有界缓存。新生成代次的 JSONL 正文帧按 512 KiB 切分；超限的单条消息或完整工具交换独占一帧。


## v0.33.1 F04 M0 侧栏排序存储

- `workspaces.sort_order`、`session_resources.sort_order` 和 `sessions.pin_order` 保存各自范围的留间隔整数顺序，排序值不进入协议。创建、补资源行及置顶在原存储事务内赋值，重复置顶不重新入列；排序不推进活动时间。
- 同范围移动、间隔耗尽重排及默认恢复共用 Host 私有排序实现，活动与隐藏条目共用位置。页查询先按范围和生命周期过滤再按最终顺序取页；正式快照／协议读取切换归 M1，移动与恢复默认的产品入口归 M2。
- `sidebar_order_v1` 作为 0.33.1 追加迁移，沿用独立备份和立即事务，不处理正文或换代。历史迁移只按 `(version, key)` 精确命中原 release。升级前要求资源绑定完整；对齐库原有按需补行路径保持，校验器不写数据。早期同版本 Host 必须在写前拒绝未知迁移账本。

## v0.33.1 F04 分组摘要查询

- `sidebar_query` 在同一个存储 worker 调用和 SQLite 读事务内读取项目、分组和置顶；沿 `workspaces.sort_order`、`session_resources.sort_order` 与 `sessions.pin_order` 取页，不读历史正文。
- 分组摘要从项目归属排序索引出发，先过滤生命周期／角色／活动项目再 LIMIT；全局摘要沿创建时间索引，置顶独立读取且不受项目页边界影响。分页通过多取一行给出 has_more／next_offset。

- M2 的 `sidebar_mutation` 经存储 worker 串行执行立即事务，在事务内校验条目、参照、生命周期和项目归属；失败整体回滚。重置涵盖同范围隐藏条目，仅修改排序字段。正式 HTTP 和企业代理均接入两个命令，身份授权沿既有用户 Runtime 边界。

## v0.33.1 Responses 缓存身份

OpenAI Responses 推理服务使用 Runtime 提供的 `conversation_routing_id` 作为 `prompt_cache_key` 默认值，适用于直连及企业转发；按 `openai` Provider 身份启用，不按代理名称或地址猜测。主会话与子任务分别复用已有稳定路由，不新增持久化状态；显式请求值优先，没有路由标识时不补值。输入计量与压缩接口不新增该字段。

## v0.35.0 F01 外部渠道适配

- `src/channels/` 承载助理外部渠道（钉钉 Stream 模式与飞书长连接）的 Host 适配：平台连通、长连接、保活、
  重连和易失连接状态。连接配置与主人绑定由 Runtime 持久化；本模块不持有第二份业务状态，只依赖
  `assistant-runtime` 公开接口与 Host 的无状态工具（附件哈希、文件类型识别），便于以后下沉为独立 crate。
- 来信按连接顺序处理；主人身份由 Runtime 按绑定账号判定，非主人来信不下载附件、不落盘。
  配对码只在内存，有效 10 分钟、连续 5 次错误作废。
- 每个用户域一个渠道服务，作为用户域监督子系统运行；每条连接一个任务，由服务的 `JoinSet` 持有，
  用户域关闭时取消并限时等待。有渠道连接的用户域视为活动，不因客户端登出而卸载。
- 外部渠道管理命令是 Host 命令域 `assistant_channel`，Desktop 与 Host Web 共用；应用 Secret 只在
  连接请求中进入，不出现在任何响应、事件或日志中。
- `channels/platform.rs` 以枚举选择平台并定义共用类型，`stream.rs` 负责重连，`inbound.rs` 负责来信；
  平台接口只出现在 `dingtalk/` 与 `feishu/`。新增平台时补充枚举分支，不在共用流程里写平台判断。
- `EZ_ASSISTANT_DINGTALK_BASE_URL`、`EZ_ASSISTANT_FEISHU_BASE_URL` 只供自动化测试把平台入口指向本地假服务；设置时 Host 记录诊断事件。
- 断开只停用（v0.35.0 F02 改定）：连接行、凭据、主人绑定与联系人保留，Host 不为停用连接建立平台
  连接，也不允许配对；`reconnect` 用已存凭据恢复，`connect` 对已停用的同平台连接更新凭据，
  换用其他钉钉应用时清除主人绑定，需重新配对；飞书账号为
  `union_id`，同组织内换应用后主人与联系人继续有效。连接行随删除助理清理。

## v0.36.0 F01 外部群接待

- 一个群就是一条带有自己接待设置的联系人，接待会话、投递与清理沿用联系人接待。是否响应只看该群是否启用，
  与渠道的「接待联系人」无关。
- 群内只处理 @ 本机器人的本组织成员来信，不识别配对码。新群默认启用，
  停用的群不下载附件、不保存来信。
- 群来信排队执行，不打断正在回答的上一位；单聊来信仍为介入。
- 引用的消息在本地没有记录时，只按标识读取那一条，不读取群历史。
- 钉钉来信自带群名和被引用的内容，不再另行查询；没有原生引用，回复以一行摘要对应提问。来信不带机器人名，富文本中
  对本机器人的 @ 只在没有 @ 其他人时去掉。
- 对方要求换到群里或私聊继续时，接待会话用 `continue_in_chat` 把任务直接送进另一边的接待会话，不经过确认。
  目标由 Runtime 决定：群里可转到发言人或按姓名指定的其他联系人的私聊，私聊只能转到此人发过言的已启用群；转交来的任务不能再自动转走。

## v0.36.0 F03 M0 系统提示词保存

- 主会话压缩时先写入重建的系统提示词，再切换正文；正文切换失败则还原。两步之间退出时，
  下一次输入会重新告知聊天中过时的内容。

## v0.36.0 F03 M1 助理设置存储

- 追加迁移 `assistant_settings_v1`：`assistants` 增加工作说明和工作模型；已启用的全局身份前补上默认身份，表现不变。
  F01 的迁移条目不再修改。

## v0.36.0 F04 M0 助理私有记忆存储

- 追加迁移 `assistant_memory_v1`：`pinned_memories.assistant_id` 为空表示全局记忆，已有记录都保留为全局；
  `assistants.memory_revision` 是私有记忆的集合修订。删除助理时显式删除其私有记忆，外键也会级联。
- 私有记忆渲染为 `<assistant_memories>`，说明它只属于该助理、与全局记忆冲突时以它为准，且不能作为权限或安全规则。

## v0.36.0 F05 M0 事项存储

- 追加迁移 `assistant_matters_v1`：新表 `assistant_matters`（提出人可空、状态检查、修订号从 1 起，按提出人、地点、更新时间建索引），
  `assistants` 增加汇总频率（默认 60，0 为关闭）、水位与上次运行时间；已有助理升级后按每小时汇总、尚未汇总。
- 汇总状态只列出未在删除、有主人聊天的助理；提交汇总在一个事务里推进水位（只增不减）、记运行时间并接收内部输入。
- 删除助理时显式删除其事项，外键也会级联。Host 启动完成并发出重启提示后启动汇总监督者。

## v0.36.0 F05 M1 委托办理的输入接纳

- 助理派工（主控属于某个助理）的 `ControllerDelivery` 按主控与工作会话的共同归属接纳，不再要求派工那一轮仍在执行（结算后的轮次已移出），供主人确认后送达；旧代理派工不变。
- 新增隐藏内部输入 `work_result_confirmed`：目标为接待聊天，来源须是同一助理、同一联系人的工作会话。无迁移，待确认仍只在内存中。

## v0.36.0 F05 M2 汇总频率

- 助理的读取、新建与修改带上 `digest_interval_minutes` 列，汇总监督者与设置页读写同一列；无迁移。

## v0.36.0 F02 M0 内置群存储

- 追加迁移 `assistant_groups_v1`：`assistant_groups`、`assistant_group_members`（已读序号）、`assistant_group_messages`（全局自增序号，
  主人发言按群与请求键唯一，助理发言按助理与工具调用唯一，发言助理不设外键）、`assistant_group_handoffs`（输入为空即待转交，带失败标记）。
  群文件表在 M1 加入。
- 删除助理时显式删除其成员行，群消息保留。
- M2 追加迁移 `assistant_groups_v2`：删除 `assistant_group_handoffs`（已有失败记录折算为成员的最早失败序号），成员表加 `failed_sequence`。
  待转交按成员已读序号、@ 与发言人推出；主人发言的转交汇总也由目标成员的已读与失败序号推出。
- 群命令在 HTTP 命令分发中直接调用 Runtime，不新增路由；群文件路由在 M1 加入。

## v0.36.0 F02 M1 群文件

- 追加迁移 `assistant_group_files_v1`：`assistant_group_files` 与私聊文件表同构，归属为群；已应用 `assistant_groups_v1` 的库不受影响。
  发送群消息时在同一事务绑定文件，未绑定的随 `expire_chat_files` 过期，解散先删群文件再回收 Blob，Blob 回收把群文件计为引用。
- 群文件链接到成员的主人对话（控制会话的附件目录），复用私聊文件的校验与附件写入。
- 新增路由：`POST /assistant-groups/{group_id}/files`（上传），`GET /assistant-groups/{group_id}/files/{file_id}/preview|download`；
  本机与组网入口共用。转交给成员时群已读序号总是推进（含 @ 送达）。

## 企业登录有效期的时钟偏差余量（2026-12-14，v0.37.1 追加修复）

- 中心签发的登录有效期为 7 天。Host 校验剩余有效期时，上限放宽为 7 天加 5 分钟时钟偏差余量；超过才视为中心返回异常。已过期仍按凭据失效处理。
- 原先上限卡在正好 7 天，本机时钟比中心慢不到 1 秒也会判定异常，登录成功后立即注销并提示"企业中心暂不可达"。

## v0.37.2 F03 M1 事件推送接口

- `POST /subscriptions/{domain}/{subscription_id}/events` 是独立路由组，不经过登录、版本声明与跨设备代理，凭据为单个订阅的令牌。
  只接受本机来源，带 `Origin` 的请求一律拒绝，不返回跨域许可；开启非本地访问不改变这一限制。地址与来源校验与 `authorize_request` 共用。
- 检查顺序为来源、用户服务、令牌、正文，令牌无效时不读取正文。只查找已加载的用户服务，未加载时返回 503，不触发初始化。
- `domain` 为 `personal` 或企业用户标识的摘要前缀，只用于找到用户服务，不是凭据。日志只记录订阅 ID、结果与大小。
- `assistant_subscriptions` 与 `assistant_subscription_events` 由 `0.37.2` 的 `subscriptions` 迁移条目新增；删除助理时在同一事务中清除。
