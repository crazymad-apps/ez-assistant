# ez-assistant

本地优先的桌面 AI 助手 Monorepo。桌面端基于 Tauri 2；正式 Assistant Runtime 作为独立
产品进程承载核心业务，Tauri 通过本地应用协议作为它的桌面客户端。

## 一、项目结构

```text
.
├── apps/
│   ├── client/                  # Node.js／TypeScript 本机 Host 管理客户端
│   ├── desktop/                 # Tauri 桌面应用（Vanilla TypeScript + Vite + Rust）
│   └── runtime-host/            # 正式 Assistant Runtime 产品进程入口
├── crates/
│   ├── agent-core/              # Agent 推理循环、模型与工具抽象
│   ├── agent-context/           # 共享上下文窗口判断、布局、校验与压缩策略
│   ├── agent-model/             # Provider-neutral 单次模型调用契约
│   ├── agent-memory/            # Pinned Memory、RecallSource 与协调契约
│   ├── agent-openai-compatible/ # OpenAI-compatible Adapter
│   ├── agent-sdk/               # Agent Core 候选便利装配 Facade
│   ├── agent-testkit/           # Agent 确定性测试支持
│   ├── agent-tools/             # Agent 工具 SPI、Registry/Dispatcher、能力契约与标准工具壳
│   ├── agent-tools-local/       # 真实本地文件与 Shell 基础设施 Adapter
│   ├── agent-types/             # Provider-neutral 规范类型
│   ├── assistant-protocol/      # 跨层共享 DTO、事件与标识类型
│   └── assistant-runtime/       # 会话、Run、调度、配置与持久化编排
├── packages/
│   └── assistant-protocol/      # 多产品共享 TS 协议投影与纯兼容判定
├── tools/
│   ├── core-demo/               # SDK 与完整 Core 能力的独立 B/S 验证宿主
│   ├── debug-viewer/            # 调试查看器（独立开发工具：POST 接收 + SSE 广播 + 静态页）
│   ├── memory-demo/             # 记忆能力与私有本地实现的独立验证宿主
│   ├── reliability-demo/        # 完整录制、有限重试与分层回放的独立验证宿主
│   ├── runtime-harness/         # 版本验证宿主（独立按需运行的临时 Runtime）
│   └── safety-demo/             # 安全策略与真实工具执行的独立验证宿主
├── docs/
│   ├── specs/                   # 开发流程、Rust/前端规范、进度模板
│   ├── modules/                 # 各应用/crate 专属约束
│   ├── inputs/                  # 临时想法与需求记录池，不作为流程主线
│   ├── design/                  # 当前版本的在途设计与开发计划
│   ├── versions/                # 已完成/暂停版本的只读归档
│   ├── resources/               # 外部资料与样例
│   ├── 版本管理.md
│   └── 重要决策与变更记录.md
└── Cargo.toml                   # Rust workspace
```

业务插件已迁移到独立仓库 `~/projects/ez-assistant-plugins`，插件源码、Skill、素材、
依赖、开发记录和打包发布均在该仓库维护。本仓库负责插件契约、Host 安装与能力接入、
企业中心管理与分发；联调使用独立仓库提供的插件包，不在本仓库新增业务插件目录或开发记录。

## 二、动手前必读

任何代码改动前都必须读取：

1. [`docs/specs/开发流程规范.md`](docs/specs/开发流程规范.md)。
2. 对应语言规范。
3. 对应模块约束。

涉及任何 Rust 代码时，除下表中的 [`Rust编程规范.md`](docs/specs/Rust编程规范.md) 外，
还必须读取 [`Rust架构设计规范.md`](docs/specs/Rust架构设计规范.md)；前者约束编码与验证，
后者约束 crate/module 边界、依赖、状态所有权和异步生命周期。

涉及 Agent 执行、模型、工具、记忆、安全、上下文、Run 或会话持久化时，还必须读取 [`Agent 系统技术架构`](docs/modules/agent-system.md)。

| 改动范围 | 语言规范 | 模块约束 |
| --- | --- | --- |
| `apps/enterprise-center/**` | [`前端编程规范.md`](docs/specs/前端编程规范.md)（TypeScript 通用部分） | [`enterprise-center.md`](docs/modules/enterprise-center.md) |
| `apps/client/**` | [`前端编程规范.md`](docs/specs/前端编程规范.md) | [`client.md`](docs/modules/client.md) |
| `apps/enterprise-admin/**` | [`前端编程规范.md`](docs/specs/前端编程规范.md) | [`enterprise-admin.md`](docs/modules/enterprise-admin.md) |
| `apps/desktop/src/**` | [`前端编程规范.md`](docs/specs/前端编程规范.md) | [`desktop.md`](docs/modules/desktop.md) |
| `apps/desktop/src-tauri/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`desktop.md`](docs/modules/desktop.md) |
| `apps/runtime-host/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`runtime-host.md`](docs/modules/runtime-host.md) |
| `crates/agent-core/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-core.md`](docs/modules/agent-core.md) |
| `crates/agent-context/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-context.md`](docs/modules/agent-context.md) |
| `crates/agent-memory/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-memory.md`](docs/modules/agent-memory.md) |
| `crates/agent-types/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-types.md`](docs/modules/agent-types.md) |
| `crates/agent-model/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-model.md`](docs/modules/agent-model.md) |
| `crates/agent-openai-compatible/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-openai-compatible.md`](docs/modules/agent-openai-compatible.md) |
| `crates/agent-sdk/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-sdk.md`](docs/modules/agent-sdk.md) |
| `crates/agent-testkit/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-testkit.md`](docs/modules/agent-testkit.md) |
| `crates/agent-tools/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-tools.md`](docs/modules/agent-tools.md) |
| `crates/agent-tools-local/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`agent-tools-local.md`](docs/modules/agent-tools-local.md) |
| `crates/assistant-runtime/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`assistant-runtime.md`](docs/modules/assistant-runtime.md) |
| `crates/assistant-protocol/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`assistant-protocol.md`](docs/modules/assistant-protocol.md) |
| `packages/assistant-protocol/**` | [`前端编程规范.md`](docs/specs/前端编程规范.md) | [`assistant-protocol.md`](docs/modules/assistant-protocol.md) |
| `tools/core-demo/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`core-demo.md`](docs/modules/core-demo.md) |
| `tools/debug-viewer/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`debug-viewer.md`](docs/modules/debug-viewer.md) |
| `tools/memory-demo/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`memory-demo.md`](docs/modules/memory-demo.md) |
| `tools/reliability-demo/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`reliability-demo.md`](docs/modules/reliability-demo.md) |
| `tools/runtime-harness/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`runtime-harness.md`](docs/modules/runtime-harness.md) |
| `tools/safety-demo/**` | [`Rust编程规范.md`](docs/specs/Rust编程规范.md) | [`safety-demo.md`](docs/modules/safety-demo.md) |

根 `AGENTS.md`、`docs/specs/` 与 `docs/modules/` 是本仓库开发约束的唯一来源。不要在源码目录重复创建相互冲突的约束文件。

## 三、架构硬约束

- 正式产品采用**桌面 UI 与 Runtime 双进程、Runtime 内部模块化**的架构。Tauri 进程只承载
  WebView、桌面平台适配和 Runtime Client；独立 Runtime Host 进程承载
  `assistant-runtime`、Agent 装配和业务权威状态。客户端与 Host 统一通过 HTTP Command、SSE
  和 Streaming Upload 通信；用户终端通过同一监听上的 WS／WSS，PTY 归 Host Supervisor。
  本机与远程共用唯一 HTTP／HTTPS 监听，默认端口 7240；非本地访问默认关闭，
  设置密码后可显式开启。本机权限同时校验真实 TCP 来源与原生凭据，所有客户端共用同一 Runtime，该 Host 是正式产品进程，不是 `tools/*`
  验证宿主，也不等同于已经实现系统 daemon 或常驻 Worker 池。
- Session 不创建会话级操作系统子进程；不同 Session 在同一个 Runtime Host 中使用 Tokio
  异步并发，同一 Session 中改变上下文的 Run 默认串行。Shell、MCP 等工具按能力需要启动的
  子进程不改变该产品进程拓扑。
- `tools/debug-viewer` 是独立开发工具，不属于产品进程；产品进程只向它建立出向连接（POST 推送调试事件），自身不监听调试端口（决策见 `docs/重要决策与变更记录.md`）。
- `tools/runtime-harness` 是开发者显式启动的版本验证宿主，不属于产品进程或正式 `assistant-runtime`，不得把其临时 Session、Run、Journal 或 CLI 语义视为产品契约。
- `tools/memory-demo` 是开发者显式启动的记忆验证宿主；其 JSON Store、RecallSource、
  Session、Journal 和 CLI 均为私有验证实现，不属于正式 Runtime 或产品协议。
- `tools/reliability-demo` 是开发者显式启动的可靠性验证宿主；其 Trace JSONL、Provider
  metadata、Replay、Timeline、宿主事件和 CLI 均为私有验证实现，不属于正式 Runtime 或
  产品协议。只有显式 record 入口可以访问真实 Provider，离线回放不得执行历史工具副作用。
- `tools/safety-demo` 是开发者显式启动的安全验证宿主；它只在 loopback 上提供无访问
  令牌的临时 HTTP 页面，并通过 Host、Origin 和 POST 来源校验降低跨站误触风险；它不
  属于产品进程、正式 `assistant-runtime`、sidecar 或 daemon，其私有 Session、Run、
  审批、审计和 HTTP DTO 不得成为产品契约。
- `tools/core-demo` 是开发者显式启动的 Core 候选版 B/S 验证宿主；它可在 loopback 上提供
  私有页面并装配全部 Agent 能力，但不属于产品进程、正式 Runtime、sidecar 或 daemon，
  其 Session、Run、Journal、Store、策略、HTTP DTO 和 CLI 不得成为产品契约。
- 关闭窗口、退出桌面客户端和停止 Runtime 是三个动作；后台任务的生命周期属于 Assistant
  Runtime，不得绑定 WebView 或 Tauri 进程生命周期。系统级自动启动、守护和托盘控制由对应
  产品版本显式实现，不能从独立进程这一事实中自动推导。
- UI 只发送用户意图和展示事件，不持有会话、Run、调度或 Agent Loop 的权威业务状态。
- `assistant-runtime` 持有会话、Run、定时任务、配置、持久化和并发调度；`agent-core` 只负责单次 Agent 执行能力。
- 不同会话可以并发；同一会话中会改变上下文的 Run 默认串行。使用 Tokio 异步任务，不为历史会话绑定操作系统线程。
- `assistant-protocol` 必须保持轻量，只承载跨层契约；不得依赖 Tauri、具体模型、数据库或 Runtime 实现。
- 执行依赖方向保持为：`desktop -> assistant-protocol <- runtime-host -> assistant-runtime -> agent-sdk / agent-core -> agent-tools -> agent-types`；
  `desktop` 不直接依赖或装配 `assistant-runtime`；Runtime Host 是传输与进程适配层，不持有
  Session/Run 的第二份权威状态。`agent-core` 与 `assistant-runtime` 可共同向下依赖 `agent-context`，
  `agent-context` 只依赖 `agent-model` 与 `agent-types`。应用协议由 `desktop` 和
  `assistant-runtime` 依赖 `assistant-protocol`。Agent Core 内部模型、对话和执行
  类型不依赖应用协议。`agent-memory` 只承载实现无关的记忆领域与能力契约，
  `agent-tools -> agent-memory` 提供普通记忆工具壳；`agent-tools-local -> agent-tools`。
  `agent-sdk` 默认向下依赖 `agent-core`、`agent-context`、`agent-model`、`agent-tools` 和
  必要的 `agent-types`。可选 `providers` feature 装配 `agent-openai-compatible`，保持与应用层独立。`core-demo`、`safety-demo`、
  `memory-demo` 与 `reliability-demo` 只作为顶层开发工具向下依赖 Agent crate 与所需 Adapter；
  所有依赖禁止反向。

## 四、Agent 工具边界

- 文件读取、列目录、内容搜索、写入、删除和局部编辑（edit）统一归入文件能力；`grep`/`rg` 的语义由 `FileSystemTool::search` 承载，`rg` 仅可作为内部实现。
- Agent Core 不直接访问 `std::fs`、`tokio::fs` 或启动 `rg`；它只能依赖工具 trait。
  无副作用的词法路径解析属于工具 resolve；具体文件状态、搜索后端与读写机制
  属于装配的文件能力实现，本版本的本地实现位于 `agent-tools-local`。Shell
  进程与环境过滤同样由 `agent-tools-local` 实现；权限、确认和审计由 Runtime
  或其他上层宿主装配。
- Shell 是独立的一等工具，不按每条系统命令枚举专用工具。结构化文件工具与 Shell 并存，不能用 Shell 取代所有文件能力。
- Shell 子进程以当前用户权限运行，可以绕过应用层文件授权。任何 UI 和文档都不得把“工作目录”表述为强沙盒。
- Shell 必须支持权限模式、完整命令展示、流式 stdout/stderr、超时、取消、输出上限和审计；敏感环境变量默认不传递给子进程。
- 启动 Shell 命令产生子进程属于工具执行实现，不等同于引入多进程应用架构。

## 五、实现与验证原则

- 先搜索现有实现和依赖关系，再新增模块、trait 或公共类型。
- 归属优先于类别：单模块私有类型就近放置；只有两个及以上模块稳定复用时才上提。
- 不为假想需求提前抽象；公共 trait 必须有明确调用方或替换边界。
- 库代码不得依赖 UI；Tauri command 保持薄，只做参数转换、调用 Runtime 和转发事件。
- 修改协议类型时必须检查所有生产者、消费者、序列化兼容和持久化影响。
- 禁止手改 `target/`、`dist/`、生成图标和其他构建产物；源图标为 `apps/desktop/app-icon.svg`。
- 验证按最小有效范围执行，最终说明已执行、未执行及原因。
- 2026-09-07 用户调整开发环境为 `~/.ez-assistant`。`npm run tauri -- dev` 默认注入该目录；
  手动启动开发 GUI／Host 时分别显式设置 `EZ_ASSISTANT_RUNTIME_HOME`／`--runtime-home`。
  自动化与隔离验收使用项目 `.runtime-test/` 下按场景新建的独立 Runtime Home（2026-09-20 用户指定），不得把测试数据或批量清理操作指向用户目录，也不复用该目录中已有测试数据。
  未经启动脚本或环境覆盖的 debug／Dev 二进制仍回退 `.ez-assistant-dev`；开发 GUI（含 Release 验证）
  继续使用 `tauri.dev.conf.json` 隔离应用偏好和 WebView 存储。数据库操作按第七节区分生产与非生产环境。

常用验证命令：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace

cd apps/desktop
npm run build
npm run tauri -- build --no-bundle
```

仅文档改动不要求构建应用，但必须检查链接、路径和文档之间是否矛盾。

## 六、开发流程与 Git

- 项目以版本为开发主线，遵循“版本目标 → Feature 设计 → 技术方案与界面交互设计指导（按需）→ 开发计划 → 分里程碑实现与验证 → Feature 验收 → 版本整体验收 → 版本归档”主流程；单个事项先归入当前版本，不机械创建独立需求流程。具体遵循 [`开发流程规范.md`](docs/specs/开发流程规范.md)。
- Feature 必须归属确定版本，是版本内可独立设计、实现和验收的能力或问题；里程碑是 Feature 内的实施步骤。简单版本可由一个 Feature 承载，版本功能设计同时承担总体方向，Feature 验收与版本验收合并。
  多 Feature 版本必须先确认唯一的版本级《总体设计》，各 Feature 只能细化而不得偏离该方向基线。每个 Feature 独立完成设计、计划、里程碑实现和验收，完成结论留在所属版本文档中；后续 Feature 不得静默改写已完成边界。所有必需 Feature 完成后仍须执行跨 Feature 版本验收，只在整体验收通过后对外发布。Git 提交不作为 Feature 完成或启动下一 Feature 的前置条件。
- 每个版本里程碑完成实现与验证后必须停止并向用户汇报；只有获得用户明确确认，才能进入下一里程碑。版本计划确认不等于后续里程碑自动获批。
- 验证仍按核心风险执行，但验证记录与验证数据不属于流程交付物；不单独创建验证报告，不把命令输出、用例数量、数据库计数或快照堆入流程文档。计划/进度只保留完成结论、用户确认、未完成项及必要风险。数据库操作安全与实际结果汇报要求保持不变。
- `docs/开发进度.md` 是按当前版本和里程碑组织的本地恢复文件与过程记录，已被 Git 忽略；版本归档时随版本移入归档目录一并提交；共享事实写入功能设计、开发计划、版本台账、归档或重要决策记录。
- 不主动执行 `git commit` 或 `git push`。用户明确要求提交准备时，只检查改动、暂存指定文件并草拟 commit message。
- 保留用户已有改动；不要重置、覆盖或顺手清理与当前任务无关的工作树内容。
- 客户端打包优先委派给较轻量模型的子任务，执行已有构建、签名、公证和产物校验流程；主任务负责确定源码快照、版本与发布范围，处理异常并核验最终结果。不同平台在构建环境互不干扰时可并行，共享构建目录或可执行文件的构建与运行验证必须串行。此委派偏好不额外授权发布、上传或数据库操作，仍沿用本次任务已有授权。
- 本地测试包只执行必要的构建与签名，不额外做安装包完整性检查、挂载比对等完整验证；用户明确要求发版时再执行完整发布验证流程（2026-10-14 用户要求）。
- 开源边界：真实企业部署、个人目录、远程连接和账号信息只保存在根 `.local/` 的私有资料中，
  不写入公开设计、归档、脚本或锁文件。环境专用部署脚本放 `.local/deploy/`；公开构建工具只保留
  通用逻辑与显式参数。凭据优先保存在仓库外；工具要求的本地 `.env` 等沿用原位置并忽略，
  配置示例必须使用虚拟值。隔离测试数据继续归 `.runtime-test/`，不与私有运维资料混放。
- 提交前检查暂存区的文档、配置、锁文件和截图，不提交原始用户数据、运行记录、数据库或私钥。
  版本归档进度须先移出私有环境细节，保留技术结果、用户确认和必要限制。

## 七、数据库操作安全

- 2026-09-10 用户持续授权已核实的非生产数据库操作无需逐次确认；2026-09-27 进一步明确：项目 `.runtime-test/` 中新建、无用户数据的一次性隔离库发生测试错误时，核对影响后可自行修正并继续，不必等待再次确认。不能仅凭库名或目录名推断环境；生产库和来源不明、与用户共享的库不适用这一放宽。
- 写入前核对实际连接的主机、端口、数据库名、涉及表及预期影响，并确认应用或接口实际读取的表。对于同一个已核实的隔离测试场景，首次核对后无需每条测试语句重复列举；切换目标或发现环境不符时重新核对。
- 生产库的删除、清空、覆盖、恢复、迁移或批量更新前必须取得明确确认；确认前只做只读检查和方案。共享开发库中涉及已有用户数据的破坏性操作也须先确认目标与恢复方式。一次性隔离库的建库、迁移、测试数据写入、清理与重建可自主执行。
- 对生产库或包含需保留数据的非生产库，破坏性操作前建立独立备份，验证文件可读、关键表精确数量和恢复可行性。新建且可由迁移与测试夹具重建的一次性隔离库无需每次重建前备份；若测试需要保留失败现场，可自行备份。
- 优先用事务保护批量写入。无法完整回滚的生产或共享数据操作，执行前说明不可回滚步骤与恢复方案；一次性隔离测试按需使用事务或重建库恢复。
- 生产库、来源不明或共享数据的操作若报错、影响行数异常或验证不符，立即停止后续写入，报告并重新确认。一次性隔离库遇到此类情况，先停下当前步骤，检查实际影响和目标，修正原因后可继续测试；不要盲目重复执行同一失败命令或扩大到其他库。
- 操作后按影响范围核对目标表数量和关键字段，适用时调用实际接口验证；区分数据库、文件、缓存和接口展示状态。汇报实际目标、影响、备份情况及验证结论，不把未检查的数据宣称完成。
