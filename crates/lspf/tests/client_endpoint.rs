//! Public tracer-bullet coverage for the client endpoint (issue #175).

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use lspf::types::notification::{Notification, Progress};
use lspf::types::request::{RegisterCapability, Request, WorkDoneProgressCreate};
use lspf::types::{
    ClientCapabilities, ClientInfo, InitializeResult, Location, ReferenceParams, ReferencesRequest,
    ServerCapabilities,
};
use lspf::{
    Client, ClientBuilder, ClientConnection, ClientError, Outcome, RawMessage, RequestId,
    ResourcePolicy, ServerHandle, Transport, TransportError, TransportReader, TransportWriter,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct EchoParams {
    text: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct EchoResult {
    text: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEchoParams {
    text: String,
    work_done_token: Option<lspf::types::ProgressToken>,
}

enum ServerEcho {}

impl Request for ServerEcho {
    type Params = EchoParams;
    type Result = EchoResult;
    const METHOD: &'static str = "test/serverEcho";
}

enum ServerProgressEcho {}

impl Request for ServerProgressEcho {
    type Params = ProgressEchoParams;
    type Result = EchoResult;
    const METHOD: &'static str = "test/serverProgressEcho";
}

enum ClientEcho {}

impl Request for ClientEcho {
    type Params = EchoParams;
    type Result = EchoResult;
    const METHOD: &'static str = "test/clientEcho";
}

enum ClientEvent {}

impl Notification for ClientEvent {
    type Params = Value;
    const METHOD: &'static str = "test/clientEvent";
}

enum DuplicateInitialize {}

impl Request for DuplicateInitialize {
    type Params = Value;
    type Result = Value;
    const METHOD: &'static str = "initialize";
}

struct ChannelTransport {
    incoming: mpsc::UnboundedReceiver<RawMessage>,
    outgoing: mpsc::UnboundedSender<RawMessage>,
}

struct ChannelReader(mpsc::UnboundedReceiver<RawMessage>);
struct ChannelWriter(mpsc::UnboundedSender<RawMessage>);

impl Transport for ChannelTransport {
    type Reader = ChannelReader;
    type Writer = ChannelWriter;

    fn split(self) -> (Self::Reader, Self::Writer) {
        (ChannelReader(self.incoming), ChannelWriter(self.outgoing))
    }
}

impl TransportReader for ChannelReader {
    async fn recv(&mut self) -> Result<RawMessage, TransportError> {
        self.0.recv().await.ok_or(TransportError::Closed)
    }
}

impl TransportWriter for ChannelWriter {
    async fn send(&mut self, message: RawMessage) -> Result<(), TransportError> {
        self.0.send(message).map_err(|_| TransportError::Closed)
    }

    async fn shutdown(self) -> Result<(), TransportError> {
        Ok(())
    }
}

fn response(id: RequestId, result: impl Serialize) -> RawMessage {
    RawMessage::Response {
        id,
        result: Ok(Bytes::from(serde_json::to_vec(&result).unwrap())),
    }
}

async fn recv(outgoing: &mut mpsc::UnboundedReceiver<RawMessage>) -> RawMessage {
    tokio::time::timeout(Duration::from_secs(2), outgoing.recv())
        .await
        .expect("message within watchdog")
        .expect("outgoing channel remains open")
}

async fn initialize_client(
    client: Client<ChannelTransport>,
    incoming: &mpsc::UnboundedSender<RawMessage>,
    outgoing: &mut mpsc::UnboundedReceiver<RawMessage>,
    inspect_params: impl FnOnce(&Bytes),
) -> ClientConnection {
    let connecting = tokio::spawn(client.connect());
    let initialize = recv(outgoing).await;
    let (id, params) = match initialize {
        RawMessage::Request {
            id,
            method: Cow::Borrowed("initialize"),
            params,
        } => (id, params),
        other => panic!("expected initialize request, got {other:?}"),
    };
    inspect_params(&params);
    incoming
        .send(response(
            id,
            InitializeResult {
                capabilities: ServerCapabilities::default(),
                server_info: None,
            },
        ))
        .unwrap();
    connecting.await.unwrap().expect("client initializes")
}

struct ConnectedClient {
    incoming: mpsc::UnboundedSender<RawMessage>,
    outgoing: mpsc::UnboundedReceiver<RawMessage>,
    server: ServerHandle,
    serving: tokio::task::JoinHandle<lspf::Result<Outcome>>,
}

impl ConnectedClient {
    async fn start(builder: ClientBuilder) -> Self {
        let (incoming, incoming_rx) = mpsc::unbounded_channel();
        let (outgoing_tx, mut outgoing) = mpsc::unbounded_channel();
        let client = builder
            .build(ChannelTransport {
                incoming: incoming_rx,
                outgoing: outgoing_tx,
            })
            .expect("client builds");
        let connection = initialize_client(client, &incoming, &mut outgoing, |_| {}).await;
        let server = connection.server();
        let serving = tokio::spawn(connection.serve());
        assert!(matches!(
            recv(&mut outgoing).await,
            RawMessage::Notification {
                method: Cow::Borrowed("initialized"),
                ..
            }
        ));
        Self {
            incoming,
            outgoing,
            server,
            serving,
        }
    }

    async fn recv(&mut self) -> RawMessage {
        recv(&mut self.outgoing).await
    }

    fn send(&self, message: RawMessage) {
        self.incoming.send(message).unwrap();
    }

    fn spawn_shutdown(&self) -> tokio::task::JoinHandle<Result<(), ClientError>> {
        let server = self.server.clone();
        tokio::spawn(async move { server.shutdown().await })
    }

    async fn recv_request_id(&mut self, expected_method: &'static str) -> RequestId {
        match self.recv().await {
            RawMessage::Request { id, method, .. } if method == expected_method => id,
            other => panic!("expected {expected_method} request, got {other:?}"),
        }
    }

    async fn outcome(self) -> Outcome {
        self.serving.await.unwrap().unwrap()
    }
}

fn references(token: Option<i32>) -> ReferenceParams {
    serde_json::from_value(json!({
        "textDocument":{"uri":"file:///test.rs"}, "position":{"line":0,"character":1},
        "context":{"includeDeclaration":true}, "partialResultToken":token
    }))
    .unwrap()
}

fn chunk(token: i32, value: Value) -> RawMessage {
    RawMessage::Notification {
        method: Cow::Borrowed("$/progress"),
        params: Bytes::from(json!({"token":token,"value":value}).to_string()),
    }
}

#[tokio::test]
async fn client_receives_the_same_references_streamed_and_unstreamed() {
    let (to_server, incoming) = mpsc::unbounded_channel();
    let (outgoing, from_server) = mpsc::unbounded_channel();
    let server = lspf::Server::builder(())
        .feature(
            lspf::features::references(Default::default()),
            |_, ctx: lspf::ServerContext, _, _| async move {
                let locations: Vec<Location> = [2, 7]
                    .into_iter()
                    .map(|line| {
                        serde_json::from_value(json!({
                            "uri": "file:///test.rs",
                            "range": {
                                "start": {"line": line, "character": 0},
                                "end": {"line": line, "character": 3}
                            }
                        }))
                        .unwrap()
                    })
                    .collect();
                let Some(sink) = ctx.partial_results::<ReferencesRequest>() else {
                    return Ok(Some(locations));
                };
                let progress = ctx
                    .begin_progress(lspf::ProgressOptions::new("Find"))
                    .unwrap()
                    .unwrap();
                for location in locations {
                    sink.report(vec![location]).unwrap();
                }
                progress.end(None).unwrap();
                Ok(None)
            },
        )
        .build()
        .unwrap();
    let serving = tokio::spawn(server.serve(ChannelTransport { incoming, outgoing }));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let connection = Client::builder(ClientCapabilities::default())
        .notification::<Progress, _, _>(move |_, params| {
            tx.send((params.token, params.value)).unwrap();
            async {}
        })
        .build(ChannelTransport {
            incoming: from_server,
            outgoing: to_server,
        })
        .unwrap()
        .connect()
        .await
        .unwrap();
    let handle = connection.server();
    let driving = tokio::spawn(connection.serve());
    let full = handle
        .request::<ReferencesRequest>(references(None))
        .await
        .unwrap()
        .unwrap();
    let mut params = references(Some(8));
    params.work_done_progress_params.work_done_token = Some(lspf::types::ProgressToken::Int(7));
    let mut chunks = Vec::new();
    let result = handle
        .request_with_partial_results::<ReferencesRequest>(params, |chunk| chunks.push(chunk))
        .await
        .unwrap();
    assert_eq!(result, None);
    assert_eq!(chunks, [vec![full[0].clone()], vec![full[1].clone()]]);
    for kind in ["begin", "end"] {
        let (token, value) = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(token, lspf::types::ProgressToken::Int(7));
        assert_eq!(value["kind"], kind);
    }
    handle.shutdown().await.unwrap();
    handle.exit().unwrap();
    assert_eq!(driving.await.unwrap().unwrap(), Outcome::Exit { code: 0 });
    assert_eq!(serving.await.unwrap().unwrap(), Outcome::Exit { code: 0 });
}

#[tokio::test]
async fn partial_results_are_scoped_to_the_wire_response_and_bounded_per_request() {
    let mut client = ConnectedClient::start(Client::builder(ClientCapabilities::default())).await;
    let server = client.server.clone();
    assert!(matches!(
        server
            .request::<ReferencesRequest>(references(Some(1)))
            .await,
        Err(ClientError::InvalidHelperParams(_))
    ));
    let mut slow = Box::pin(
        server.request_with_partial_results::<ReferencesRequest>(references(Some(1)), |_| {}),
    );
    assert!(futures_util::poll!(&mut slow).is_pending());
    let slow_id = client.recv_request_id("textDocument/references").await;
    let mut duplicate = references(Some(2));
    duplicate.work_done_progress_params.work_done_token = Some(lspf::types::ProgressToken::Int(1));
    assert!(matches!(
        server
            .request_with_partial_results::<ReferencesRequest>(duplicate, |_| {})
            .await,
        Err(ClientError::InvalidHelperParams(_))
    ));

    let mut received = 0;
    let mut other = Box::pin(
        server.request_with_partial_results::<ReferencesRequest>(references(Some(2)), |_| {
            received += 1
        }),
    );
    assert!(futures_util::poll!(&mut other).is_pending());
    let other_id = client.recv_request_id("textDocument/references").await;
    for _ in 0..64 {
        client.send(chunk(2, json!([])));
        client.send(chunk(1, json!([])));
    }
    client.send(chunk(1, json!([])));
    client.send(response(other_id, Value::Null));
    client.send(chunk(2, json!("too late")));
    // A subsequent response is a barrier: the driver read the late chunk
    // before either streaming caller resumed, despite the full queue.
    let mut barrier = Box::pin(server.request::<ReferencesRequest>(references(None)));
    assert!(futures_util::poll!(&mut barrier).is_pending());
    let id = client.recv_request_id("textDocument/references").await;
    client.send(response(id, Value::Null));
    tokio::time::timeout(Duration::from_secs(2), barrier)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(other.await.unwrap(), None);
    assert_eq!(received, 64);
    assert!(matches!(slow.await, Err(ClientError::Cancelled)));
    let RawMessage::Notification { method, params } = client.recv().await else {
        panic!("expected cancellation")
    };
    assert_eq!(method, "$/cancelRequest");
    assert_eq!(
        serde_json::from_slice::<Value>(&params).unwrap(),
        json!({"id":slow_id})
    );

    let mut retry = Box::pin(server.request_with_partial_results::<ReferencesRequest>(
        references(Some(1)),
        |_| unreachable!(),
    ));
    assert!(futures_util::poll!(&mut retry).is_pending());
    let _ = client.recv_request_id("textDocument/references").await;
    client.send(chunk(1, json!("invalid")));
    assert!(matches!(retry.await, Err(ClientError::Deserialize(_))));
    server.disconnect();
    assert_eq!(client.outcome().await, Outcome::TransportClosed);
}

#[tokio::test(start_paused = true)]
async fn partial_results_preserve_remote_cancellation_and_release_tokens_on_timeout() {
    let mut client = ConnectedClient::start(
        Client::builder(ClientCapabilities::default()).resource_policy(ResourcePolicy {
            outbound_request_timeout: Some(Duration::from_secs(5)),
            ..ResourcePolicy::default()
        }),
    )
    .await;
    let server = client.server.clone();
    let mut received = 0;
    let mut request = Box::pin(
        server.request_with_partial_results::<ReferencesRequest>(references(Some(3)), |_| {
            received += 1
        }),
    );
    assert!(futures_util::poll!(&mut request).is_pending());
    let id = client.recv_request_id("textDocument/references").await;
    client.send(chunk(3, json!([])));
    client.send(RawMessage::Response {
        id,
        result: Err(lspf::JsonRpcError {
            code: -32800,
            message: "cancelled".into(),
            data: None,
        }),
    });
    assert!(matches!(request.await, Err(ClientError::Remote(error)) if error.code == -32800));
    assert_eq!(received, 1);

    let retry =
        || server.request_with_partial_results::<ReferencesRequest>(references(Some(3)), |_| {});
    assert!(matches!(retry().await, Err(ClientError::Timeout)));
    let _ = client.recv_request_id("textDocument/references").await;
    assert_eq!(client.recv().await.method(), Some("$/cancelRequest"));
    let mut pending = Box::pin(retry());
    assert!(futures_util::poll!(&mut pending).is_pending());
    let _ = client.recv_request_id("textDocument/references").await;
    server.disconnect();
    assert!(matches!(pending.await, Err(ClientError::Cancelled)));
    assert_eq!(client.outcome().await, Outcome::TransportClosed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_initializes_and_completes_one_typed_exchange_each_way() {
    let capabilities = ClientCapabilities {
        workspace: Some(Default::default()),
        ..Default::default()
    };
    let client_info = ClientInfo {
        name: "lspf integration client".into(),
        version: Some("1.2.3".into()),
    };
    let initialization_options = json!({ "profile": "integration" });
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel();

    let client = Client::builder(capabilities.clone())
        .client_info(client_info.clone())
        .initialization_options(initialization_options.clone())
        .request::<ClientEcho, _, _>(|_ctx, params, cancellation| async move {
            assert!(!cancellation.is_cancelled());
            Ok(EchoResult {
                text: format!("client: {}", params.text),
            })
        })
        .build(ChannelTransport {
            incoming: incoming_rx,
            outgoing: outgoing_tx,
        })
        .expect("client builds");

    let connection = initialize_client(client, &incoming_tx, &mut outgoing_rx, |params| {
        let params: Value = serde_json::from_slice(params).unwrap();
        assert_eq!(
            params["capabilities"],
            serde_json::to_value(capabilities).unwrap()
        );
        assert_eq!(
            params["clientInfo"],
            serde_json::to_value(client_info).unwrap()
        );
        assert_eq!(params["initializationOptions"], initialization_options);
    })
    .await;
    let server = connection.server();
    let serving = tokio::spawn(connection.serve());

    assert!(matches!(
        recv(&mut outgoing_rx).await,
        RawMessage::Notification {
            method: Cow::Borrowed("initialized"),
            ..
        }
    ));

    server
        .notify::<ClientEvent>(json!({ "ready": true }))
        .expect("typed notification is accepted");
    assert!(matches!(
        recv(&mut outgoing_rx).await,
        RawMessage::Notification {
            method: Cow::Borrowed("test/clientEvent"),
            ..
        }
    ));

    let requesting = tokio::spawn({
        let server = server.clone();
        async move {
            server
                .request::<ServerEcho>(EchoParams {
                    text: "outbound".into(),
                })
                .await
        }
    });
    let outbound = recv(&mut outgoing_rx).await;
    let outbound_id = match outbound {
        RawMessage::Request {
            id,
            method: Cow::Borrowed("test/serverEcho"),
            ..
        } => id,
        other => panic!("expected typed server request, got {other:?}"),
    };
    incoming_tx
        .send(response(
            outbound_id,
            EchoResult {
                text: "server: outbound".into(),
            },
        ))
        .unwrap();
    assert_eq!(
        requesting.await.unwrap().expect("typed request completes"),
        EchoResult {
            text: "server: outbound".into()
        }
    );

    incoming_tx
        .send(RawMessage::Request {
            id: RequestId::Number(77),
            method: Cow::Borrowed("test/clientEcho"),
            params: Bytes::from_static(br#"{"text":"inbound"}"#),
        })
        .unwrap();
    let reverse = recv(&mut outgoing_rx).await;
    match reverse {
        RawMessage::Response {
            id: RequestId::Number(77),
            result: Ok(result),
        } => assert_eq!(
            serde_json::from_slice::<EchoResult>(&result).unwrap(),
            EchoResult {
                text: "client: inbound".into()
            }
        ),
        other => panic!("expected typed reverse response, got {other:?}"),
    }

    drop(incoming_tx);
    assert_eq!(serving.await.unwrap().unwrap(), Outcome::TransportClosed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_rejects_reverse_requests_before_and_after_initialize() {
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel();
    let client = Client::builder(ClientCapabilities::default())
        .build(ChannelTransport {
            incoming: incoming_rx,
            outgoing: outgoing_tx,
        })
        .expect("client builds");

    let connecting = tokio::spawn(client.connect());
    let initialize = recv(&mut outgoing_rx).await;
    let initialize_id = initialize.id().cloned().expect("initialize request id");

    incoming_tx
        .send(RawMessage::Request {
            id: RequestId::Number(70),
            method: Cow::Borrowed(ClientEcho::METHOD),
            params: Bytes::from_static(br#"{"text":"too early"}"#),
        })
        .unwrap();
    match recv(&mut outgoing_rx).await {
        RawMessage::Response {
            id: RequestId::Number(70),
            result: Err(error),
        } => assert_eq!(error.code, -32002),
        other => panic!("expected pre-initialize rejection, got {other:?}"),
    }

    incoming_tx
        .send(RawMessage::Request {
            id: RequestId::Number(71),
            method: Cow::Borrowed("initialize"),
            params: Bytes::from_static(b"{}"),
        })
        .unwrap();
    match recv(&mut outgoing_rx).await {
        RawMessage::Response {
            id: RequestId::Number(71),
            result: Err(error),
        } => assert_eq!(error.code, -32600),
        other => panic!("expected in-progress duplicate-initialize rejection, got {other:?}"),
    }

    incoming_tx
        .send(response(
            initialize_id,
            InitializeResult {
                capabilities: ServerCapabilities::default(),
                server_info: None,
            },
        ))
        .unwrap();
    let connection = connecting.await.unwrap().expect("client initializes");
    let serving = tokio::spawn(connection.serve());
    let _initialized = recv(&mut outgoing_rx).await;

    incoming_tx
        .send(RawMessage::Request {
            id: RequestId::Number(72),
            method: Cow::Borrowed("initialize"),
            params: Bytes::from_static(b"{}"),
        })
        .unwrap();
    match recv(&mut outgoing_rx).await {
        RawMessage::Response {
            id: RequestId::Number(72),
            result: Err(error),
        } => assert_eq!(error.code, -32600),
        other => panic!("expected duplicate-initialize rejection, got {other:?}"),
    }

    drop(incoming_tx);
    assert_eq!(serving.await.unwrap().unwrap(), Outcome::TransportClosed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_shutdown_refuses_later_work_and_exit_closes_cleanly() {
    let mut client = ConnectedClient::start(Client::builder(ClientCapabilities::default())).await;

    assert!(matches!(
        client
            .server
            .request::<DuplicateInitialize>(json!({}))
            .await,
        Err(ClientError::InvalidLifecycle { .. })
    ));

    let shutting_down = client.spawn_shutdown();
    let shutdown_id = client.recv_request_id("shutdown").await;
    client.send(response(shutdown_id, Value::Null));
    shutting_down
        .await
        .unwrap()
        .expect("shutdown response completes lifecycle transition");

    assert!(matches!(
        client.server.notify::<ClientEvent>(json!({})),
        Err(ClientError::InvalidLifecycle { .. })
    ));
    assert!(matches!(
        client.server.shutdown().await,
        Err(ClientError::InvalidLifecycle { .. })
    ));

    client.send(RawMessage::Request {
        id: RequestId::Number(80),
        method: Cow::Borrowed(ClientEcho::METHOD),
        params: Bytes::from_static(br#"{"text":"too late"}"#),
    });
    match client.recv().await {
        RawMessage::Response {
            id: RequestId::Number(80),
            result: Err(error),
        } => assert_eq!(error.code, -32600),
        other => panic!("expected post-shutdown rejection, got {other:?}"),
    }

    client.server.exit().expect("exit follows shutdown");
    assert!(matches!(
        client.recv().await,
        RawMessage::Notification {
            method: Cow::Borrowed("exit"),
            ..
        }
    ));
    assert_eq!(client.outcome().await, Outcome::Exit { code: 0 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_shutdown_resolves_pending_work_in_both_directions() {
    let (started_tx, mut started_rx) = mpsc::unbounded_channel();
    let mut client = ConnectedClient::start(
        Client::builder(ClientCapabilities::default()).request::<ClientEcho, _, _>(
            move |_ctx, _params, cancellation| {
                let started_tx = started_tx.clone();
                async move {
                    started_tx.send(cancellation.clone()).unwrap();
                    cancellation.cancelled().await;
                    Err(lspf::LspError::RequestCancelled)
                }
            },
        ),
    )
    .await;

    let pending = tokio::spawn({
        let server = client.server.clone();
        async move {
            server
                .request::<ServerEcho>(EchoParams {
                    text: "pending".into(),
                })
                .await
        }
    });
    let _pending_request = client.recv().await;

    client.send(RawMessage::Request {
        id: RequestId::Number(90),
        method: Cow::Borrowed(ClientEcho::METHOD),
        params: Bytes::from_static(br#"{"text":"reverse pending"}"#),
    });
    let reverse_cancellation = tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .expect("reverse handler starts within watchdog")
        .expect("reverse handler reports its cancellation token");

    let shutting_down = client.spawn_shutdown();
    let shutdown_id = client.recv_request_id("shutdown").await;
    client.send(response(shutdown_id, Value::Null));
    shutting_down.await.unwrap().unwrap();

    assert!(matches!(
        pending.await.unwrap(),
        Err(ClientError::Cancelled)
    ));
    match client.recv().await {
        RawMessage::Response {
            id: RequestId::Number(90),
            result: Err(error),
        } => assert_eq!(error.code, -32800),
        other => panic!("expected cancelled reverse response, got {other:?}"),
    }
    assert!(reverse_cancellation.is_cancelled());

    client.server.exit().unwrap();
    let _exit = client.recv().await;
    assert_eq!(client.outcome().await, Outcome::Exit { code: 0 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_disconnect_is_idempotent_and_resolves_pending_work() {
    let mut client = ConnectedClient::start(Client::builder(ClientCapabilities::default())).await;

    assert!(matches!(
        client.server.exit(),
        Err(ClientError::InvalidLifecycle { .. })
    ));
    let pending = tokio::spawn({
        let server = client.server.clone();
        async move {
            server
                .request::<ServerEcho>(EchoParams {
                    text: "pending".into(),
                })
                .await
        }
    });
    let _pending_request = client.recv().await;

    client.server.disconnect();
    client.server.disconnect();

    assert!(matches!(
        pending.await.unwrap(),
        Err(ClientError::Cancelled)
    ));
    let server = client.server.clone();
    assert_eq!(client.outcome().await, Outcome::TransportClosed);
    assert!(matches!(
        server.notify::<ClientEvent>(json!({})),
        Err(ClientError::InvalidLifecycle { .. })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_initialize_uses_the_shared_outbound_deadline() {
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel();
    let client = Client::builder(ClientCapabilities::default())
        .resource_policy(ResourcePolicy {
            outbound_request_timeout: Some(Duration::from_millis(20)),
            ..ResourcePolicy::default()
        })
        .build(ChannelTransport {
            incoming: incoming_rx,
            outgoing: outgoing_tx,
        })
        .expect("client builds");

    let connecting = tokio::spawn(client.connect());
    let initialize_id = match recv(&mut outgoing_rx).await {
        RawMessage::Request {
            id,
            method: Cow::Borrowed("initialize"),
            ..
        } => id,
        other => panic!("expected initialize request, got {other:?}"),
    };
    assert!(matches!(
        connecting.await.unwrap(),
        Err(lspf::Error::Client(ClientError::Timeout))
    ));
    match recv(&mut outgoing_rx).await {
        RawMessage::Notification { method, params }
            if method == "$/cancelRequest"
                && serde_json::from_slice::<Value>(&params).unwrap()["id"]
                    == serde_json::to_value(initialize_id).unwrap() => {}
        other => panic!("expected initialize cancellation, got {other:?}"),
    }
    drop(incoming_tx);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_initialize_write_failure_completes_without_a_deadline_or_reader_eof() {
    let (incoming, incoming_rx) = mpsc::unbounded_channel();
    let (outgoing, outgoing_rx) = mpsc::unbounded_channel();
    // Fail the initialize write while keeping the read half open. No peer
    // response, EOF, or outbound deadline can rescue a stuck connect call.
    drop(outgoing_rx);
    let client = Client::builder(ClientCapabilities::default())
        .resource_policy(ResourcePolicy {
            outbound_request_timeout: None,
            ..ResourcePolicy::default()
        })
        .build(ChannelTransport {
            incoming: incoming_rx,
            outgoing,
        })
        .expect("client builds");

    let result = tokio::time::timeout(Duration::from_secs(2), client.connect())
        .await
        .expect("writer failure completes initialization without waiting for reader EOF");
    assert!(matches!(
        result,
        Err(lspf::Error::Client(ClientError::ConnectionClosed))
    ));
    assert!(
        incoming.is_closed(),
        "failed initialization drops its reader"
    );
}

#[tokio::test]
async fn dropping_an_in_flight_shutdown_disconnects_every_clone() {
    let mut client = ConnectedClient::start(Client::builder(ClientCapabilities::default())).await;
    let server = client.server.clone();
    drop(server.shutdown()); // An unpolled future must not start shutdown.
    let mut shutdown = Box::pin(server.shutdown());
    assert!(futures_util::poll!(&mut shutdown).is_pending());
    let id = client.recv_request_id("shutdown").await;
    assert!(
        tokio::time::timeout(Duration::ZERO, shutdown)
            .await
            .is_err()
    );
    client.send(response(id.clone(), Value::Null));

    assert!(matches!(
        client.server.shutdown().await,
        Err(ClientError::InvalidLifecycle {
            state: "disconnected",
            ..
        })
    ));
    assert!(server.exit().is_err());
    let RawMessage::Notification { method, params } = client.recv().await else {
        panic!("expected shutdown cancellation");
    };
    assert_eq!(method, "$/cancelRequest");
    assert_eq!(
        serde_json::from_slice::<Value>(&params).unwrap(),
        json!({"id":id})
    );
    assert_eq!(
        client.serving.await.unwrap().unwrap(),
        Outcome::TransportClosed
    );
    assert!(client.outgoing.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_shutdown_timeout_restores_running_and_allows_retry() {
    let mut client = ConnectedClient::start(
        Client::builder(ClientCapabilities::default()).resource_policy(ResourcePolicy {
            outbound_request_timeout: Some(Duration::from_millis(20)),
            ..ResourcePolicy::default()
        }),
    )
    .await;

    let first_shutdown = client.spawn_shutdown();
    let first_id = client.recv_request_id("shutdown").await;
    assert!(matches!(
        first_shutdown.await.unwrap(),
        Err(ClientError::Timeout)
    ));
    match client.recv().await {
        RawMessage::Notification { method, params }
            if method == "$/cancelRequest"
                && serde_json::from_slice::<Value>(&params).unwrap()["id"]
                    == serde_json::to_value(&first_id).unwrap() => {}
        other => panic!("expected timed-out shutdown cancellation, got {other:?}"),
    }

    client
        .server
        .notify::<ClientEvent>(json!({ "stillRunning": true }))
        .expect("failed shutdown leaves the client running");
    let _notification = client.recv().await;

    let retry = client.spawn_shutdown();
    let retry_id = client.recv_request_id("shutdown").await;
    assert_ne!(retry_id, first_id, "timed-out IDs are never reused");
    client.send(response(retry_id, Value::Null));
    retry.await.unwrap().expect("shutdown retry succeeds");

    client.server.exit().unwrap();
    let _exit = client.recv().await;
    assert_eq!(client.outcome().await, Outcome::Exit { code: 0 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_uses_shared_correlation_and_close_for_outbound_requests() {
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel();
    let client = Client::builder(ClientCapabilities::default())
        .build(ChannelTransport {
            incoming: incoming_rx,
            outgoing: outgoing_tx,
        })
        .expect("client builds");
    let connection = initialize_client(client, &incoming_tx, &mut outgoing_rx, |_| {}).await;
    let server = connection.server();
    let serving = tokio::spawn(connection.serve());
    let _initialized = recv(&mut outgoing_rx).await;

    let first = tokio::spawn({
        let server = server.clone();
        async move {
            server
                .request::<ServerEcho>(EchoParams {
                    text: "first".into(),
                })
                .await
        }
    });
    let second = tokio::spawn({
        let server = server.clone();
        async move {
            server
                .request::<ServerEcho>(EchoParams {
                    text: "second".into(),
                })
                .await
        }
    });
    let first_message = recv(&mut outgoing_rx).await;
    let second_message = recv(&mut outgoing_rx).await;
    let request_parts = |message: RawMessage| match message {
        RawMessage::Request { id, params, .. } => {
            (id, serde_json::from_slice::<EchoParams>(&params).unwrap())
        }
        other => panic!("expected echo request, got {other:?}"),
    };
    let (first_id, first_params) = request_parts(first_message);
    let (second_id, second_params) = request_parts(second_message);
    assert_ne!(first_id, second_id);

    incoming_tx
        .send(response(
            second_id,
            EchoResult {
                text: format!("{} response", second_params.text),
            },
        ))
        .unwrap();
    incoming_tx
        .send(response(
            first_id,
            EchoResult {
                text: format!("{} response", first_params.text),
            },
        ))
        .unwrap();
    assert_eq!(first.await.unwrap().unwrap().text, "first response");
    assert_eq!(second.await.unwrap().unwrap().text, "second response");

    let pending = tokio::spawn({
        let server = server.clone();
        async move {
            server
                .request::<ServerEcho>(EchoParams {
                    text: "never answered".into(),
                })
                .await
        }
    });
    let _pending_message = recv(&mut outgoing_rx).await;
    drop(incoming_tx);
    assert_eq!(serving.await.unwrap().unwrap(), Outcome::TransportClosed);
    assert!(matches!(
        pending.await.unwrap(),
        Err(ClientError::Cancelled)
    ));
}

fn reverse_echo(id: i32, text: &str) -> RawMessage {
    RawMessage::Request {
        id: RequestId::Number(id),
        method: Cow::Borrowed(ClientEcho::METHOD),
        params: Bytes::from(serde_json::to_vec(&EchoParams { text: text.into() }).unwrap()),
    }
}

async fn expect_healthy_echo(client: &mut ConnectedClient, id: i32) {
    client.send(reverse_echo(id, "healthy"));
    match client.recv().await {
        RawMessage::Response {
            id: response_id,
            result: Ok(result),
        } => {
            assert_eq!(response_id, RequestId::Number(id));
            assert_eq!(
                serde_json::from_slice::<EchoResult>(&result).unwrap().text,
                "healthy"
            );
        }
        other => panic!("expected a successful request after reaping, got {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn reverse_requests_hold_capacity_until_reaped_after_cancellation_or_deadline() {
    async fn expect_event(observed: &mut mpsc::UnboundedReceiver<String>, expected: &str) {
        let event = tokio::time::timeout(Duration::from_secs(2), observed.recv())
            .await
            .expect("handler event before watchdog timeout");
        assert_eq!(event.as_deref(), Some(expected));
    }

    let (events, mut observed) = mpsc::unbounded_channel();
    let deadline = Duration::from_secs(5);
    let mut client = ConnectedClient::start(
        Client::builder(ClientCapabilities::default())
            .resource_policy(ResourcePolicy {
                max_inbound_requests: 1,
                handler_timeout: deadline,
                ..ResourcePolicy::default()
            })
            .request::<ClientEcho, _, _>(move |_ctx, params, cancellation| {
                let events = events.clone();
                async move {
                    events.send(params.text.clone()).unwrap();
                    if params.text != "healthy" {
                        cancellation.cancelled().await;
                        events.send("cancelled".into()).unwrap();
                        if params.text == "deadline" {
                            panic!("late panic after deadline");
                        }
                    }
                    Ok(EchoResult { text: params.text })
                }
            }),
    )
    .await;

    for ending in ["peer", "deadline"] {
        client.send(reverse_echo(10, ending));
        expect_event(&mut observed, ending).await;
        client.send(reverse_echo(11, "over limit"));
        assert!(matches!(client.recv().await, RawMessage::Response {
            id: RequestId::Number(11), result: Err(error),
        } if error.code == -32802 && error.message == "inbound request capacity exhausted"));

        if ending == "peer" {
            // Queue both messages without yielding on this single-threaded
            // runtime. The driver claims cancellation and sees the probe
            // before the woken handler can return its late success.
            client.send(RawMessage::Notification {
                method: Cow::Borrowed("$/cancelRequest"),
                params: Bytes::from_static(br#"{"id":10}"#),
            });
            client.send(reverse_echo(12, "before reap"));
            assert!(matches!(client.recv().await, RawMessage::Response {
                id: RequestId::Number(10), result: Err(error),
            } if error.code == -32800));
            assert!(matches!(client.recv().await, RawMessage::Response {
                id: RequestId::Number(12), result: Err(error),
            } if error.code == -32802 && error.message == "inbound request capacity exhausted"));
        } else {
            tokio::time::advance(deadline).await;
            assert!(matches!(client.recv().await, RawMessage::Response {
                id: RequestId::Number(10), result: Err(error),
            } if error.code == -32802 && error.message == "handler deadline expired"));
        }
        expect_event(&mut observed, "cancelled").await;

        // No rejected request entered its handler. The next input reaps the
        // finished task, and both a fresh ID and the original ID work again.
        for id in [13, 10] {
            expect_healthy_echo(&mut client, id).await;
            expect_event(&mut observed, "healthy").await;
        }
    }
    client.server.disconnect();
    assert_eq!(
        client.serving.await.unwrap().unwrap(),
        Outcome::TransportClosed
    );
    assert!(
        client.outgoing.try_recv().is_err(),
        "extra terminal response"
    );
    assert!(observed.try_recv().is_err(), "unexpected handler entry");
}

#[tokio::test]
async fn client_reverse_handler_panics_release_capacity_and_request_ids() {
    let mut client = ConnectedClient::start(
        Client::builder(ClientCapabilities::default())
            .resource_policy(ResourcePolicy {
                max_inbound_requests: 1,
                ..ResourcePolicy::default()
            })
            .request::<ClientEcho, _, _>(|_ctx, params, _cancellation| {
                assert_ne!(params.text, "construct panic");
                async move {
                    tokio::task::yield_now().await;
                    assert_ne!(params.text, "poll panic");
                    Ok(EchoResult { text: params.text })
                }
            }),
    )
    .await;

    for panic_at in ["construct panic", "poll panic"] {
        client.send(reverse_echo(10, panic_at));
        match client.recv().await {
            RawMessage::Response {
                id: RequestId::Number(10),
                result: Err(error),
            } => {
                assert_eq!(error.code, -32603);
                assert_eq!(error.message, "user dispatch panicked");
            }
            other => panic!("expected one internal-error response, got {other:?}"),
        }

        // A new ID proves capacity was returned; reusing the failed ID also
        // proves its registry entry was removed. Neither needs cancellation.
        for id in [11, 10] {
            expect_healthy_echo(&mut client, id).await;
        }
    }

    client.server.disconnect();
    assert_eq!(client.outcome().await, Outcome::TransportClosed);
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl LogBuffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// Install `subscriber` for this test thread.
///
/// `tracing` keeps one process-wide callsite interest cache. A dispatch that
/// stays registered for the binary's lifetime, but is never made current, stops
/// another test thread's first use of a callsite from caching `Interest::never`
/// while this thread's capture is being installed.
fn capture(
    subscriber: impl tracing::Subscriber + Send + Sync,
) -> tracing::subscriber::DefaultGuard {
    static INTEREST: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    INTEREST.get_or_init(|| tracing::Dispatch::new(tracing_subscriber::registry()));
    tracing::subscriber::set_default(subscriber)
}

// The current-thread runtime keeps spawned handler tasks on the thread that
// holds the default subscriber.
#[tokio::test]
async fn client_notification_handler_panics_are_isolated_and_logged() {
    let logs = LogBuffer::default();
    let _subscriber = capture(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::ERROR)
            .with_writer(logs.clone())
            .finish(),
    );
    let (handled_tx, mut handled) = mpsc::unbounded_channel();
    let client = ConnectedClient::start(
        Client::builder(ClientCapabilities::default()).notification::<ClientEvent, _, _>(
            move |_ctx, params| {
                let handled_tx = handled_tx.clone();
                async move {
                    assert_ne!(params, json!("panic"));
                    handled_tx.send(params).unwrap();
                }
            },
        ),
    )
    .await;

    for value in ["panic", "healthy"] {
        client.send(RawMessage::Notification {
            method: Cow::Borrowed(ClientEvent::METHOD),
            params: Bytes::from(serde_json::to_vec(&json!(value)).unwrap()),
        });
    }
    let handled = tokio::time::timeout(Duration::from_secs(2), handled.recv())
        .await
        .expect("healthy notification within watchdog");
    assert_eq!(handled, Some(json!("healthy")));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !logs
            .text()
            .contains("panic isolated while dispatching notification")
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("notification panic is logged as isolated");

    client.server.disconnect();
    assert_eq!(client.outcome().await, Outcome::TransportClosed);
}

#[tokio::test]
async fn client_admission_rejections_emit_rejected_telemetry() {
    let logs = LogBuffer::default();
    let _subscriber = capture(
        tracing_subscriber::fmt()
            .json()
            .flatten_event(true)
            .with_max_level(tracing::Level::TRACE)
            .with_writer(logs.clone())
            .finish(),
    );
    let release = Arc::new(tokio::sync::Notify::new());
    let held = Arc::clone(&release);
    let mut client = ConnectedClient::start(
        Client::builder(ClientCapabilities::default())
            .resource_policy(ResourcePolicy {
                max_inbound_requests: 1,
                ..ResourcePolicy::default()
            })
            .request::<ClientEcho, _, _>(move |_ctx, params, _cancellation| {
                let held = Arc::clone(&held);
                async move {
                    held.notified().await;
                    Ok(EchoResult { text: params.text })
                }
            }),
    )
    .await;

    for id in [10, 10, 11] {
        client.send(RawMessage::Request {
            id: RequestId::Number(id),
            method: Cow::Borrowed(ClientEcho::METHOD),
            params: Bytes::from_static(br#"{"text":"held"}"#),
        });
    }
    for (expected_id, expected_code) in [(10, -32600), (11, -32802)] {
        match client.recv().await {
            RawMessage::Response {
                id,
                result: Err(error),
            } => assert_eq!(
                (id, error.code),
                (RequestId::Number(expected_id), expected_code)
            ),
            other => panic!("expected an admission rejection, got {other:?}"),
        }
    }
    release.notify_one();
    assert!(matches!(
        client.recv().await,
        RawMessage::Response {
            id: RequestId::Number(10),
            result: Ok(_)
        }
    ));

    let events: Vec<Value> = logs
        .text()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for id in ["10", "11"] {
        assert!(
            events.iter().any(|event| {
                event["message"] == "request completed"
                    && event["direction"] == "inbound"
                    && event["request_id"] == id
                    && event["completion"] == "rejected"
            }),
            "rejected request {id} has its completion telemetry"
        );
    }

    client.server.disconnect();
    assert_eq!(client.outcome().await, Outcome::TransportClosed);
}

struct ScriptedReaderTransport {
    incoming: mpsc::UnboundedReceiver<Result<RawMessage, TransportError>>,
    outgoing: mpsc::UnboundedSender<RawMessage>,
}

struct ScriptedReader(mpsc::UnboundedReceiver<Result<RawMessage, TransportError>>);

impl Transport for ScriptedReaderTransport {
    type Reader = ScriptedReader;
    type Writer = ChannelWriter;

    fn split(self) -> (Self::Reader, Self::Writer) {
        (ScriptedReader(self.incoming), ChannelWriter(self.outgoing))
    }
}

impl TransportReader for ScriptedReader {
    async fn recv(&mut self) -> Result<RawMessage, TransportError> {
        self.0.recv().await.unwrap_or(Err(TransportError::Closed))
    }
}

#[tokio::test]
async fn client_initialize_reports_reader_endings_as_transport_errors() {
    for failure in [Some(TransportError::Malformed("bad frame".into())), None] {
        let (incoming_tx, incoming) = mpsc::unbounded_channel();
        let (outgoing_tx, mut outgoing) = mpsc::unbounded_channel();
        let client = Client::builder(ClientCapabilities::default())
            .build(ScriptedReaderTransport {
                incoming,
                outgoing: outgoing_tx,
            })
            .expect("client builds");
        let connecting = tokio::spawn(client.connect());
        assert!(matches!(
            recv(&mut outgoing).await,
            RawMessage::Request {
                method: Cow::Borrowed("initialize"),
                ..
            }
        ));

        let expect_eof = failure.is_none();
        match failure {
            Some(error) => incoming_tx.send(Err(error)).unwrap(),
            None => drop(incoming_tx),
        }
        match connecting.await.unwrap().err() {
            Some(lspf::Error::Transport(TransportError::Closed)) if expect_eof => {}
            Some(lspf::Error::Transport(TransportError::Malformed(message))) if !expect_eof => {
                assert_eq!(message, "bad frame");
            }
            other => panic!("expected the reader's transport error, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn client_reverse_progress_create_panic_releases_the_token_for_retry() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let mut client = ConnectedClient::start(
        Client::builder(ClientCapabilities::default()).request::<WorkDoneProgressCreate, _, _>({
            let attempts = Arc::clone(&attempts);
            move |_ctx, _params, _cancellation| {
                let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                async move {
                    assert_ne!(attempt, 0, "first progress creation panics");
                    Ok(())
                }
            }
        }),
    )
    .await;

    for id in [20, 21] {
        client.send(RawMessage::Request {
            id: RequestId::Number(id),
            method: Cow::Borrowed(WorkDoneProgressCreate::METHOD),
            params: Bytes::from_static(br#"{"token":"retry"}"#),
        });
        match client.recv().await {
            RawMessage::Response {
                id: response_id,
                result,
            } => {
                assert_eq!(response_id, RequestId::Number(id));
                if id == 20 {
                    assert_eq!(result.unwrap_err().code, -32603);
                } else {
                    assert_eq!(result.expect("same token can be retried"), "null");
                }
            }
            other => panic!("expected a progress-create response, got {other:?}"),
        }
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    client.server.disconnect();
    assert_eq!(client.outcome().await, Outcome::TransportClosed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_context_supports_nested_typed_calls_progress_and_dynamic_registration() {
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel();
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let (create_tx, mut create_rx) = mpsc::unbounded_channel();
    let client = Client::builder(ClientCapabilities::default())
        .notification::<Progress, _, _>(move |ctx, params| {
            let progress_tx = progress_tx.clone();
            async move {
                let result = if params.token == lspf::types::ProgressToken::Int(9)
                    && params.value.get("kind").and_then(serde_json::Value::as_str) == Some("begin")
                {
                    Some(
                        ctx.server()
                            .request::<ServerEcho>(EchoParams {
                                text: "progress".into(),
                            })
                            .await
                            .expect("progress handler can await a nested typed request"),
                    )
                } else {
                    None
                };
                progress_tx
                    .send((ctx.request_id().cloned(), params, result))
                    .unwrap();
            }
        })
        .request::<WorkDoneProgressCreate, _, _>(move |_ctx, params, cancellation| {
            let create_tx = create_tx.clone();
            async move {
                assert!(!cancellation.is_cancelled());
                create_tx.send(params.token).unwrap();
                Ok(())
            }
        })
        .request::<RegisterCapability, _, _>(|ctx, _params, cancellation| async move {
            assert!(!cancellation.is_cancelled());
            assert_eq!(ctx.request_id(), Some(&RequestId::Number(70)));
            let server = ctx.server();
            server
                .notify::<ClientEvent>(json!({ "fromHandler": true }))
                .expect("reverse handler sends a typed notification");

            let first = server.request::<ServerEcho>(EchoParams {
                text: "first".into(),
            });
            let second = server.request::<ServerEcho>(EchoParams {
                text: "second".into(),
            });
            let (first, second) = tokio::join!(first, second);
            assert_eq!(
                first.expect("first nested request completes").text,
                "first response"
            );
            assert_eq!(
                second.expect("second nested request completes").text,
                "second response"
            );
            Ok(())
        })
        .build(ChannelTransport {
            incoming: incoming_rx,
            outgoing: outgoing_tx,
        })
        .expect("client builds");
    let connection = initialize_client(client, &incoming_tx, &mut outgoing_rx, |_| {}).await;
    let server = connection.server();
    let serving = tokio::spawn(connection.serve());
    let _initialized = recv(&mut outgoing_rx).await;

    incoming_tx
        .send(RawMessage::Request {
            id: RequestId::Number(60),
            method: Cow::Borrowed(WorkDoneProgressCreate::METHOD),
            params: Bytes::from_static(br#"{"token":9}"#),
        })
        .unwrap();
    assert!(matches!(
        recv(&mut outgoing_rx).await,
        RawMessage::Response {
            id: RequestId::Number(60),
            result: Ok(_),
        }
    ));
    assert_eq!(
        create_rx.recv().await.unwrap(),
        lspf::types::ProgressToken::Int(9)
    );

    incoming_tx
        .send(RawMessage::Request {
            id: RequestId::Number(61),
            method: Cow::Borrowed(WorkDoneProgressCreate::METHOD),
            params: Bytes::from_static(br#"{"token":9}"#),
        })
        .unwrap();
    match recv(&mut outgoing_rx).await {
        RawMessage::Response {
            id: RequestId::Number(61),
            result: Err(error),
        } => assert_eq!(error.code, -32602),
        other => panic!("expected duplicate progress-token rejection, got {other:?}"),
    }
    assert!(create_rx.try_recv().is_err());

    incoming_tx
        .send(RawMessage::Notification {
            method: Cow::Borrowed(Progress::METHOD),
            params: Bytes::from_static(
                br#"{"token":9,"value":{"kind":"begin","title":"Indexing"}}"#,
            ),
        })
        .unwrap();
    incoming_tx
        .send(RawMessage::Notification {
            method: Cow::Borrowed(Progress::METHOD),
            params: Bytes::from_static(br#"{"token":9,"value":{"kind":"end","message":"done"}}"#),
        })
        .unwrap();
    let (progress_request_id, progress_request_params) = match recv(&mut outgoing_rx).await {
        RawMessage::Request { id, params, .. } => {
            (id, serde_json::from_slice::<EchoParams>(&params).unwrap())
        }
        other => panic!("expected progress handler's nested request, got {other:?}"),
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(20), progress_rx.recv())
            .await
            .is_err(),
        "progress end waits for the begin handler on the same token"
    );
    incoming_tx
        .send(response(
            progress_request_id,
            EchoResult {
                text: format!("{} response", progress_request_params.text),
            },
        ))
        .unwrap();
    let (request_id, progress, nested_result) =
        tokio::time::timeout(Duration::from_secs(2), progress_rx.recv())
            .await
            .expect("progress handler completes within watchdog")
            .expect("progress handler runs exactly once");
    assert!(request_id.is_none());
    assert_eq!(progress.token, lspf::types::ProgressToken::Int(9));
    assert_eq!(nested_result.unwrap().text, "progress response");
    let (_, _, nested_result) = tokio::time::timeout(Duration::from_secs(2), progress_rx.recv())
        .await
        .expect("progress end completes within watchdog")
        .expect("progress end runs exactly once");
    assert!(nested_result.is_none());

    incoming_tx
        .send(RawMessage::Notification {
            method: Cow::Borrowed(Progress::METHOD),
            params: Bytes::from_static(
                br#"{"token":9,"value":{"kind":"report","message":"too late"}}"#,
            ),
        })
        .unwrap();

    incoming_tx
        .send(RawMessage::Request {
            id: RequestId::Number(70),
            method: Cow::Borrowed(RegisterCapability::METHOD),
            params: Bytes::from_static(br#"{"registrations":[]}"#),
        })
        .unwrap();
    assert!(matches!(
        recv(&mut outgoing_rx).await,
        RawMessage::Notification {
            method: Cow::Borrowed("test/clientEvent"),
            ..
        }
    ));

    let first_message = recv(&mut outgoing_rx).await;
    let second_message = recv(&mut outgoing_rx).await;
    let request_parts = |message: RawMessage| match message {
        RawMessage::Request { id, params, .. } => {
            (id, serde_json::from_slice::<EchoParams>(&params).unwrap())
        }
        other => panic!("expected nested request, got {other:?}"),
    };
    let (first_id, first_params) = request_parts(first_message);
    let (second_id, second_params) = request_parts(second_message);
    assert_ne!(first_id, second_id);
    incoming_tx
        .send(response(
            second_id,
            EchoResult {
                text: format!("{} response", second_params.text),
            },
        ))
        .unwrap();
    incoming_tx
        .send(response(
            first_id,
            EchoResult {
                text: format!("{} response", first_params.text),
            },
        ))
        .unwrap();
    match recv(&mut outgoing_rx).await {
        RawMessage::Response {
            id: RequestId::Number(70),
            result: Ok(result),
        } => assert_eq!(
            serde_json::from_slice::<Value>(&result).unwrap(),
            Value::Null
        ),
        other => panic!("expected one dynamic-registration response, got {other:?}"),
    }
    tokio::task::yield_now().await;
    assert!(
        progress_rx.try_recv().is_err(),
        "an ended progress token ignores late notifications"
    );

    let requesting_with_progress = tokio::spawn({
        let server = server.clone();
        async move {
            server
                .request::<ServerProgressEcho>(ProgressEchoParams {
                    text: "client initiated".into(),
                    work_done_token: Some(lspf::types::ProgressToken::Int(10)),
                })
                .await
        }
    });
    let progress_request_id = match recv(&mut outgoing_rx).await {
        RawMessage::Request { id, method, .. } if method.as_ref() == ServerProgressEcho::METHOD => {
            id
        }
        other => panic!("expected client-initiated progress request, got {other:?}"),
    };
    for params in [
        br#"{"token":10,"value":{"kind":"begin","title":"Client work"}}"#.as_slice(),
        br#"{"token":10,"value":{"kind":"end","message":"done"}}"#.as_slice(),
    ] {
        incoming_tx
            .send(RawMessage::Notification {
                method: Cow::Borrowed(Progress::METHOD),
                params: Bytes::copy_from_slice(params),
            })
            .unwrap();
    }
    let (_, begin, _) = progress_rx.recv().await.unwrap();
    let (_, end, _) = progress_rx.recv().await.unwrap();
    assert_eq!(begin.value["kind"], "begin");
    assert_eq!(end.value["kind"], "end");
    incoming_tx
        .send(response(
            progress_request_id,
            EchoResult {
                text: "client initiated response".into(),
            },
        ))
        .unwrap();
    assert_eq!(
        requesting_with_progress.await.unwrap().unwrap().text,
        "client initiated response"
    );

    drop(incoming_tx);
    assert_eq!(serving.await.unwrap().unwrap(), Outcome::TransportClosed);
}
