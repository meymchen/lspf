---
title: 为 IDE 和 Agent 构建语言工具
description: 使用 lspf 在 Rust 中编写语言服务器和类型安全的 LSP 客户端。
layout: home
headline: 用 Rust 构建
accent: 语言工具
intro: lspf 是一个用于构建语言服务器和客户端的 Rust 框架。你为 IDE 和 Agent 编写补全、悬停和诊断逻辑，lspf 负责协议通信和文档同步。
start: 快速开始
pathsTitle: 探索文档
paths:
  - title: 构建语言服务器
    link: tutorials/server
    detail: 悬停时显示单词数，编辑时标记超出长度限制的行。
  - title: 编写客户端
    link: tutorials/client
    detail: 用 Rust 启动服务器，打开文档，接收诊断并请求悬停信息。
  - title: 浏览示例
    link: examples
    detail: 运行小型示例服务器，了解重命名、诊断和代码操作等功能。
---

## 从处理器到编辑器

只需注册一次处理器，lspf 就会向编辑器声明相应能力，同步文档，并把请求交给你的代码。

```rust
let server = Server::builder(())
    .feature(lspf::features::hover(), hover)
    .build()
    .expect("valid hover registration");

let outcome = lspf::stdio(server).serve().await?;
```

[跟踪请求](./concepts) · [注册功能](./guides/features-and-workspace) · [选择传输层](./guides/transports)

## 应用案例

[lspf-analysis](./built-with-lspf) 在 VS Code 中提供代码健康诊断和悬停详情。它的 Rust 服务器通过 lspf 与编辑器同步文档。

[体验 VS Code 预发布版](https://marketplace.visualstudio.com/items?itemName=meymchen.lspf-analysis) · [查看源码](https://github.com/meymchen/lspf-analysis)
