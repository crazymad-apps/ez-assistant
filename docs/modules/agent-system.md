# Agent 系统技术架构

## 一、文档定位

本文定义 Agent 系统的上位技术架构，是 `agent-core`、`assistant-runtime`、`assistant-protocol` 和后续能力适配器的共同约束。各模块文档只能补充本模块细节，不能改变本文的职责和数据所有权边界。

修改 Agent 执行、模型协议、工具、记忆、安全、上下文、Run、会话持久化或相关跨层协议前，必须同时阅读本文和对应模块约束。

## 二、设计目标

- Agent 执行能力独立于 Tauri、UI、会话调度和具体部署形态。
- 同一执行引擎可用于纯本地客户端、C/S、B/S 和本地/远程混合架构。
- 模型、工具、安全、上下文和记录能力均通过稳定边界组合；记忆通过冻结 Prompt 与普通
  工具接入，不形成巨型 Agent 对象或 Core 专用阶段。
- Provider 特殊协议限制在适配层，不污染 Agent Loop。
- Runtime 持有业务 Run、会话和持久化权威状态；Core 只执行一次 `AgentExecution`。
- 所有策略来源在进入 Core 前解析为一份不可变执行规格，不在 Core 内重复维护协议适配、默认值和覆盖关系。

## 三、总体分层

产品组成与技术分层分开描述：2026-09-10 用户明确 Desktop 与 TypeScript Client 为同级产品，
各自分发包内置 Host，均可独立安装或同机共存；Host 不单独分发。两类产品共用 Host／Runtime
能力，组件清单不等于进程清单，不改变下述 Runtime 业务所有权边界。同一用户、同一 Runtime
Home 默认共享一个实例。Client、Desktop、Host 各自携带当前版本及最低兼容版本，同一发布版本
使用一致的下限定义，且该下限只表达应用协议兼容性。每次连接初始化检查双方当前版本均达到
对端下限；不满足时当前客户端启动／连接失败，已有 Host 及任务保持运行。Client 装配、现有
协议版本字段职责及具体生命周期路径由 v0.25.2 方案明确；该方向尚未实现。

用户进一步明确 Client 必须可独立替换技术架构。Host、Runtime、Desktop 和共享协议不得
反向依赖 Client 的源码、构建流程、框架、私有状态或随包 Node；共享协议与发布生成层独立于
Client。Host 及系统服务的运行不要求 Client 存在或常驻，Desktop 自行连接与管理 Host。
Client 内部改造不改变共享配置／数据所有权，不因框架变化提高兼容下限；独立性验收见
[v0.25.2 技术方案](../versions/v0.25.2/技术方案.md)。

同日用户补充：数据库独立持久保存最低兼容 Host 版本，与应用协议下限分开维护。Host 在
实例锁内先只读核查，达到数据库要求且通过存储检查后才允许初始化写入和业务服务；不兼容
时保留数据并报告失败。v0.25.2 M1 已实现 Host 私有兼容表和迁移衔接代码，macOS 隔离存储及真实旧 Host 回退验证已通过，M1 已确认。

```text
Desktop / Other Application
          │
          ▼
Assistant Runtime
├── Session / Message / Run
├── 调度、并发、恢复与配置编译
├── Conversation Journal
├── Session Prompt Snapshot / Pinned Memory Store
├── RecallSource 与记忆工具能力装配
├── 权限规则、审批与工具中断恢复
└── 本地或远程能力适配器装配
          │ ExecutionSpec + ExecutionInput + bound services
          ▼
Agent Engine
├── Context Assembly
├── Single Model Turn
├── Tool Call Loop
├── Safety Decision
└── AgentExecution / Execution Events
          │
          ├── Model Service / Provider Codec
          ├── Tool Service
          ├── Safety / Approval Service
          └── Execution Recorder
```

依赖只能由上向下；Agent Engine 及其能力接口不得反向依赖 Runtime 或应用层。

2026-11-05 用户明确的移动端规划同样包含本地 Runtime，保留必要端侧能力；Shell 可以裁剪或
移除，文件读写限定在有限授权范围。沿用本文的 Runtime／Core 职责与能力装配边界，移动端
进程承载、工具范围、前后台生命周期和中断恢复留所属版本设计确定，当前尚未实现。
需求依据见[移动端 Runtime 补充](../inputs/260904-分布式Agent网络与融合文件系统愿景.md#十二补充移动端-app-内置-runtime2026-11-05)。

现有桌面产品的物理运行形态为：

```text
Tauri Desktop 进程
        │ assistant-protocol / local Runtime Client
        ▼
Runtime Host 进程
        └── assistant-runtime → agent-sdk / agent-core
```

Runtime Host 是正式产品进程；Session 是该进程内的逻辑单元，不创建会话级操作系统子进程。
系统服务属于平台生命周期能力，不能与独立 Runtime 进程混为一谈。v0.25.2 已确认提供默认关闭、
可显式配置的自启服务，主要面向 Linux 服务器，由 Client 本机平台适配负责；具体方式与崩溃拉起
策略归技术方案，不进入 Runtime 业务状态。

窗口判断、规范历史布局、replacement 校验和压缩策略边界位于共享
`agent-context` crate。v0.3.0 的正式调用方是 `agent-core`，临时
`runtime-harness` 直接装配其余能力完成版本验证；正式 `assistant-runtime` 是否以及
如何接入留待总体设计。`agent-core`、Harness 和未来 Runtime 都只能向下依赖它；
`agent-context` 只依赖 `agent-model` 和 `agent-types`，不得反向依赖 Core、Runtime、
Provider Adapter、应用协议或存储。

## 四、核心术语和所有权

### 4.1 Runtime Run

`Run` 是 Runtime 的业务实体，拥有：

- `RunId`、`SessionId` 和持久化状态。
- 排队、串行、并发和取消句柄。
- 开始/结束时间、恢复、重试和审计记录。
- Core 事件与具体 Session/Run 的关联。

Agent Core 不创建、保存、查询或调度 `RunId`。

### 4.2 AgentExecution

`AgentExecution` 是 Core 中一次正在进行的执行实例。它由一次 `start` 调用和返回的独立句柄自然区分，不分配业务 ID，也不进入应用协议。

`AgentExecution` 持有本次执行的局部状态：

- 当前规范对话投影。
- 当前模型 step 和已完成工具调用。
- 本次执行预算和 Guardrail 观察状态。
- 事件流、完成结果和取消观察。

### 4.3 协议标识

Core 仍然必须持有模型协议正确性所需的标识，例如 `MessageId`、`PartId` 和 `ToolCallId`。这些标识用于消息排序及工具调用与结果配对，不代表业务 Run。

## 五、执行契约

### 5.1 不可变执行规格

Core 只接收一份已经合并、校验并解析完成的 `ExecutionSpec`：

```rust
pub struct ExecutionSpec {
    pub system_prompt: SystemPromptSnapshot,
    pub model: Arc<dyn ModelService>,
    pub tools: ToolSetSnapshot,
    pub context_window: Arc<ContextWindowEvaluator>,
    pub model_request: ModelRequestConfig,
    pub budget: ExecutionBudget,
    pub guardrails: Option<GuardrailConfig>,
}
```

Core 不定义 `AgentProfile`。配置文件、用户偏好、Agent 模板、会话覆盖和临时参数均由 Runtime 合并；`ExecutionSpec` 是执行时唯一事实源。

`ModelRequestConfig` 只冻结 `tool_choice`、generation、reasoning 和命名空间化
Provider Options，并在同一 AgentExecution 的每个 Model Step 原样复用。endpoint、credential、
model 和 context window 仍属于 ModelService 构造；Core 不按 Provider 名称分支或自动启用
DeepSeek thinking。

### 5.2 执行输入与控制

业务输入和执行控制必须分离：

```rust
pub struct ExecutionInput {
    pub conversation: ConversationSnapshot,
}

pub struct ExecutionContext {
    pub cancellation: CancellationToken,
    pub recorder: Arc<dyn ExecutionRecorder>,
    pub authorizer: Arc<dyn ToolAuthorizer>,
}
```

- `ExecutionInput` 只包含 Runtime 已经选定的完整有效对话快照；新用户 Run 必须先将
  UserMessage 写入规范历史再构造 Snapshot，Core 不再单独追加用户输入。
- `ExecutionContext` 只包含取消、落账和授权控制面。
- Core 不通过 `ConversationRef` 自行加载 Session；Runtime 传入规范快照。

### 5.3 返回句柄

```rust
pub struct AgentExecution {
    pub events: AgentEventStream,
    pub completion: CompletionFuture,
    pub control: ExecutionControl,
}
```

Runtime 为每个 `AgentExecution` 单独消费事件，再附加自己的 `RunId` 和 `SessionId`。Core 事件不得为了方便 Runtime 合流而携带业务 ID。

Runtime 必须显式持有消费事件和等待完成结果的 Run supervisor。受控关闭先传播取消并在
有限时间内等待 supervisor；超过上限后可终止 supervisor，并由 Runtime 将仍处于活动态的业务
Run 强制结算为内部失败。Core 的 execution-owned observer 必须持有 engine task 的 JoinHandle；
正常结果、取消和 panic/JoinError 都通过 CompletionFuture 收敛，异常结果使用不含 panic payload
的 `ExecutionError::Internal`，不能让 completion 二次 panic。

## 六、执行状态机

```text
Preparing
    │
    ▼
BuildingContext
    │
    ├── 达到压缩阈值 ────────────────► CompactionRequired
    │
    ▼
StreamingModel
    │
    ├── Context Overflow ─────────────► CompactionRequired
    │
    ├── 无工具调用 ─────────────────────► Completed
    │
    └── Tool Calls
            │
            ▼
      RecordingAssistantMessage
            │
            ▼
      ResolvingToolInvocations
        │
        ├── 未知工具/参数无效：产生错误 ToolResult
        ▼
        Authorizing
        │         │
      Allow      Deny：产生错误 ToolResult，对应工具不执行
        │         │
        ▼         │
       ExecutingTools
            │     │
            ▼     ▼
      RecordingToolResults
            │
            └────────────────────────────► BuildingContext
```

模型服务一次只执行一个 Provider Turn。工具调用后的继续、预算、取消和终止全部由 Agent Engine 显式控制，Provider 不得隐藏 Agent Loop。上下文压缩是例外的 Runtime 后继动作：Core 以 CompactionRequired 终态结束当前执行，Runtime 压缩后启动新的 continuation，而不是 Core 在原执行内重试。`Ask` 不在 Core 状态机内：审批由 Runtime 的 authorizer 实现内部挂起、经 Runtime 侧审批交互代理完成。

## 七、规范对话与 Provider 隔离

### 7.1 规范对话

内部对话不得直接采用某一家 Provider 的 `role + content` 数据结构：

```rust
pub enum ConversationMessage {
    User(UserMessage),
    Assistant(AssistantMessage),
    Tool(ToolMessage),
    SystemUpdate(SystemMessage),
    ContextSummary(ContextSummary),
}

pub enum AssistantPart {
    Reasoning(ReasoningPart),
    Text(TextPart),
    ToolCall(ToolCall),
    ProviderState(OpaqueProviderState),
}
```

一次 Assistant 响应必须作为完整 Turn 保存，不能把 reasoning、文本和多个工具调用拆成无法恢复原始顺序的独立 UI 事件。

### 7.2 Provider Codec

Provider Adapter 由四个边界组成：

```text
Model Route → Protocol Codec → Transport → Stream Decoder
```

- Route：模型、端点、认证和能力声明。
- Codec：规范消息与 Provider 原生请求之间的转换。
- Transport：HTTP/WebSocket 和流帧传输。
- Decoder：Provider 流转换为规范 `ModelEvent`。

Provider Codec 必须保存继续下一轮所需的 reasoning、tool call、call ID 和不透明 Provider 状态。例如 [DeepSeek Thinking Mode](https://api-docs.deepseek.com/guides/thinking_mode/) 的工具调用轮次必须回传 `reasoning_content`；若 Provider 偶发省略该字段，DeepSeek Codec 可在回放编码时补入仅用于 wire 的占位值，但不得伪造规范 reasoning 内容。该约束只能存在于 DeepSeek/OpenAI-compatible Codec 和相应契约测试中，不能进入 Agent Loop 的条件分支。

### 7.3 模型建立重试

Provider-neutral 的模型重试只允许包装 `ModelService::stream()` 的建流前错误。上层必须显式
装配有限策略；错误提供 Connection、Timeout、RateLimited、Unavailable 与 Retry-After 等稳定
事实，但不替上层决定是否重试。

- 每个 attempt 使用完全相同的 `ModelRequest`，属于同一个 Core Model Step。
- attempt 数、等待和取消必须可观察；等待与下一次请求都必须响应取消。
- `stream()` 一旦返回事件流，任何后续 `TurnFailed` 都结束当前 Step，不透明重试或拼接输出。
- 流式 Transport 的请求超时必须表达响应建立/相邻 chunk 空闲上限，而不是整个 SSE 生命周期
  的固定总时长；持续收到正文或心跳 chunk 时可以长期运行。若确需模型 Step 或 Run 总时长上限，
  必须使用独立的执行预算，不能复用 Transport 空闲超时。
- Config、Auth、Protocol、ToolArguments、ContextOverflow 和 Cancelled 不进入通用重试。
- v0.32.0 用户另行确认流内 `ToolArguments` 的有限反馈纠正：宿主显式装配纠正额度，
  与原 delays 共用总 attempt 预算；错误只作为下一请求末尾的临时内部文本，不回填坏参数或
  猜测缺失值。`TurnRestarted` 废弃当前尚未提交响应，之前完整提交的工具结果保持可靠；
  当前响应中的工具均未执行，重生成不能重放历史工具。建流前参数错误、其他协议错误与取消不获此许可。
  该机制不改变 ToolCall 的 JSON 不变量、Recorder 契约、数据库或规范历史格式。
- Tool、Recorder、Pinned Store 和 RecallSource 不因模型重试能力获得通用自动重试。

Core 不知道 attempt，也不增加重试状态机；Runtime 或其他上层宿主只通过装配后的单个
`ModelService` 使用该能力。

正式 Runtime 为每个 Run 绑定脱敏 attempt observer：在线事件只公开 attempt、等待、是否
重试和稳定失败分类，不公开 Provider 错误正文；最终模型失败使用专用应用错误码，并把失败
发生在建流前还是建流后、attempt/retry 次数以及是否已有可见输出写入安全终态摘要。该摘要
沿用 Run 现有错误列持久化，不把 retry 事件升级为 Conversation 事实。

## 八、权威记录与观察事件

### 8.1 Conversation Journal

Conversation Journal 由 Runtime 持有，是 Session 对话和恢复的权威状态。Core 不依赖 Repository 或数据库，而是通过已绑定当前 Runtime Run 的 `ExecutionRecorder` 提交两阶段 tool exchange：

```rust
#[async_trait]
pub trait ExecutionRecorder: Send + Sync {
    async fn begin_tool_exchange(
        &self,
        assistant: AssistantMessage,
    ) -> Result<ExchangeReceipt, RecordError>;

    async fn complete_tool_exchange(
        &self,
        receipt: &ExchangeReceipt,
        results: Vec<ToolMessage>,
    ) -> Result<(), RecordError>;
}
```

Runtime 的实现可以在内部持有 `RunId`、`SessionId`、事务和存储连接；这些信息不进入 Core 接口。
begin 产生的 pending exchange 是可恢复写前事实，不直接进入规范快照；complete 必须原子写入整批 ToolResult 并转为 completed。正常取消时，Core 等待工具清理并保留已返回结果，仅为尚无结果的调用补 interrupted；可靠闭合后取消终止，不继续模型调用。Runtime 异常恢复 pending 时仍按 started 事实补齐 interrupted/unknown，不从文件现状或观察事件推测结果。任何 `ConversationSnapshot` 都不得暴露未配对调用。

发生工具副作用前必须完成：

```text
完整 AssistantMessage
→ begin pending exchange 确认
→ 权限决策
→ 工具执行
→ 完整批次 ToolResult
→ complete exchange 原子确认
```

纯内存或测试场景使用内存 Recorder；是否持久化是装配选择，不改变执行语义和消息顺序。

### 8.2 Agent Event

`AgentEvent` 用于流式 UI、日志、指标和诊断，不是规范对话的事实源：

```text
ExecutionStarted
StepStarted
UsageUpdated
TextDelta
ToolProposed
ToolStarted
ToolOutput
ToolCompleted
GuardrailTriggered
ExecutionCompleted / Failed / Cancelled / CompactionRequired
```

审批事件由 Runtime 自行产生，不属于 `AgentEvent`。
compression operation、Context Checkpoint 提交与 continuation 由 Runtime 事件表达，
不伪装成 Core `AgentEvent`。

- Runtime 可以给事件附加 `RunId`、`SessionId` 和序号后持久化或广播。
- UI 断线后以 Runtime 快照恢复，不能依赖重放所有 token delta。
- UI 或观察者事件订阅断开不能改变 Provider 对话内容；Recorder 失败则必须阻止后续副作用并终止或受控恢复。

### 8.3 完整 Trace 与分层回放

完整 Trace 是 Runtime 所有的高敏诊断副本，不是 Conversation Journal。记录点直接复用各层
已经拥有的事实：完整 `ModelRequest` / `ModelEvent`、Provider 编码请求与 raw response、
`AgentEvent` 以及 Runtime/Journal 事件；只为当前缺失的 Provider wire 和 retry attempt 增加
所属层事件，不建立平行 Trace 业务模型。

- Runtime 为 Session、Run、AgentExecution、逻辑模型调用和 attempt 建立关联，并选择关闭、
  元数据或 Full Replay 录制以及持久化、权限和保留策略。
- Core、Model、Provider 和 Tool Adapter 只提供观察接缝，不直接写文件或数据库。
- Authorization、API key、Cookie、代理认证和其他 credential 在记录类型构造前永久排除；
  Full Trace 的其余 prompt、reasoning、工具参数与正文仍按高敏数据管理。
- Trace 写入、队列或容量失败只把记录标为 Incomplete，不改变模型或 AgentExecution 结果；
  Journal 提交失败仍按权威业务错误处理。
- Wire Replay 重走真实 Provider Decoder，Model Replay 重现规范模型服务，Timeline 只读展示；
  三者都不重新执行历史真实工具、审批或 Journal 副作用。
- debug-viewer 继续是允许丢弃的开发观察通道，不能作为 Full Replay 的权威来源。

v0.6.0 不修改正式 Runtime，由顶层 `tools/reliability-demo` 私有验证 Collector、JSONL、完整性
和回放；其文件、事件封装和 CLI 不是产品契约。

## 九、记忆扩展架构

### 9.1 Pinned Memory

少量常驻记忆由实现无关的 `PinnedMemoryStore` 管理。创建新 Session 时，上层读取当前
条目并确定性渲染为一个 System Prompt Part，随后与其他 system parts 一起冻结为
`SystemPromptSnapshot`。恢复、继续和分支复用原快照；修改 Store 后，变化随下一次输入告知当前
Session，清空或压缩时才由 Runtime 按最新内容重建快照。

最终 Session 只需保存渲染完成的 System Prompt 状态。结构化条目、容量规则和 Store Adapter
属于初始化输入与能力装配，不进入 Core 执行状态机。

### 9.2 Memory Recall

大量或外置信息只通过普通 `recall_memory` 工具按需进入当前工具上下文。`RecallSource`
表示可替换的数据源适配器，具体 `MemoryRecall` 实现可以协调多个 Source，负责显式默认
集合、并发、超时、确定排序、精确去重、截断和部分失败。

稳定引用的 `before/after/around` 续读不是所有 Source 的共同能力，由独立可选的
`RecallReferenceReader` 承担。模型仍看到一个 `recall_memory` 工具，但工具层按 action 路由到检索或
续读能力，避免通用协调器被应用层有序读取语义污染。

- Recall 结果天然携带来源，不自动写入 Pinned Memory 或修改 Session Prompt。
- Source 是否对模型可见、是否允许模型指定，由 System Prompt、Skill 和上层授权决定，
  不进入 Source trait 或动态工具定义。
- Core 只看到标准 Tool Call/Result，不依赖 Store、MemoryRecall 或 RecallSource。
- `agent-memory` 只定义实现无关的领域、能力契约、快照渲染和协调逻辑；本地、远程和
  混合 Adapter 由 Runtime、应用或验证宿主实现。
- 本版本不引入 MemoryService、MemoryPlugin、公共 Orchestrator、自动观察、后台整合、
  自动淘汰或自动写入链路。

## 十、安全、预算与 Guardrail

三类约束必须分开：

### 10.1 协议正确性

以下是不允许关闭的正确性要求，不称为 Guardrail：

- Tool 输入和输出 schema 校验。
- Tool call 与 result 的 ID 配对及顺序。
- 模型流唯一终态。
- 取消和失败传播。
- 未完成调用不得记录成成功。

### 10.2 资源预算

```rust
pub struct ExecutionBudget {
    pub max_steps: Option<u32>,
    pub max_tool_calls: Option<u32>,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_duration: Option<Duration>,
    pub max_tool_output_bytes: Option<u64>,
}
```

`None` 表示不设该项上限。Core 不注入隐藏默认值；默认值属于 Runtime 配置编译。

### 10.3 启发式 Guardrail

启用的完全相同调用、连续失败和无进展检测分别支持：

```rust
pub enum ActiveGuardrailMode {
    Observe,
    Enforce,
}
```

- 未配置对应检测器：不检测。
- `Observe`：只发诊断事件。
- `Enforce`：按显式阈值警告、阻断或终止。

整体 Guardrail 配置和每个检测器配置均为可选；Core 不允许未声明的启发式规则静默
中止执行。

v0.4.0 首期只实现完全相同调用和连续失败；无进展检测在没有可靠通用信号前保留为
后续能力。关闭通过未配置对应检测器表达，Observe 只发诊断事件，Enforce 才在完整
结算 Tool Call/Result 后终止当前 AgentExecution。

### 10.4 权限与审批

Core 授权决策仅 `Allow` / `Deny`：`Deny` 在授权闸处转换为错误 ToolResult（回喂模型、驱动循环继续的唯一载体是 error ToolResult），对应工具不执行，循环继续。工具名查找、类型化参数校验、模型可见默认值落实和确定性路径解析必须先形成 resolved invocation；Authorizer、Guardrail 和执行器使用同一份冻结事实，未知工具和无效输入不进入授权。Core 保证每个 Tool Call 独立过闸，并提供按顺序组合类型化策略与最终 Authorizer 的通用机制；普通工具逐项授权执行，只有连续且显式标记为 `ParallelEligible` 的调用可以同时等待授权并并发执行。审批编排（串行询问、攒批询问、规则自动放行）归 Runtime authorizer 实现，authorize 时可观察本轮 resolved batch。`Ask` 不进 Core 词汇表：审批由 Runtime 的 authorizer 实现内部挂起、经 Runtime 侧审批交互代理完成；`ApprovalService` 归 Runtime/Adapter。Plan/Build 等能力上限必须先于 Ask/Auto fallback，Auto 不能覆盖上层明确 Deny。规则保存、UI 交互、无人值守策略和工具中断恢复属于 Runtime/Adapter；模型输出不得绕过安全决策直接触发工具副作用。

## 十一、工具边界

- Tool 使用结构化定义、输入 schema、输出 schema 和稳定错误。
- Dispatcher 分为无副作用 resolve 与一次性 execute；类型化输入只解析一次，授权和
  执行使用同一 resolved invocation。
- 会影响返回范围、时长或副作用的工具默认值必须进入冻结 Tool Definition，不能只
  隐藏在执行器构造参数中。
- Tool Registry 在 `ExecutionSpec` 编译阶段生成不可变快照；执行期间不修改模型可见工具集合。
- Dispatcher 对一个规范 Tool Call 批次做无副作用 resolve，并按明确位置一次性
  execute；它不负责策略、模型请求或 Agent 继续循环。
- 同批工具是否并行由显式执行策略决定；有副作用的工具默认不推断为可安全并行。
- 文件 read/list/search/write/delete/edit 共享文件能力实现；`grep`/`rg` 是 `search` 的内部后端。
- Shell 是独立通用工具，其当前用户权限能力不能被描述为文件沙盒。
- 真实文件与 Shell 机制位于独立本地基础设施 Adapter；Runtime 负责装配工作目录、
  能力策略、审批、环境过滤和中断恢复。真实网络和桌面工具同样位于 Runtime/Adapter，
  均不进入 Agent Engine。

## 十二、Context 与 Memory 的边界

Context Engine 只处理当前模型上下文窗口：

- 稳定 system 前缀和动态上下文组装。
- 基于 Provider usage 与模型窗口的统一上下文占用判断；需要时可由后续版本扩展估算器。
- 工具输出裁剪。
- 压缩、摘要和 Provider overflow 恢复。

Pinned Memory 在 Session 创建前渲染并成为冻结 system prefix；Memory Recall 的结果只以
普通 Tool Result 进入规范对话。Context 不读写 Store 或 Source，不自动把当前对话转成
长期记忆；记忆能力也不直接修改规范会话。

已确定的正式层级边界是：模型服务显式提供 `context_window_tokens` 和当前模式可选的
`max_input_tokens`；共享 Context Window Evaluator 使用最近完整 Provider Result 的
`total_tokens` 和实际上下文窗口判断压缩阈值，并按既有规则计入不透明状态重放预算。
独立输入限制不增加提前压缩策略；缺失 usage 时不增加隐藏 TokenEstimator；
Core 在每个 Model Step 前执行该判断；Provider/Model 层只报告 provider-neutral
Context Overflow；Core 将 Run 内预算阈值或 Overflow 转换为 CompactionRequired
可靠终态。Core 和 Provider 均不得在原执行内隐藏压缩或流建立后的重试；显式装配的模型
建立重试仍属于同一个 Model Step，并遵守 §7.3 的严格边界。

Run 前判断、Checkpoint、用户主动压缩、恢复次数和 continuation 是未来 Runtime
需要承接的行为目标，但其 Session、Run、Repository、事件和并发接口尚未完成总体
设计。v0.3.0 仅由 `runtime-harness` 使用私有临时类型验证以下语义：用户消息先落账；
Run 前压缩成功后再创建首个 Run；Core 交接后压缩成功才 continuation；用户主动压缩
不启动 Core、不生成 UserMessage、也不续跑。

Harness 中 Run 前阈值、Run 内阈值、Provider Overflow 和用户主动压缩四条路径复用
同一个私有压缩编排入口；该入口调用 `agent-context` 的 Layout、Strategy 和 Validator
后提交内存 Checkpoint。该私有入口是行为验证代码，不是正式 Runtime 公共契约。

上下文压缩不得破坏仍需回传的 Provider 状态、未完成工具调用或 Tool Call/Result
配对。Overflow 所在的未完成 Step 整体丢弃；Core 只有在完整 TurnFinished 后才允许
记录和执行 Tool Call，因此交接边界取上一个已完整提交的 Step。Provider overflow
恢复必须有上层编排管理的显式次数上限，不能形成隐藏重试循环。

## 十三、物理组织原则

目标逻辑组件包括：

```text
agent-types
agent-model
agent-tools
agent-tools-local
agent-memory
agent-safety
agent-context
agent-recording
agent-engine
agent-sdk
agent-testkit
```

逻辑边界必须从第一天成立；是否立即拆成独立 crate 由开发计划决定。满足以下条件之一时应拆 crate：

- 需要被 Agent Engine 之外的稳定调用方独立使用。
- 存在多个独立 Adapter，需要阻止反向依赖。
- 编译期边界能显著减少 Provider、存储或应用依赖泄漏。

不能仅为目录整齐创建没有替换边界和独立调用方的空 crate。

v0.3.0 将 Context Engine 拆为 `agent-context`：Core 的每个 Model Step Preflight
是正式调用方，Harness 的 Run 前判断与压缩编排是临时验证调用方。共享
Evaluator/Layout/Validator/Strategy 可以阻止规则分叉；Harness 私有的 Session、Run、
Checkpoint、恢复次数和 continuation 不进入产品 crate。`ModelRequest` 已是统一请求
契约，Core 和压缩策略按各自明确语义直接构造，不增加一一映射的 Compiler/Input DTO。

v0.4.0 将真实文件与 Shell 机制拆为 `agent-tools-local`：该 crate 只向下依赖
`agent-tools`，不感知 Core、工作模式、审批、审计或 UI。`tools/safety-demo` 是验证
调用方和顶层独立开发工具，可装配 Agent Core、Provider 与本地 Adapter，并只在
loopback 提供临时安全页面；其 Session、Run、审批、审计和 HTTP DTO 均保持私有，
不得上提为正式 Runtime 或应用协议。

v0.5.0 将实现无关的 Pinned Memory 与 RecallSource 契约拆为 `agent-memory`；标准
记忆工具壳由 `agent-tools` 提供。`tools/memory-demo` 是顶层验证调用方，可私有实现
JSON Store、RecallSource、Session 和 Journal，但这些类型与文件格式不得上提为正式
Runtime 契约。仓库不建立 `agent-memory-local`，未来 Adapter 由实际应用装配选择。

v0.6.0 不新建 recording 或 replay 公共 crate：Provider wire 事件归具体 Adapter，模型 attempt
事件与建立重试归 `agent-model`；正式持久化编排未来归 Runtime。`tools/reliability-demo` 是顶层
验证调用方，私有实现 Trace 文件、Loader、ReplayTransport、ReplayModelService、Timeline 和
宿主事件，不得把这些临时类型上提为 Runtime 或应用协议。

v0.7.0 新增 `agent-sdk` 作为 `agent-core` 的薄 Facade：一个 Agent 对应一份冻结的
Model、System Prompt、Context Window、ToolSet、请求配置、Budget 和 Guardrail 装配，最终仍
调用唯一的 `AgentExecution::start`。SDK 不持有动态 Conversation、Session、Run、Journal、
审批、Store 或调度状态，也不依赖具体 Provider、本地 Adapter 或应用层。同一会话的执行串行由
上层保证，不同 Agent 可以共享线程安全的底层服务并由 Tokio 异步并发。
普通入口、扩展 SPI 与高级 Adapter API 的候选分层记录在
[`Agent SDK 导读`](../Agent-SDK导读.md)；SDK 只精选重导普通启动路径直接
需要的类型，不隐藏底层扩展边界。

`tools/core-demo` 是 v0.7.0 的顶层 B/S 验证宿主，可以私有实现多 Session、内存 Journal、
安全/审批、JSON Memory Store、Context continuation 和 HTTP/SSE 页面，并装配真实 Provider 与
本地 Adapter。它不属于正式 Runtime、Protocol、Desktop、sidecar 或 daemon；这些私有类型、
文件格式和 HTTP 契约均不得上提为产品或 SDK API。

v0.8.0 开始建立正式 `assistant-runtime` 与 `apps/runtime-host`：Runtime library 持有内存 Session、
Conversation、Run 和执行监督的权威状态，Host 只负责进程入口、具体资源装配与传输适配。
该版本为验证双进程使用的 Unix Socket wire 是阶段性私有实现；自 v0.11.0 起，
正式 Host 改为默认启用的本地 loopback HTTP。v0.25.0 已确认的外部访问设计默认关闭，
允许 HTTP／HTTPS、HTTPS 可选；显式启用后仍复用同一组 Command、SSE 与 Streaming Upload
API，尚未实现。这一演进不改变 Runtime 的业务权威状态或 Host 的适配层定位，也不改变
后续 Runtime 间通信和设备 Gateway 各自的加密协议。

v0.9.0 由 Runtime 接管 Runtime Home 配置、脱敏诊断、model key 和 reload：Session 只冻结
model key 与已渲染 System Prompt，每个 Run 按开始时取得的同一配置快照构造完整 Agent 和
ModelService。Host 不保存第二份配置状态；reload 只影响后续 Run。Runtime 同时采用有界关闭并
持有 Run supervisor 的终止能力，Host 显式观察连接子任务故障；Core 内部执行 task 的完整
JoinError 所有权随后已在 v0.10.0 完成。

v0.10.0 由 `assistant-runtime` 定义基础设施中立的 RuntimeStore 业务端口，Runtime Host 以私有
SQLite 与每 Session Conversation JSONL Adapter 实现它。M2 的 Input 先持久化再唤醒；每个
Session 由单一异步队列执行器串行领取，不同 Session 继续共享同一 Host 并发执行。重启只恢复
持久化事实，不自动续跑 queued Input 或 interrupted Run。M3 已接入 begun/ready pending tool
exchange、整批正文提交与 outcome unknown 恢复，并由 Core execution observer、RuntimeTasks、
Host storage worker/connection owner 分别观察本层 task 的 panic/JoinError。

M4 在该持久化闭环上增加 Session 生命周期和破坏性历史替换：归档只改变结构化生命周期并保留
只读事实；model key 只在 active/idle 状态下切换，已渲染 System Prompt 不变；从历史 User
Message 重新输入通过完整新 generation 与 SQLite 单事务销毁目标及尾段关联，不产生隐式分支。

v0.13.0 在不改变 Core Recorder 契约的前提下增加单层子任务存储目标。父 Run 与每个 child
分别拥有独立 Conversation Journal 和 mutation gate，但共享同一两阶段 Recorder、规范消息编码、
staged append 和 pending tool exchange 算法。SQLite 只保存父子关系、状态和跨介质提交临时事实，
child 正文仍是独立 JSONL；子任务调度和公开观察契约按版本里程碑逐步接入。

M2 的父 Runtime 工具通过现有 AgentExecution 同步启动一个非递归 child：Parent ToolSet 是
Base ToolSet 的单向派生，Child ToolSet 保持 Base 原样。child 只接收自包含任务和显式背景，
复用冻结模型、Context、权限和 Guardrail；其终态提交先于父 Tool Result。M2 保持串行且每个
父 Run 最多一个 child，并发、独立取消、timeout 和公共观察不提前下沉进 Core。

M3 将 `delegate_task` 标记为显式并行资格，并在每个父 Run 内用独立 Semaphore 二次限制实际运行
child 数。child 在取得 permit 前只持有已落盘关系与取消句柄，取得后才创建临时目录并开始计时；
step、tool 与 output 上限由父级通用配置和 delegation 配置取较小值。父取消使用派生 token 级联，
单独取消只发布目标 token；审批仍复用既有三层权限并以可选 child ID 区分归属。父 Conversation
只接收按原 Tool Call 顺序形成的 Tool Result，child 正文和 usage 不复制到父 Run。

M4 把恢复与观察闭环接到上述执行模型：Host 启动先修复 child 自身可靠点并将非终态 child 标记为
`interrupted`，再用 child 终态重建父委派 Tool Result，最后中断父 Run；不自动续跑或重放历史
副作用。公共 list/get/cancel 和嵌套 child 事件严格携带所有权，SSE 只负责实时观察，断线后从
Store Snapshot 与独立 child Conversation 重建。Session 归档/恢复保留 child 关系和正文，child
不会伪装成普通 Session 或 Run。

父 Run 与 child 都由 Runtime 处理 Core 的 `CompactionRequired` 可靠终态。Runtime 使用终态携带的
已消费 Step/实际 dispatch 工具数计算剩余预算，调用 `agent-context` 形成 Rolling Summary，完成
generation 原子切换后继续同一逻辑执行；不得从可能丢失的实时事件反推预算。Provider overflow
与手动压缩当前统一只原样保留最近一个 User Turn；可见输入、隐藏 continuation 和内部插入使用同一
Turn 语义。单一 Turn 自身溢出的轮内压缩留待后续版本完善。

M5 的客户端验证层不新增 usage 权威：父和各 child 的实际 usage 仍随各自规范 Conversation
保存，合计只在页面根据父子关系动态计算。长任务的实时事件按帧合并；折叠 child 不缓存无限
正文或工具 DOM，展开和断线恢复都重新读取权威状态。

## 十四、Harness 验证

Agent Core 必须可以在不启动 Tauri、数据库和真实网络的情况下验证：

- 纯文本完成和流式事件顺序。
- 单个和多个工具调用。
- AssistantMessage 在工具副作用前完成记录。
- DeepSeek reasoning + tool call + result 的往返保真。
- 模型、工具、Recorder 和 Authorizer 失败。
- 取消传播。
- 有限和无限预算语义。
- Guardrail 的 `Off`、`Observe`、`Enforce`。
- 普通记忆工具的 Source 超时、部分失败、来源保留和多轮继续。
- UI 或观察者事件订阅断开不破坏规范对话。
- 建流前有限重试、Retry-After、取消和 attempt 关联。
- Provider wire 观察前后请求、分块、错误和生命周期等价。
- Complete/Incomplete、损坏 Trace、Wire/Model Replay 和并发调用隔离。

测试优先使用 scripted model、fake tool、scripted RecallSource、in-memory recorder、
fake authorizer 和确定性时钟，不依赖真实 Provider 的偶然输出。

## 十五、v0.19.0 统一内插边界

- 新的规范内部 user-role 上下文统一使用 `InternalContext` Part，并通过 Provider-neutral
  `ContextInsertionPlan` 表达位置、持久化和产品可见性；旧 `Injected` 只承担兼容读取。
- Runtime 领域协调器负责规范 boundary 身份和消息构造；功能模块保留自己的状态机和事务入口，
  Provider Adapter 不得创建 Runtime boundary、产品消息、Run 或 step。
- Tool Result 图片的聚合 user-role 信封是由已落账 ToolMessage/Part 确定性派生的 request-only
  计划，只进入当次 Provider wire。Chat/Responses 必须共用批次顺序规划，不写回 Conversation。
- 压缩不按内部上下文类别建立独立保留集合；`InternalContext` 与正文共同服从所在 User Turn 的
  原子边界，当前 Runtime 统一只原样保留最近一个 Turn。

## 十六、v0.19.0 Skill 发现与启停

- 本地 Skill 文件事实由 Host 有界扫描和 YAML 解析，来源归并、同名 Winner、冲突和名称启停由
  Runtime 领域决定；Host 不持有第二份 Catalog 状态机。
- 四个 Root 的优先级固定为工作区 `.ez-assistant`、工作区 `.agents`、用户 `.ez-assistant`、
  用户 `.agents`。目录枚举和诊断排序必须确定，扫描不完整不得以部分结果继续构造 Catalog。
- v0.28.1 发版前修正：启用的插件 Skill 与独立 Skill 同名时优先使用插件，独立候选仅显示为被覆盖；独立来源之间仍沿用原有顺序，独立名称开关不影响插件。两个启用插件同名时不猜测胜者，保持冲突并阻止该技能进入 Catalog。此规则取代 v0.28.0 中插件与独立 Skill 同名即阻止插件生效的约定。
- SQLite 开关只以格式有效的 Skill `name` 为键，不区分来源或层级；禁用不会回退同名低优先级包。
- Skill 是指令来源而不是权限来源；启用本身无需额外权限，包内文件、Shell 等能力仍由现有工具
  Authorizer 决定，`allowed-tools` 不转换为放行规则。
- v0.25.0 起，Session 只冻结创建时的模型 System Prompt 文本，不保存技能目录。列表按需重新扫描，新用户激活与 Run 装配使用当前定义；运行中的执行与历史正文不被后续修改替换。
- 普通资源始终保留在四个共享 Skill Root，按 Skill 指令通过既有文件/Shell 工具访问；Host 不枚举、
  复制或建立 Session 私有 Skill 包。Fork 继承已冻结系统提示词和所选消息中的激活事实，不复制目录。
- 用户每次提交最多携带一个 Skill 名称；输入区再次选择属于客户端草稿替换，发送后由该 Input 独立冻结，
  不形成会话级“当前选择”。Runtime 从当前技能扫描结果解析正文并经统一 `InternalContext` 边界附加。
- Activation ledger 与 Input/Run/消息原子提交，是 Queue 标签、历史消息标签和当前上下文的唯一来源；
  文件或开关变化不改写已冻结事实。Fork 只继承所选 Conversation 前缀内的 Activation。

### v0.25.0 显式 Skill refresh

普通或主控会话执行 `/skill refresh` 时，Runtime 在控制队列边界扫描并提交结果，结果正文提供当时的可用目录，不替换系统提示词。扫描失败显示失败。
`/skill` 和上下文技能列表每次进入读取当前目录，`/mcp` 查询当前服务 Registry。会话不持有目录快照或历史目录；Activation 随消息保存，恢复不依赖当前文件。


### v0.29.0 MCP 目录刷新与压缩恢复

MCP refresh 将刷新结果和目录提交为不触发 Run 的 user-role 消息；默认目录不再每 Run 临时追加。
压缩后丢失的目录和 Shell 环境由 Runtime 在压缩点后的有效上下文中生成新的可靠内部消息，与
replacement 原子提交。它是恢复能力事实，不是移动或改写历史消息，也不放宽完整工具交换、原样
保留尾部或严格缩小约束。具体生命周期见 assistant-runtime 模块的 F06 修正说明。
