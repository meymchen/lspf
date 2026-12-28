---
title: 驱动语言服务器
description: 用 Rust 编写 LSP 客户端，启动服务器、接收诊断、请求悬停并检查退出状态。
---

写一个 Rust 客户端，把[服务端教程](server)中的程序作为 stdio 子进程启动，打开文档、检查诊断、请求悬停、执行命令，最后关闭服务器。

需要 Rust 1.98 或更高版本。请先构建教程服务器。完成第 1 步后，可以直接运行[第 6 步的完整程序](#6-完整程序)，也可以先阅读第 2 至 5 步了解原理。

## 1. 创建客户端项目

在 `lspf-tutorial-server` 的**上一级目录**执行以下命令，让两个项目位于同一层级：

```bash
cargo new lspf-tutorial-client
cd lspf-tutorial-client
```

用下面的配置替换 `Cargo.toml`。lspf 默认支持管理 stdio 子进程。程序直接使用 Tokio 启动进程、传递诊断和设置超时，因此还需显式添加 Tokio。

<!-- @include: ../../en/tutorials/client.md#manifest -->

## 2. 注册诊断处理器

服务器也能主动向客户端发送请求和通知。教程服务器在打开文档后就会发布诊断，所以要在建立连接前注册处理器，把收到的诊断放入通道：

<!-- @include: ../../en/tutorials/client.md#register -->

`ClientContext` 提供协议状态和 `ServerHandle`。编辑器缓冲区、界面、文件访问和重启策略仍由你的应用管理。

## 3. 启动子进程

把服务器可执行文件的路径 `server_program` 交给上一步的 `client`。`spawn` 会配置管道，完成 `initialize` 和 `initialized` 握手并开始接收消息，等服务器就绪后才返回。

<!-- @include: ../../en/tutorials/client.md#launch -->

`ChildConnection` 管理协议驱动、进程和标准错误流。让负责关闭进程的任务持有 `child`，其他任务可以克隆 `server` 来发送消息。

## 4. 发送通知和请求

`notify` 和 `request` 的类型参数决定协议方法及相关数据类型。通知成功只表示已进入发送队列，请求则会等待 ID 匹配的响应。

1. 用 `DidOpenTextDocument` 打开版本为 1 的文档，第二行故意写得超过 40 个字符。
2. 最多等待 5 秒，检查收到的诊断是否对应同一 URI 和版本。
3. 用 `HoverRequest` 查询第一行第一个字符，再用 `ExecuteCommand` 调用 `tutorial.countWords`。两者统计的都是整份文档。

## 5. 关闭并检查进程

`child.shutdown()` 依次发送 `shutdown` 和 `exit`，等待协议结束并回收进程，返回 `Outcome`、操作系统退出状态和最多 64 KiB 的标准错误内容。预计服务器自行退出时改用 `child.wait()`。

即使缓冲区已满，客户端也会继续读取标准错误，防止子进程阻塞。用 `stderr_truncated()` 检查日志是否被截断。

## 6. 完整程序

用下面的代码替换 `src/main.rs`。程序接收一个参数，即服务器可执行文件的路径。

<!-- @include: ../../en/tutorials/client.md#program -->

在 `lspf-tutorial-client` 目录中运行（Windows 请在服务器路径末尾加上 `.exe`）：

<!-- @include: ../../en/tutorials/client.md#run -->

客户端会检查一条诊断、悬停文本 `11 words`、命令返回值 `11` 和正常退出。**退出码为 0 表示验证通过**。Cargo 可能打印构建信息，客户端不会额外打印成功提示。设置 `RUST_LOG=lspf=trace` 可以查看子进程输出的协议事件。

## 下一步

- [客户端接入](../guides/client-adoption)进一步介绍自定义传输、反向请求、截止时间、提前退出和连接所有权。
- [协议测试](../guides/testing)使用内存中的模拟对端替换子进程。
- [错误与取消](../guides/errors-and-cancellation)说明端点错误类型和取消路径。
- [资源与可观测性策略](../guides/operations)介绍预算与遥测；[部署与故障排查](../guides/deployment-and-troubleshooting)介绍进程拓扑、关闭与故障诊断。
