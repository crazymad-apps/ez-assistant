# agent-sdk Go 绑定

Go 通过 cgo 在进程内使用 Rust 的 Agent 执行循环。模块路径为 `github.com/crazymad-apps/ez-assistant/bindings/go`，包名为 `agentsdk`。

## 构建与加载

在 ez-assistant 根目录执行 `cargo build --locked --release -p ez-agent-c`。将 `target/release/` 中的 `libez_agent.dylib`（macOS）、`libez_agent.so`（Linux）或 `ez_agent.dll`（Windows）随 Go 可执行文件同目录部署。Go 模块与原生库使用相同源码版本、操作系统和架构。也可以用 `EZ_AGENT_SDK_LIB` 指定库路径，或在启动时显式调用 `agentsdk.Load(path)`。

以源码联调时，在消费项目的 go.mod 中添加以下依赖，并按实际目录调整相对路径。

```go
require github.com/crazymad-apps/ez-assistant/bindings/go v0.0.0
replace github.com/crazymad-apps/ez-assistant/bindings/go => ../ez-assistant/bindings/go
```

## 单轮执行

`Run` 接收以 system 开头、以当前 user 消息结尾的历史。传入 `Connection` 后，Rust SDK 按显式的协议与服务商选择方言，发送请求并解析流。宿主通过 `Text` 接收正文增量。已有自定义模型可以继续传 `Complete` 回调。`Execute` 收到已匹配的工具调用和同批调用，返回 JSON 工具结果；返回 Go error 表示中止本轮。`AfterTools` 可缩小下一步的工具集合，或用 `NextStep{Finish: true}` 在整批结算后结束。默认继续使用本轮工具。`MaxSteps` 和 `MaxToolCalls` 的零值表示不限。

```go
connection := agentsdk.ModelConfig{
    Protocol: agentsdk.ChatCompletions, Provider: "dashscope_api",
    BaseURL: baseURL, Model: modelName, APIKey: apiKey, Reasoning: true,
}
produced, err := agentsdk.Run(ctx, agentsdk.Request{
    Connection: &connection, Messages: history, Tools: tools, MaxSteps: 4,
}, agentsdk.Callbacks{
    Text:     emitText,
    Execute:  executeTool,
})
if err != nil {
    return err
}
history = append(history, produced...)
```

成功时只返回本轮新增的 assistant 和 tool 消息。工具结果按模型发出的调用顺序排列，原始参数字符串及 reasoning 可用于下一次请求。回调应响应传入的 context；取消或失败时宿主放弃本轮历史，已执行的工具副作用由宿主管理。

只需一次模型调用时，可用 `connection.Complete(ctx, history, tools, emitText)`。协议支持 `agentsdk.ChatCompletions` 和 `agentsdk.Responses`。完整保存返回的 Message，包括供 Rust 回放的 SDKState。

原生模型可选 `Callbacks.Activity`，单次调用可用 `CompleteWithObserver`。回调发送等待模型或思考（thinking）、组织正文（writing）和发起工具请求（tool_call，含工具名）。连续的思考增量合并为一个阶段。
