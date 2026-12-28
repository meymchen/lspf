---
title: 快速开始
description: 用 Rust 写一个语言服务器，在编辑器中看到第一条悬停提示。
---

写一个语言服务器，让编辑器在鼠标悬停时显示 **Hello from lspf**。编辑器负责启动服务器，双方通过标准输入和输出（stdio）交换消息。

## 1. 创建 Rust 项目

运行 `rustc --version`，确认 Rust 版本为 1.98 或更高。然后执行：

<!-- @include: ../en/getting-started.md#install -->

lspf 默认启用 stdio。Tokio 负责运行异步的 `main` 函数。

## 2. 添加悬停处理器

用下面的完整程序替换 `src/main.rs` 的内容：

<!-- @include: ../en/getting-started.md#program -->

`hover()` 描述符把 `textDocument/hover` 和处理器的输入、输出类型绑定在一起。注册后，lspf 会在初始化时告诉编辑器服务器支持悬停，无需手写能力列表。

## 3. 在编辑器中验证

在 `my-language-server` 目录运行 `cargo build`。把编辑器中纯文本文件的 LSP 启动命令设为 `target/debug/my-language-server` 的绝对路径（Windows 需要加 `.exe`），打开一个 `.txt` 文件，对任意单词执行**悬停**操作。

以 Neovim 0.11 及以上版本为例，在项目目录运行 `nvim --clean hello.txt`，输入一个单词，按 Esc，再依次执行：

<!-- @include: ../en/getting-started.md#neovim -->

你应该能看到 **Hello from lspf**。如果直接在终端启动服务器，它会安静地等待 LSP 消息。标准输出只用于协议通信，日志请写到标准错误。

## 下一步

- 按照[服务端教程](tutorials/server)读取文档、发布诊断并注册命令。
- 阅读[核心概念](concepts)，了解框架和应用各自管理哪些状态。
- 用 [VS Code 模板](https://github.com/meymchen/lspf-vscode-extension-template)或 [IntelliJ 平台模板](https://github.com/meymchen/lspf-intellij-platform-plugin-template)（需要 JetBrains IDE 2026.2 或更高版本）把服务器打包进扩展。各自的 README 都说明了如何改名、构建和调试。
- 在 [docs.rs](https://docs.rs/lspf) 查看对应版本的 API。
