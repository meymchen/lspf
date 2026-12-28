---
title: Getting started
description: Install lspf and run your first typed stdio language server.
---

Build a language server that shows **Hello from lspf** when you hover over text
in your editor. The editor starts the server and talks to it over standard input
and output (stdio).

## 1. Create a Rust project

Use Rust 1.98 or newer. Check with `rustc --version`, then run:

<!-- #region install -->
```bash
cargo new my-language-server
cd my-language-server
cargo add lspf
cargo add tokio --features macros,rt-multi-thread
```
<!-- #endregion -->

The default features include stdio. Tokio runs the async `main` function.

## 2. Add a hover handler

Replace the contents of `src/main.rs` with this program:

<!-- #region program -->
```rust,no_run
use std::sync::Arc;

use lspf::types::{
    Hover, HoverContents, HoverParams, MarkupContent, MarkupKind,
};
use lspf::{CancellationToken, LspError, Server, ServerContext};

async fn hover(
    _state: Arc<()>,
    _ctx: ServerContext,
    _params: HoverParams,
    _cancellation: CancellationToken,
) -> Result<Option<Hover>, LspError> {
    Ok(Some(Hover {
        contents: HoverContents::MarkupContent(MarkupContent {
            kind: MarkupKind::PlainText,
            value: "Hello from lspf".into(),
        }),
        range: None,
    }))
}

#[tokio::main]
async fn main() -> lspf::Result<()> {
    let server = Server::builder(())
        .feature(lspf::features::hover(), hover)
        .build()
        .expect("valid hover registration");

    let outcome = lspf::stdio(server).serve().await?;
    std::process::exit(outcome.code());
}
```
<!-- #endregion -->

The `hover()` descriptor binds `textDocument/hover` to the handler's input and
output types. It also tells the editor that the server supports hover. You don't
need to maintain a separate list of capabilities.

## 3. Try it in your editor

Run `cargo build` in `my-language-server`. Set your editor's LSP command for
plain text to the absolute path of `target/debug/my-language-server` (add `.exe`
on Windows). Open a `.txt` file and invoke **Hover** over a word.

For example, in Neovim 0.11+, run `nvim --clean hello.txt` from the project
directory. Type a word, press Escape, then run:

<!-- #region neovim -->
```vim
:lua vim.lsp.start({ name = 'hello', cmd = { vim.fn.exepath('./target/debug/my-language-server') }, root_dir = vim.fn.getcwd() })
:lua vim.lsp.buf.hover()
```
<!-- #endregion -->

You should see **Hello from lspf**. If you start the binary directly, it waits
silently for LSP messages. Keep stdout exclusively for those messages and send
logs to stderr.

## Next steps

- Follow [Build a language server](tutorials/server) for a complete server with
  document synchronization, diagnostics, and a command.
- Read [Core concepts](concepts) for lspf's ownership model.
- Ship it as an editor extension by starting from
  [`lspf-vscode-extension-template`](https://github.com/meymchen/lspf-vscode-extension-template)
  or
  [`lspf-intellij-platform-plugin-template`](https://github.com/meymchen/lspf-intellij-platform-plugin-template)
  (JetBrains IDE 2026.2 or later). Both generate a Rust server next to an
  extension that bundles it; their READMEs cover renaming and the build and
  debug commands.
- Browse the complete, versioned API on [docs.rs](https://docs.rs/lspf).
