---
title: Language tooling for IDEs and agents
description: Build language servers and typed LSP clients in Rust with lspf.
layout: home
headline: Language tooling
accent: IDEs & agents
intro: lspf is a Rust framework for building language servers and clients. Write the language features you need, and let lspf handle the protocol.
start: Get started
pathsTitle: Explore the docs
paths:
  - title: Build a server
    link: tutorials/server
    detail: Show word counts on hover and flag long lines as you type.
  - title: Build a client
    link: tutorials/client
    detail: Launch a server, open a document, and request hover from Rust.
  - title: Browse examples
    link: examples
    detail: Run small servers for rename, diagnostics, code actions, and more.
---

## From a handler to an editor

Register a typed handler once. lspf advertises the capability to the editor,
keeps documents in sync, and routes requests to your code.

```rust
let server = Server::builder(())
    .feature(lspf::features::hover(), hover)
    .build()
    .expect("valid hover registration");

let outcome = lspf::stdio(server).serve().await?;
```

[Follow a request](./concepts) · [Register features](./guides/features-and-workspace) · [Choose a transport](./guides/transports)

## Built with lspf

[lspf-analysis](./built-with-lspf) brings code health diagnostics and hover details to VS Code.
Its Rust server uses lspf to keep documents in sync with the editor.

[Try the VS Code pre-release](https://marketplace.visualstudio.com/items?itemName=meymchen.lspf-analysis) · [View source](https://github.com/meymchen/lspf-analysis)
