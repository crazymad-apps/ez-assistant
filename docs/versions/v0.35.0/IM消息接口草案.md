# 内置 IM、飞书与钉钉的单聊消息接口

2026-11-26 讨论稿，供 v0.35.0 的 F01、F03 共用。内置 IM 的有序内容、原生图片、文件交付及历史读取已在 v0.34.0 F02 的 M5 实现并验证，待用户确认。下文以该接口为基础，设计飞书与钉钉的路由、格式转换和外部投递回执。[内置 IM 发布契约](../../versions/v0.34.0/features/F02-工作会话与助理协作/技术方案.md#54-内置-im-发布) · [版本方向与可见范围](总体设计.md#七发布目的地与可见范围)

## 一、助理如何发布

沿用 `publish_message`。一次调用发布一条内置 IM 消息，获得一个本地 `message_id`。建议用有序的 `parts` 表达内容。现有的正文加文件数组能表达“文字在前、附件在后”，但无法表达“在两段文字之间显示一张图”。[当前发布工具](../../../crates/assistant-runtime/src/runtime/assistant_chat/publish.rs) · [当前 IM 协议](../../../crates/assistant-protocol/src/assistant.rs)

| 参数 | 含义 |
| --- | --- |
| `parts` | 必填，至少一项。文本为 `{"type":"text","text":"…"}`，内联图片为 `{"type":"image","path":"…"}`，交付文件为 `{"type":"file","path":"…"}`。一张图可单独发送。文本按纯文本处理。 |
| `reply_to_message_id` | 可选。本地 IM 消息 ID，表示用户可见的引用。引用绑定到具体消息，同名文件仍可区分。 |
| `source_message_id` | 可选。从这条来信找回复目的地，适用于稍后交付且无需显示引用。 |
| `target` | 可选。主控可选 `builtin` 或 Runtime 提供给它的主人渠道绑定标识。接待会话的目标由 Runtime 固定为该联系人。 |

例子中助理把趋势图直接展示给主人，同时交付可下载的明细。

```json
{
  "parts": [
    {"type": "text", "text": "本月有两次明显涨价，集中在第二周。"},
    {"type": "image", "path": "报价趋势.png"},
    {"type": "file", "path": "报价明细.xlsx"}
  ],
  "reply_to_message_id": "im_quote_request"
}
```

仅发原图用 `[{"type":"image","path":"报价趋势.png"}]`，按文件交付同一张图则用 `[{"type":"file","path":"报价趋势.png"}]`。图片与文件共用已有的会话附件解析、文件读取授权、IM 文件登记和 Blob 存储。路径只在助理工具入口解析，投递时读取发布时固定的内容。图片展示要求内容可解码为支持的图片格式。

目的地优先级为显式 `target`、`source_message_id` 对应的私聊、引用消息所在的私聊、主人最近一次主动私聊的来源。确定目的地后与消息一起保存。重试沿用同一绑定和收件人，绑定已撤销则返回目标不可用。接待会话只访问本联系人可见的内容，转发主控成果沿用发送前确认。

## 二、内置 IM 怎样收发和展示

| 入口 | 内容与身份 |
| --- | --- |
| Desktop／Host Web 发信 | 沿用上传接口和 `send_assistant_message`。客户端传 `assistant_id`、`idempotency_key`、`parts` 和可选引用。图片和文件使用上传返回的 `file_id` 替代工具参数中的 `path`。选择“发送图片”或粘贴截图产生 `image`，选择“作为文件发送”产生 `file`。 |
| 读历史、重连、静默同步 | `get_assistant_chat` 返回原消息 ID、顺序、来源、实际去向及有序内容。媒体项引用现有 IM 文件 ID，复用名称、大小和媒体类型。正文、图片和文件按顺序绘制。图片显示缩略图，点开看大图；文件显示文件名、大小和下载入口。 |
| 外部私聊来信 | Host 从飞书长连接或钉钉 Stream 取得可信的连接、会话、发件账号、平台消息 ID 和可用的引用。图片与文件经平台鉴权下载并登记为本地 IM 资源，富文本按原顺序转换。Runtime 按绑定识别主人或联系人，再交给对应会话。 |

一条外部来信以“渠道绑定、平台会话、平台消息 ID”去重，可靠接纳后只触发一次会话输入。某个媒体暂时取不到时，保留已收到的文字、顺序及该位置的“图片／文件未取得”标记；没有可读文件的项不传给模型作为附件。后续补取成功更新原位置。主人外部私聊在内置 IM 中静默留档，联系人聊天仅在自己的接待会话可见。[现有上传、接纳与查询入口](../../../crates/assistant-runtime/src/runtime/assistant_chat/mod.rs)

旧聊天的读取和 PNG 附件的展示沿用 [F02 的历史投影](../../versions/v0.34.0/features/F02-工作会话与助理协作/技术方案.md#54-内置-im-发布)。v0.35.0 启动时按实际发布的内置协议核对渠道扩展的升级影响。

## 三、Host 如何适配平台

Runtime 持有逻辑消息、可见范围与投递结果。沿用现有渠道分发边界，增加 IM 投递操作，输入为冻结的目标、本地消息 ID、有序内容和可用的引用映射，输出为实际发送片段的结果。普通 Run 的最终正文仍遵循原有输出规则；只有显式 IM 发布进入这里。平台上传标识、下载码、鉴权和 API 请求体由 Host 适配器处理。[现有渠道端口](../../../crates/assistant-runtime/src/channel.rs)

| 调用方向 | 建议的内部接口及返回值 |
| --- | --- |
| Host → Runtime | `accept_im(connection, conversation, sender, remote_message_id, parts, remote_reply?) → message_id`。身份和资源来自已验证连接。相同来信重推返回首次接纳的本地 ID。 |
| Runtime → Host | `dispatch_im(target, message_id, fragment_index, parts, remote_reply?) → receipt`。一次只提交一个已固定的片段。`receipt` 包含平台接纳、明确失败或结果未知，有平台回执时附上原值。 |

| 内容 | 内置 IM | 飞书应用机器人 | 钉钉企业机器人单聊 |
| --- | --- | --- | --- |
| 一段文本 | 纯文本 | `text` | `sampleText` |
| 单张图片 | 图片气泡 | 上传图片取得 `image_key`，发送 `image` | 用 `sampleImageMsg`，参数为 `photoURL` |
| 多图或图文穿插 | 按序展示 | `post`，每张图片占一段 `img` | `sampleMarkdown`，转义普通文字并插入平台可读的图片引用；组合无法表达时按序发原生文本和图片 |
| 文件 | 文件卡片 | 上传文件取得 `file_key`，发送 `file` | `sampleFile` 使用 `mediaId`、`fileName` 和 `fileType`，按该模板允许的文件类型发送 |
| 引用 | 引用条关联本地 ID | 同一目标聊天有平台消息 ID 时调用原生回复 | 单聊原生引用能力待实测。同一外部聊天中双方已见的消息，可显示简短引用摘要；跨渠道或没有可见原文时仅投递新内容，回执注明引用未呈现 |

钉钉文件模板列出的格式为 XLSX、PDF、ZIP、RAR、DOC、DOCX。要求“将 PNG 作为文件发到钉钉”时，应返回该文件片段不受支持。要求“展示 PNG”则走图片模板。钉钉文档给出了 Markdown 使用平台媒体 ID 的方式；单图模板的 `photoURL` 能否直接使用同一上传标识，须用企业机器人单聊验证。适配器只使用当前机器人有权发送、接收方可读取的平台资源，本机路径和 Host 私有下载地址留在本机。[钉钉发送模板](https://open.dingtalk.com/document/orgapp/types-of-messages-sent-by-robots) · [钉钉应用机器人能力](https://open-dingtalk.github.io/developerpedia/docs/learn/bot/overview/)

> 2026-12-01 F01 M0 实测更正：钉钉文件模板实际不限扩展名，单图模板的 `photoURL` 可直接使用媒体上传返回的 `media_id`，单个文件上限约 20MB，发信没有原生引用。钉钉部分以 [F01 功能设计第二节](features/F01-钉钉接入与主人跨渠道私聊/功能设计.md#二钉钉平台事实已核对)为准。

飞书来信用平台消息 ID 与资源 key 获取图片或文件。钉钉来信的独立图片类型为 `picture`，混合内容为 `richText`，媒体下载码只供适配器换取内容。两者均在导入时保留平台表达的图片或文件类型。[飞书消息与资源接口](https://open.feishu.cn/document/uAjLw4CM/ukTMukTMukTM/reference/im-v1) · [飞书发送消息内容](https://open.feishu.cn/document/server-docs/im-v1/message-content-description/create_json?lang=zh-CN) · [钉钉接收消息](https://open.dingtalk.com/document/orgapp/receive-message)

## 四、一条发布的回执

上例在内置 IM 有一个消息 ID。飞书可以投递一条图文和一条表格，钉钉按相同顺序投递可用的模板。Runtime 根据适配器声明的能力，将连续可合并的图文组成一个片段，每个文件独立成段。首次投递前固定分段、各段覆盖的内容位置和目标，回执按本地消息 ID 与片段序号关联。外部用户引用其中一段时，映射回原消息并保留所指位置。从内置 IM 引用整条时，优先定位目标聊天内首个有原生引用标识的已接纳片段。外部拆分只展示一次原引用。引用涉及不同受众时拒绝该引用；同一主人切换渠道时，原渠道私聊中的正文和图片也不会自动带到新渠道。

工具结果建议返回 `message_id` 和 `delivery`。如果将上例的第三项换成要求按文件交付的 PNG，投递到钉钉时工具可返回 `{"message_id":"im_quote_result","delivery":"partial","issues":[{"part_index":2,"code":"unsupported_file_type"}]}`，其中位置从零计数。内置 IM 落盘即完成本地发布，外部结果以平台接纳为准。钉钉返回的 `processQueryKey` 是渠道回执，是否可用于原生引用须按引用接口另行核实。[钉钉单聊发送回执](https://open.dingtalk.com/document/orgapp/chatbots-send-one-on-one-chat-messages-in-batches)

| 情况 | 对该条消息的处理 |
| --- | --- |
| 已在本地接纳，尚未尝试外发 | 返回 `pending`。同一工具交换重放沿用原消息 ID、目标和分段。 |
| 目标已接纳全部片段 | 返回 `accepted`。内置副本只更新实际去向和结果。 |
| 明确拒绝或部分成功 | 全部失败为 `failed`，部分成功为 `partial`。记录受影响位置、原因与一条可定位的日志；其余独立片段及后续消息继续。重试只处理明确失败且可重试的片段。 |
| 可能已经发出，平台结果未知 | 调用平台前先记录该片段已开始尝试。响应丢失，或重启时发现尝试没有结果，均把该段标为 `unknown`。整条回执提示 `unknown` 并保留其他段的结果。可用平台回执时先核实，避免重新发出可能已送达的图片或文件。 |

入站去重沿用原消息身份，出站重放沿用现有工具交换回执。原 `owner_status` 仍表达主人的来信是否被主控处理。外发的 `delivery` 独立记录，单条失败只影响该次交付。[现有发布回执](../../../crates/assistant-runtime/src/storage/assistant.rs)

## 五、验收样例

1. 同一个 PNG 分别作为图片和文件发送，重开内置 IM 后仍分别展示大图入口和文件卡片。升级前发出的 PNG 附件仍可按原方式下载。
2. 将“说明、趋势图、明细.xlsx”发往飞书和钉钉私聊。在两端核对次序、图片可见、文件可下载。内置 IM 各留一条静默记录，外部回复表格时能定位该次交付。
3. 向钉钉发布“图片、按文件交付的 PNG、PDF”。在文件模板限制下，图片和 PDF 成功，PNG 文件有明确失败原因。模拟图片已被平台接纳而响应丢失，重启后不会重复发图。
4. 主人在飞书发图后又在内置 IM 发言，助理用原消息 ID 回复时仍回到飞书。重复来信只入队一次。接待会话引用其他联系人的图片时拒绝该引用，不向对方透露图片或摘要。

当前核对依据为仓库代码与官方文档。真实机器人的图片资源可见性、钉钉单聊原生引用和断线回执，在渠道接入时按上述场景验证。
