---
title: 构建语言服务器
description: 用 Rust 实现悬停、行宽诊断和字数统计命令，在终端或编辑器里验证结果。
---

这个 stdio 服务器会在悬停时显示单词数，对超过 40 个字符的行发出警告，并提供 `tutorial.countWords` 命令。你需要 Rust 1.98 或更高版本。即使没有编辑器，也能在终端完成验证。

完成第 1 步后，可以直接运行[第 7 步的完整程序](#7-完整程序)，也可以先阅读第 2 至 6 步了解原理。

## 1. 创建项目

```bash
cargo new lspf-tutorial-server
cd lspf-tutorial-server
```

用下面的配置替换 `Cargo.toml`。lspf 默认启用 stdio，程序还直接用到了 Tokio 和两个日志库。

<!-- @include: ../../en/tutorials/server.md#manifest -->

## 2. 定义应用状态

lspf 通过 `ServerContext` 提供已同步的文档、工作区和客户端连接。应用只需保存自己的配置，这里是行宽上限：

```rust
struct State {
    max_line_width: usize,
}
```

处理器通过 `Arc<State>` 共享配置。需要修改共享状态时，可以在结构体中使用锁或并发映射。不要把只属于当前连接的 `ServerContext`、`DocumentsView` 或 `ClientHandle` 放进全局状态。

## 3. 响应悬停请求

`lspf::features::hover()` 同时确定协议方法、处理器的参数与返回类型，以及初始化时声明的 `hoverProvider` 能力。处理器按 URI 读取已同步的文档，用空白字符分隔单词：

<!-- @include: ../../en/tutorials/server.md#hover -->

找不到文档时，`Ok(None)` 表示请求成功但没有提示。只有需要让编辑器收到错误响应时才返回 `LspError`。

## 4. 响应文档变更

收到 `textDocument/didOpen` 或 `textDocument/didChange` 时，框架先更新文档，再调用你的处理器。两个处理器可以复用同一个诊断函数。

判断是否超长时，示例用 `chars().count()` 统计 Unicode 标量值。标记诊断范围时，列号要按协商的编码计算：UTF-8 数字节，UTF-16 数代码单元，UTF-32 数 Unicode 标量值。

<!-- @include: ../../en/tutorials/server.md#diagnostics -->

诊断携带实际读取的文档版本。当前没有超长行时，空列表会清除之前的警告。`ctx.publish_diagnostics(…)` 是 `ctx.client().notify::<PublishDiagnostics>(…)` 的简写。更多用法见[调用编辑器](../guides/outgoing-client)。

## 5. 注册统计命令

`.command("tutorial.countWords", count_words)` 将命令名加入 `executeCommandProvider.commands`。收到 `workspace/executeCommand` 时，框架把整个 `arguments` 数组解码为 `Vec<String>`，这里取第一个字符串作为文档 URI。

<!-- @include: ../../en/tutorials/server.md#command -->

缺少参数或 URI 无效时返回 `invalid_params`；文档未打开时返回 `invalid_request`。两者都会产生 JSON-RPC 错误响应，不会关闭连接。详见[错误与取消](../guides/errors-and-cancellation)。

## 6. 构建并启动服务器

`build()` 在连接建立前检查注册项。方法重复、命令名为空或能力冲突都会产生 `BuildError`。使用 stdio 时还要注意两点：

- 标准输出只传输 LSP 消息。用 `println!` 输出日志会破坏协议，请把日志写入标准错误。
- `serve()` 成功时返回 `Outcome`。框架不会自行终止进程，示例用 `outcome.code()` 决定退出码。

## 7. 完整程序

用下面的代码替换 `src/main.rs`，不用再拼接前面的片段。仓库的 `ci/check-tutorials.sh` 会编译这份程序，并用教程客户端连接它。

<!-- @include: ../../en/tutorials/server.md#program -->

## 8. 在终端验证

在 `lspf-tutorial-server` 目录中运行：

```bash
cargo build
```

不需要手动启动服务器。回到上一级目录，按照[客户端教程](client)创建同级项目。最后一条命令会启动服务器，客户端收到各项结果后才发出 `shutdown`。

客户端会检查初始化、一条超长行诊断、悬停文本 `11 words`、命令结果 `11` 和退出状态。初始化响应里的 `hoverProvider` 和 `executeCommandProvider` 来自注册项。设置 `RUST_LOG=lspf=trace` 可以在标准错误中查看协议事件。

## 9. 连接编辑器

回到 `lspf-tutorial-server`，运行 `cargo install --path .`，确认 Cargo 的可执行文件目录已加入 `PATH`。把编辑器中纯文本文件的 LSP 启动命令设为 `lspf-tutorial-server`，输入超过 40 个字符的一行，检查警告是否出现。

要连同 Rust 服务器一起发布编辑器扩展，可以把处理器移到以下模板生成的项目里。模板的 README 包含改名、构建和调试说明。

- [VS Code 扩展模板](https://github.com/meymchen/lspf-vscode-extension-template)：用 TypeScript 编写扩展并打包服务器。
- [IntelliJ 平台插件模板](https://github.com/meymchen/lspf-intellij-platform-plugin-template)：需要 JetBrains IDE 2026.2 或更高版本。

## 下一步

- [功能注册](../guides/features-and-workspace)介绍更多功能描述符；[工作区状态](../guides/workspace-state)介绍文档、笔记本和文件提供器。
- [协议测试](../guides/testing)介绍如何在进程内测试服务器，无需拉起子进程。
- [错误与取消](../guides/errors-and-cancellation)介绍错误响应、取消令牌和阻塞工作。
- [资源与可观测性策略](../guides/operations)介绍预算与遥测；[部署与故障排查](../guides/deployment-and-troubleshooting)介绍关闭策略和进程拓扑。
