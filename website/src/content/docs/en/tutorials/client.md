---
title: Drive a language server
description: Build a native LSP client that launches and controls a server over stdio.
---

This tutorial builds a native LSP client for the server from the
[Server tutorial](server). The client launches that server as a supervised
stdio child, receives diagnostics, sends typed notifications and requests, and
shuts the process down cleanly.

Use Rust 1.98 or newer. Build the tutorial server first. After step 1 you can
jump to the [complete client](#6-the-complete-program) or read steps 2–5
to see how it works.

## 1. Create the crate

Start in the **parent** of `lspf-tutorial-server`, so both projects sit side by side:

```console
cargo new lspf-tutorial-client
cd lspf-tutorial-client
```

Replace `Cargo.toml` with this manifest:

<!-- #region manifest -->
<!-- lspf:tutorial-manifest -->
```toml
[package]
name = "lspf-tutorial-client"
version = "0.1.0"
edition = "2024"

[dependencies]
lspf = "1.0.0"
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread", "process", "sync", "time"] }
```
<!-- #endregion -->

The default lspf features include stdio child supervision. Tokio is still a
direct dependency because the program names `tokio::process` and
`tokio::sync` itself.

## 2. Register reverse traffic before connecting

An LSP server can send requests and notifications back to its client. Register
those handlers on `Client::builder` before the connection starts. The tutorial
server publishes diagnostics after `textDocument/didOpen`, so the client
captures that notification in a channel owned by the application:

<!-- #region register -->
```rust,no_run
# use lspf::types::ClientCapabilities;
# use lspf::types::notification::PublishDiagnostics;
# use lspf::Client;
let (diagnostics_tx, mut diagnostics_rx) = tokio::sync::mpsc::unbounded_channel();
let client = Client::builder(ClientCapabilities::default())
    .notification::<PublishDiagnostics, _, _>(move |_ctx, params| {
        let _ = diagnostics_tx.send(params);
        async {}
    });
# let _ = (&client, &mut diagnostics_rx);
```
<!-- #endregion -->

`ClientContext` contains protocol state and a `ServerHandle`; it is not an
editor model. Keep buffers, UI state, filesystem access, and restart policy in
your application and capture the pieces a reverse handler needs.

## 3. Launch the child

`ClientBuilder::spawn` takes a `tokio::process::Command`. It replaces the
command's stdio configuration with protocol pipes, sends `initialize` and
`initialized`, starts the incoming driver, and returns only after the server is
ready:

<!-- #region launch -->
```rust,no_run
# use lspf::types::ClientCapabilities;
# use lspf::Client;
# async fn launch() -> Result<(), lspf::ChildError> {
# let client = Client::builder(ClientCapabilities::default());
# let server_program = "lspf-tutorial-server";
let child = client
    .spawn(tokio::process::Command::new(server_program))
    .await?;
let server = child.server();
# let _ = server;
# child.shutdown().await?;
# Ok(())
# }
```
<!-- #endregion -->

The returned `ChildConnection` owns the protocol driver, process, and stderr
drain. Keep it in the task responsible for shutdown. Clone `server` when other
tasks need to send typed traffic.

## 4. Send typed traffic

`ServerHandle::notify` and `ServerHandle::request` take the protocol marker as
a type parameter. The marker fixes the wire method and the parameter/result
types, so there is no method string or response cast in application code.

A successful notification means the message entered the queue. A request
waits for the response with the matching ID. The client uses both:

1. Send `DidOpenTextDocument` with version 1 and a second line longer than 40 characters.
2. Wait up to five seconds for diagnostics and check their URI and version.
3. Send `HoverRequest` at the first character, then invoke `tutorial.countWords`
   with `ExecuteCommand`. Both count words in the entire document.

## 5. Shut down and inspect the process

`child.shutdown()` performs the whole terminal sequence: send `shutdown`, send
`exit`, wait for protocol completion, and reap the process. It returns an
`Outcome`, OS exit status, and a bounded stderr capture. Use `child.wait()`
instead when the server is expected to exit by itself.

Stderr is drained even after its 64 KiB capture fills, so a noisy child cannot
deadlock. Check `stderr_truncated()` before assuming the captured bytes are the
complete log.

## 6. The complete program

Replace `src/main.rs` with this program. It takes the server executable's path
as its only argument.

<!-- #region program -->
<!-- lspf:tutorial-program -->
```rust,no_run
use std::io;
use std::time::Duration;

use lspf::types::notification::{DidOpenTextDocument, PublishDiagnostics};
use lspf::types::request::{ExecuteCommand, HoverRequest};
use lspf::types::{
    ClientCapabilities, DidOpenTextDocumentParams, ExecuteCommandParams, HoverContents,
    HoverParams, Position, TextDocumentIdentifier, TextDocumentItem,
    TextDocumentPositionParams, Uri, WorkDoneProgressParams,
};
use lspf::{Client, Outcome};
use tokio::process::Command;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server_program = std::env::args_os().nth(1).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: lspf-tutorial-client PATH_TO_LSPF_TUTORIAL_SERVER",
        )
    })?;

    let (diagnostics_tx, mut diagnostics_rx) = tokio::sync::mpsc::unbounded_channel();
    let child = Client::builder(ClientCapabilities::default())
        .notification::<PublishDiagnostics, _, _>(move |_ctx, params| {
            let _ = diagnostics_tx.send(params);
            async {}
        })
        .spawn(Command::new(server_program))
        .await?;
    let server = child.server();

    let uri = "file:///tmp/lspf-tutorial.txt".parse::<Uri>()?;
    server.notify::<DidOpenTextDocument>(DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: uri.clone(),
            language_id: "plaintext".into(),
            version: 1,
            text: "one two three\nthis line is deliberately longer than forty characters\n".into(),
        },
    })?;

    let published = tokio::time::timeout(Duration::from_secs(5), diagnostics_rx.recv())
        .await?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the server closed before publishing diagnostics",
            )
        })?;
    assert_eq!(published.uri, uri);
    assert_eq!(published.version, Some(1));
    assert_eq!(published.diagnostics.len(), 1);

    let hover = server
        .request::<HoverRequest>(HoverParams {
            work_done_progress_params: WorkDoneProgressParams::default(),
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: Position::new(0, 0),
            },
        })
        .await?
        .ok_or_else(|| io::Error::other("the server returned no hover"))?;
    match hover.contents {
        HoverContents::MarkupContent(content) => assert_eq!(content.value, "11 words"),
        other => return Err(format!("unexpected hover contents: {other:?}").into()),
    }

    let count = server
        .request::<ExecuteCommand>(ExecuteCommandParams {
            command: "tutorial.countWords".into(),
            arguments: Some(vec![serde_json::json!(uri.as_str())]),
            work_done_progress_params: WorkDoneProgressParams::default(),
        })
        .await?;
    assert_eq!(count, Some(serde_json::json!(11)));

    let output = child.shutdown().await?;
    assert_eq!(output.outcome(), Outcome::Exit { code: 0 });
    if !output.status().success() {
        return Err(format!("server exited with {}", output.status()).into());
    }
    if !output.stderr().is_empty() {
        eprintln!("{}", String::from_utf8_lossy(output.stderr()));
    }
    if output.stderr_truncated() {
        eprintln!("server stderr was truncated");
    }
    Ok(())
}
```
<!-- #endregion -->

Run this from `lspf-tutorial-client` (append `.exe` to the server path on Windows):

<!-- #region run -->
```bash
cargo run -- ../lspf-tutorial-server/target/debug/lspf-tutorial-server
```
<!-- #endregion -->

The client checks for one diagnostic, `11 words` on hover, a command result
of `11`, and a clean shutdown. Success means exit code 0. Cargo may print build
messages, but the client itself prints no success message. Set `RUST_LOG=lspf=trace` in the
client's environment to have the child emit lspf protocol events on stderr.

## Where to go next

- [Client adoption](../guides/client-adoption) covers custom Transports,
  reverse requests, deadlines, early exits, and connection ownership.
- [Protocol testing](../guides/testing) replaces the child process with a
  deterministic in-memory peer.
- [Errors and cancellation](../guides/errors-and-cancellation) maps the
  endpoint error types and cancellation paths.
- [Resource and observability policies](../guides/operations) covers budgets
  and telemetry; [deployment and troubleshooting](../guides/deployment-and-troubleshooting)
  covers process topology, shutdown, and failure diagnosis.
