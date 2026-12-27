//! Client endpoint construction and connection driving.
//!
//! This module owns client-side initialization and reverse-handler policy. The
//! endpoint-neutral [`ProtocolSession`](crate::session::ProtocolSession) owns
//! the inbound pipeline, task ownership, writer coordination, and close.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use gen_lsp_types::{
    ClientCapabilities, ClientInfo, ExitNotification as Exit, InitializeParams,
    InitializeRequest as Initialize, InitializedNotification as Initialized, InitializedParams,
    ProgressNotification as Progress, ShutdownRequest as Shutdown, WorkDoneProgressCreateParams,
    WorkDoneProgressCreateRequest as WorkDoneProgressCreate, WorkDoneProgressParams,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, Span, debug};

use crate::builder::SharedHandler;
use crate::client::ClientHandle;
use crate::client_progress::{ClientProgressRegistry, CreateOutcome, PartialSender};
use crate::codec::{decode_value, encode_params, erase_value, request_token};
use crate::error::{BuildError, LspError};
use crate::failure::FailureReporter;
use crate::partial_result::PartialResultRequest;
use crate::raw::RequestId;
use crate::resource_policy::ResourcePolicy;
use crate::runtime::{Runtime, TaskFuture, TaskSend, default_runtime, ensure_runtime_available};
use crate::service::{HandlerTimeout, ServiceResult};
use crate::session::{
    AdmittedRequest, EndpointCause, ProtocolControl, ProtocolSession, SessionEnd, SessionEvent,
    Settled,
};
use crate::telemetry::ConnectionTrace;
use crate::transport::{Transport, TransportError, TransportReader};
use crate::types::notification::Notification;
use crate::types::request::Request;
use crate::{ClientError, Error, Outcome, Result};

type ReverseFuture = Pin<Box<dyn TaskFuture<std::result::Result<Value, LspError>>>>;
type ReverseNotificationFuture = Pin<Box<dyn TaskFuture<std::result::Result<(), LspError>>>>;

#[cfg(not(target_arch = "wasm32"))]
type ReverseHandler =
    Arc<dyn Fn(ClientContext, Value, CancellationToken) -> ReverseFuture + Send + Sync>;

#[cfg(not(target_arch = "wasm32"))]
type ReverseNotificationHandler =
    Arc<dyn Fn(ClientContext, Value) -> ReverseNotificationFuture + Send + Sync>;

#[cfg(target_arch = "wasm32")]
type ReverseHandler = Arc<dyn Fn(ClientContext, Value, CancellationToken) -> ReverseFuture>;

#[cfg(target_arch = "wasm32")]
type ReverseNotificationHandler = Arc<dyn Fn(ClientContext, Value) -> ReverseNotificationFuture>;

type ConnectionFuture = Pin<Box<dyn TaskFuture<Result<Outcome>>>>;

/// An LSP client endpoint configured for one connection.
///
/// Construct it with [`Client::builder`], supplying the caller-provided
/// [`Transport`] to [`ClientBuilder::build`].
pub struct Client<T = ()> {
    transport: T,
    capabilities: ClientCapabilities,
    client_info: Option<ClientInfo>,
    initialization_options: Option<Value>,
    request_handlers: HashMap<&'static str, ReverseHandler>,
    notification_handlers: HashMap<&'static str, ReverseNotificationHandler>,
    resource_policy: ResourcePolicy,
}

impl Client<()> {
    /// Begin configuring a client with the capabilities sent in `initialize`.
    pub fn builder(capabilities: ClientCapabilities) -> ClientBuilder {
        ClientBuilder::new(capabilities)
    }
}

impl<T: Transport> Client<T> {
    /// Initialize this client over its caller-provided Transport.
    ///
    /// The returned connection has completed the `initialize` request and has
    /// enqueued the required `initialized` notification. Drive it with
    /// [`ClientConnection::serve`] while using its [`ServerHandle`] for typed
    /// client-to-server calls.
    pub async fn connect(self) -> Result<ClientConnection> {
        ensure_runtime_available()?;
        let trace = ConnectionTrace::new();
        let failure_reporter = FailureReporter::new(None, trace.id());
        let span = trace.span();
        let (mut reader, writer) = self.transport.split();
        let (protocol, peer) = ProtocolSession::start(
            default_runtime(),
            self.resource_policy,
            writer,
            trace,
            span.clone(),
            failure_reporter.clone(),
            ClientHandle::new,
        );
        let lifecycle = Arc::new(ClientLifecycle {
            phase: Mutex::new(ClientPhase::Initializing),
            protocol: protocol.control(),
        });
        let progress = ClientProgressRegistry::default();
        let server = ServerHandle {
            inner: peer.clone(),
            lifecycle: Arc::clone(&lifecycle),
            progress: progress.clone(),
        };
        let mut engine = ClientEngine {
            request_handlers: self.request_handlers,
            notification_handlers: self.notification_handlers,
            progress,
            protocol,
            peer,
            trace,
            lifecycle,
        };

        let params = initialize_params(
            self.capabilities,
            self.client_info,
            self.initialization_options,
        );
        if let Err(failure) = engine.initialize(&mut reader, params).await {
            return Err(engine.fail_initialize(failure).await);
        }
        if let Err(error) = server
            .inner
            .notify_required::<Initialized>(InitializedParams {})
        {
            return Err(engine
                .fail_initialize(InitializeFailure::Request(error.into()))
                .await);
        }
        server.lifecycle.mark_running();

        Ok(ClientConnection {
            server,
            driver: Box::pin(engine.serve(reader).instrument(span)),
        })
    }
}

/// Builder for one [`Client`] connection.
pub struct ClientBuilder {
    capabilities: ClientCapabilities,
    client_info: Option<ClientInfo>,
    initialization_options: Option<Value>,
    request_handlers: HashMap<&'static str, ReverseHandler>,
    notification_handlers: HashMap<&'static str, ReverseNotificationHandler>,
    resource_policy: ResourcePolicy,
    error: Option<BuildError>,
}

impl ClientBuilder {
    fn new(capabilities: ClientCapabilities) -> Self {
        Self {
            capabilities,
            client_info: None,
            initialization_options: None,
            request_handlers: HashMap::new(),
            notification_handlers: HashMap::new(),
            resource_policy: ResourcePolicy::default(),
            error: None,
        }
    }

    /// Set the client name and optional version sent in `initialize`.
    pub fn client_info(mut self, client_info: ClientInfo) -> Self {
        self.client_info = Some(client_info);
        self
    }

    /// Set the caller-owned initialization options sent verbatim in `initialize`.
    pub fn initialization_options(mut self, options: Value) -> Self {
        self.initialization_options = Some(options);
        self
    }

    /// Replace the finite budgets and deadlines owned by this connection.
    pub fn resource_policy(mut self, policy: ResourcePolicy) -> Self {
        self.resource_policy = policy;
        self
    }

    /// Register one typed server-to-client request handler.
    ///
    /// The handler receives a [`ClientContext`], decoded parameters, and a
    /// request-scoped [`CancellationToken`]. `window/workDoneProgress/create`
    /// reserves its token in this connection's progress registry and commits
    /// it only when the request completes successfully.
    pub fn request<R, H, Fut>(mut self, handler: H) -> Self
    where
        R: Request,
        H: Fn(ClientContext, R::Params, CancellationToken) -> Fut
            + SharedHandler<(ClientContext, R::Params, CancellationToken), Fut>
            + 'static,
        Fut: Future<Output = std::result::Result<R::Result, LspError>> + TaskSend + 'static,
    {
        if is_reserved_reverse_method(R::METHOD) {
            self.record(BuildError::ReservedMethod(R::METHOD.to_string()));
            return self;
        }
        if self.request_handlers.contains_key(R::METHOD) {
            self.record(BuildError::DuplicateMethod(R::METHOD.to_string()));
            return self;
        }
        let handler = Arc::new(handler);
        self.request_handlers.insert(
            R::METHOD,
            Arc::new(move |ctx, params, cancellation| {
                let handler = Arc::clone(&handler);
                let params =
                    serde_json::from_value::<R::Params>(params).map_err(LspError::invalid_params);
                Box::pin(async move {
                    let params = params?;
                    let result = handler.invoke((ctx, params, cancellation)).await?;
                    erase_value(result)
                })
            }),
        );
        self
    }

    /// Register one typed server-to-client notification handler.
    ///
    /// The handler receives a connection-scoped [`ClientContext`] and decoded
    /// parameters. Notifications have no response or cancellation token.
    /// A `$/progress` handler sees only valid work-done transitions. The first
    /// end stops delivery; request tokens stay reserved until completion.
    /// Partial results go to [`ServerHandle::request_with_partial_results`].
    pub fn notification<N, H, Fut>(mut self, handler: H) -> Self
    where
        N: Notification,
        H: Fn(ClientContext, N::Params) -> Fut
            + SharedHandler<(ClientContext, N::Params), Fut>
            + 'static,
        Fut: Future<Output = ()> + TaskSend + 'static,
    {
        if is_reserved_reverse_method(N::METHOD) {
            self.record(BuildError::ReservedMethod(N::METHOD.to_string()));
            return self;
        }
        if self.notification_handlers.contains_key(N::METHOD) {
            self.record(BuildError::DuplicateMethod(N::METHOD.to_string()));
            return self;
        }
        let handler = Arc::new(handler);
        self.notification_handlers.insert(
            N::METHOD,
            Arc::new(move |ctx, params| {
                let handler = Arc::clone(&handler);
                let params =
                    serde_json::from_value::<N::Params>(params).map_err(LspError::invalid_params);
                Box::pin(async move {
                    handler.invoke((ctx, params?)).await;
                    Ok(())
                })
            }),
        );
        self
    }

    /// Validate the configuration and build a client over `transport` without
    /// performing I/O.
    pub fn build<T: Transport>(self, transport: T) -> std::result::Result<Client<T>, BuildError> {
        let validated = self.validate()?;
        Ok(Client {
            transport,
            capabilities: validated.capabilities,
            client_info: validated.client_info,
            initialization_options: validated.initialization_options,
            request_handlers: validated.request_handlers,
            notification_handlers: validated.notification_handlers,
            resource_policy: validated.resource_policy,
        })
    }

    pub(crate) fn validate(mut self) -> std::result::Result<Self, BuildError> {
        if let Err(error) = self.resource_policy.validate() {
            self.record(error);
        }
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        Ok(self)
    }

    fn record(&mut self, error: BuildError) {
        if self.error.is_none() {
            self.error = Some(error);
        }
    }
}

/// A connected client endpoint and its remaining inbound driver.
pub struct ClientConnection {
    server: ServerHandle,
    driver: ConnectionFuture,
}

impl ClientConnection {
    /// Clone the typed handle used to send messages to the connected server.
    pub fn server(&self) -> ServerHandle {
        self.server.clone()
    }

    /// Drive reverse traffic until the Transport closes or fails.
    pub async fn serve(self) -> Result<Outcome> {
        self.driver.await
    }
}

/// Per-call handle passed to server-to-client handlers.
///
/// It exposes only protocol-facing connection state: the current request ID
/// (if any), its tracing span, and a cloneable [`ServerHandle`] for typed
/// client-to-server calls. Editor workspace, UI, filesystem, and extension
/// host policy remain owned by the application.
#[derive(Clone, Debug)]
pub struct ClientContext {
    request_id: Option<RequestId>,
    span: Span,
    server: ServerHandle,
}

impl ClientContext {
    fn for_request(request_id: RequestId, span: Span, server: ServerHandle) -> Self {
        Self {
            request_id: Some(request_id),
            span,
            server,
        }
    }

    fn for_notification(span: Span, server: ServerHandle) -> Self {
        Self {
            request_id: None,
            span,
            server,
        }
    }

    /// The JSON-RPC request ID, or `None` while handling a notification.
    pub fn request_id(&self) -> Option<&RequestId> {
        self.request_id.as_ref()
    }

    /// The tracing span associated with the incoming call.
    pub fn span(&self) -> &Span {
        &self.span
    }

    /// A cheap clone of the typed handle for this connection's LSP server.
    pub fn server(&self) -> ServerHandle {
        self.server.clone()
    }
}

/// A cloneable typed handle for messages sent to the connected LSP server.
#[derive(Clone)]
pub struct ServerHandle {
    inner: ClientHandle,
    lifecycle: Arc<ClientLifecycle>,
    progress: ClientProgressRegistry,
}

impl std::fmt::Debug for ServerHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServerHandle")
            .finish_non_exhaustive()
    }
}

impl ServerHandle {
    /// Encode and enqueue one typed client-to-server notification.
    pub fn notify<N>(&self, params: N::Params) -> std::result::Result<(), ClientError>
    where
        N: Notification,
    {
        self.lifecycle.ensure_running(N::METHOD)?;
        self.inner.notify::<N>(params)
    }

    /// Send one typed client-to-server request and await its correlated result.
    ///
    /// A top-level `workDoneToken` in the encoded LSP params is registered for
    /// this request's lifetime, so matching `$/progress` notifications use the
    /// same ordered, connection-local lifecycle as server-created progress.
    /// For standard methods supporting partial results, a non-null
    /// `partialResultToken` requires [`Self::request_with_partial_results`];
    /// otherwise this returns [`ClientError::InvalidHelperParams`] before send.
    pub async fn request<R>(&self, params: R::Params) -> std::result::Result<R::Result, ClientError>
    where
        R: Request,
    {
        self.send_request::<R>(params, None).await
    }

    /// Deliver typed chunks in wire order and return the separate final response.
    ///
    /// Supply a `partialResultToken` distinct from any active progress token,
    /// including the optional `workDoneToken`. The server may instead return
    /// the complete answer in the response without producing any chunks.
    ///
    /// The callback runs on the requesting future, not the connection driver.
    /// Keep it nonblocking. If 64 chunks are already queued, the next chunk
    /// cancels this request with [`ClientError::Cancelled`]. A malformed chunk
    /// returns [`ClientError::Deserialize`]. Discard chunks on failure except
    /// for a remote `RequestCancelled` (-32800), which permits incomplete results.
    ///
    /// ```
    /// use lspf::types::{Location, ProgressToken, ReferenceParams, ReferencesRequest};
    /// use lspf::{ClientError, ServerHandle};
    ///
    /// async fn references(server: &ServerHandle, mut params: ReferenceParams)
    ///     -> Result<Vec<Location>, ClientError>
    /// {
    ///     params.partial_result_params.partial_result_token = Some(ProgressToken::Int(8));
    ///     let mut matches = Vec::new();
    ///     let response = server.request_with_partial_results::<ReferencesRequest>(
    ///         params, |chunk| matches.extend(chunk),
    ///     ).await?;
    ///     matches.extend(response.unwrap_or_default());
    ///     Ok(matches)
    /// }
    /// ```
    pub async fn request_with_partial_results<R: PartialResultRequest>(
        &self,
        params: <R as Request>::Params,
        mut on_chunk: impl FnMut(R::PartialResult),
    ) -> std::result::Result<<R as Request>::Result, ClientError> {
        let (sender, mut chunks, overflow) = PartialSender::channel();
        let request = self.send_request::<R>(params, Some(sender));
        // Correlation drops the sender. Drain preceding chunks even when the
        // peer's final response is a cancellation. A local delivery failure
        // instead drops the pending request, using its normal cancellation path.
        let (result, ()) = futures_util::future::try_join(async { Ok(request.await) }, async {
            let mut remaining = PartialSender::CAPACITY;
            while let Ok(value) = chunks.recv().await {
                on_chunk(serde_json::from_value(value).map_err(ClientError::Deserialize)?);
                // Let the request deadline run even if another thread keeps
                // replenishing the queue as quickly as we drain it.
                remaining -= 1;
                if remaining == 0 {
                    default_runtime().yield_now().await;
                    remaining = PartialSender::CAPACITY;
                }
            }
            if overflow.load(std::sync::atomic::Ordering::Acquire) {
                return Err(ClientError::Cancelled);
            }
            Ok(())
        })
        .await?;
        result
    }

    async fn send_request<R: Request>(
        &self,
        params: R::Params,
        sender: Option<PartialSender>,
    ) -> std::result::Result<R::Result, ClientError> {
        self.lifecycle.ensure_running(R::METHOD)?;
        let params = encode_params(&params).map_err(ClientError::Serialize)?;
        let value = if params.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&params).map_err(ClientError::Serialize)?
        };
        let work = request_token(&value, "workDoneToken").map_err(ClientError::Serialize)?;
        let partial = if crate::partial_result::supports_method(R::METHOD) {
            request_token(&value, "partialResultToken").map_err(ClientError::Serialize)?
        } else {
            None
        };
        if partial.is_some() != sender.is_some() {
            return Err(ClientError::InvalidHelperParams(
                "partialResultToken and request_with_partial_results must be used together".into(),
            ));
        }
        let tokens = self.progress.register_request(work, partial.zip(sender))?;
        self.inner.request_encoded::<R>(params, tokens).await
    }

    /// Request a graceful LSP shutdown from the connected server.
    ///
    /// Success cancels every other pending request and reverse request. Only
    /// [`Self::exit`] or [`Self::disconnect`] remains valid afterwards.
    /// Dropping this future before polling it does nothing. Dropping it while
    /// awaiting the peer disconnects every clone: the peer may already have
    /// shut down. A returned timeout still permits a retry.
    pub async fn shutdown(&self) -> std::result::Result<(), ClientError> {
        struct DisconnectOnDrop<'a>(Option<&'a ServerHandle>);

        impl Drop for DisconnectOnDrop<'_> {
            fn drop(&mut self) {
                if let Some(server) = self.0 {
                    server.disconnect();
                }
            }
        }

        self.lifecycle.begin_shutdown()?;
        let mut guard = DisconnectOnDrop(Some(self));
        let result = self.inner.request::<Shutdown>(()).await;
        self.lifecycle.finish_shutdown(&result);
        guard.0 = None;
        result
    }

    /// Send the required LSP `exit` notification after successful shutdown.
    pub fn exit(&self) -> std::result::Result<(), ClientError> {
        self.lifecycle.begin_exit()?;
        let result = self.inner.notify_required::<Exit>(());
        self.lifecycle
            .protocol
            .request_close(ClientCloseCause::Exit);
        result
    }

    /// End the local connection without sending shutdown or exit traffic.
    ///
    /// Disconnect is idempotent and resolves pending work through the shared
    /// session close path.
    pub fn disconnect(&self) {
        if self.lifecycle.disconnect() {
            self.lifecycle
                .protocol
                .request_close(ClientCloseCause::Disconnect);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientPhase {
    Initializing,
    Running,
    ShutdownPending,
    ShuttingDown,
    Exited,
    Disconnected,
}

#[derive(Clone, Copy)]
enum ClientTransition {
    Initialized,
    BeginShutdown,
    ShutdownSucceeded,
    ShutdownFailed,
    Exit,
    Disconnect,
}

#[derive(Clone, Copy)]
enum ClientWork {
    Outbound,
    Reverse,
}

impl ClientPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Initializing => "initializing",
            Self::Running => "running",
            Self::ShutdownPending => "shutdown is pending",
            Self::ShuttingDown => "shut down",
            Self::Exited => "exited",
            Self::Disconnected => "disconnected",
        }
    }

    fn transition(self, transition: ClientTransition) -> Option<Self> {
        match (self, transition) {
            (Self::Initializing, ClientTransition::Initialized) => Some(Self::Running),
            (Self::Running, ClientTransition::BeginShutdown) => Some(Self::ShutdownPending),
            (Self::ShutdownPending, ClientTransition::ShutdownSucceeded) => {
                Some(Self::ShuttingDown)
            }
            (Self::ShutdownPending, ClientTransition::ShutdownFailed) => Some(Self::Running),
            (Self::ShuttingDown, ClientTransition::Exit) => Some(Self::Exited),
            (Self::Exited | Self::Disconnected, ClientTransition::Disconnect) => None,
            (_, ClientTransition::Disconnect) => Some(Self::Disconnected),
            _ => None,
        }
    }

    fn permits(self, work: ClientWork) -> bool {
        match work {
            ClientWork::Outbound => self == Self::Running,
            ClientWork::Reverse => matches!(self, Self::Running | Self::ShutdownPending),
        }
    }
}

#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_lifecycle_sequence(data: &[u8]) {
    let mut phase = ClientPhase::Initializing;

    for byte in data {
        let before = phase;
        let transition = match byte % 6 {
            0 => ClientTransition::Initialized,
            1 => ClientTransition::BeginShutdown,
            2 => ClientTransition::ShutdownSucceeded,
            3 => ClientTransition::ShutdownFailed,
            4 => ClientTransition::Exit,
            _ => ClientTransition::Disconnect,
        };

        if let Some(next) = phase.transition(transition) {
            phase = next;
        }

        // Work admission is part of the lifecycle contract and must remain a
        // total operation in every state reached by arbitrary peer sequences.
        let _ = phase.permits(ClientWork::Outbound);
        let _ = phase.permits(ClientWork::Reverse);

        if matches!(before, ClientPhase::Exited | ClientPhase::Disconnected) {
            assert_eq!(phase, before, "terminal lifecycle state changed");
        }
    }
}

struct ClientLifecycle {
    phase: Mutex<ClientPhase>,
    protocol: ProtocolControl<ClientHandle, ClientCloseCause>,
}

impl ClientLifecycle {
    fn mark_running(&self) {
        self.transition("initialize", ClientTransition::Initialized)
            .expect("initialization completes only from the initializing phase");
    }

    fn ensure_running(&self, operation: &'static str) -> std::result::Result<(), ClientError> {
        let phase = *self.phase.lock().unwrap();
        if phase.permits(ClientWork::Outbound) && !is_reserved_reverse_method(operation) {
            Ok(())
        } else {
            Err(Self::invalid(operation, phase))
        }
    }

    fn begin_shutdown(&self) -> std::result::Result<(), ClientError> {
        self.transition("shutdown", ClientTransition::BeginShutdown)
    }

    fn finish_shutdown(&self, result: &std::result::Result<(), ClientError>) {
        let transition = if result.is_ok() {
            ClientTransition::ShutdownSucceeded
        } else {
            ClientTransition::ShutdownFailed
        };
        if self.transition("shutdown", transition).is_ok() && result.is_ok() {
            self.protocol.successful_shutdown();
        }
    }

    fn begin_exit(&self) -> std::result::Result<(), ClientError> {
        self.transition("exit", ClientTransition::Exit)
    }

    fn disconnect(&self) -> bool {
        self.transition("disconnect", ClientTransition::Disconnect)
            .is_ok()
    }

    fn rejects_reverse_work(&self) -> bool {
        !self.phase.lock().unwrap().permits(ClientWork::Reverse)
    }

    fn transition(
        &self,
        operation: &'static str,
        transition: ClientTransition,
    ) -> std::result::Result<(), ClientError> {
        let mut phase = self.phase.lock().unwrap();
        let current = *phase;
        if let Some(next) = current.transition(transition) {
            *phase = next;
            Ok(())
        } else {
            Err(Self::invalid(operation, current))
        }
    }

    fn invalid(operation: &'static str, phase: ClientPhase) -> ClientError {
        ClientError::InvalidLifecycle {
            operation,
            state: phase.as_str(),
        }
    }
}

/// The Client endpoint's own reasons to close. Reader, writer, and
/// required-admission failures are the session's [`SessionEnd`] variants.
#[derive(Debug)]
enum ClientCloseCause {
    Exit,
    Disconnect,
    InitializeFailed,
}

impl EndpointCause for ClientCloseCause {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::Disconnect => "disconnect",
            Self::InitializeFailed => "initialize_failed",
        }
    }
}

/// Map the selected ending onto what serving the connection returns.
fn into_result(end: SessionEnd<ClientCloseCause>) -> Result<Outcome> {
    match end {
        SessionEnd::Endpoint(ClientCloseCause::Exit) => Ok(Outcome::Exit { code: 0 }),
        SessionEnd::Endpoint(ClientCloseCause::Disconnect) | SessionEnd::ReaderEof => {
            Ok(Outcome::TransportClosed)
        }
        SessionEnd::ReaderFailed(error) => Err(Error::Transport(error)),
        SessionEnd::WriterFailed => Ok(Outcome::WriterFailed),
        SessionEnd::Endpoint(ClientCloseCause::InitializeFailed) => Ok(Outcome::InitializeFailed),
    }
}

/// Why initialization stopped short of a running connection.
enum InitializeFailure {
    /// The `initialize` request itself failed.
    Request(Error),
    /// The session closed while `initialize` was pending.
    Closed,
}

struct ClientEngine<R> {
    request_handlers: HashMap<&'static str, ReverseHandler>,
    notification_handlers: HashMap<&'static str, ReverseNotificationHandler>,
    progress: ClientProgressRegistry,
    protocol: ProtocolSession<R, ClientHandle, ClientCloseCause>,
    peer: ClientHandle,
    trace: ConnectionTrace,
    lifecycle: Arc<ClientLifecycle>,
}

impl<R: Runtime> ClientEngine<R> {
    fn server_handle(&self) -> ServerHandle {
        ServerHandle {
            inner: self.peer.clone(),
            lifecycle: Arc::clone(&self.lifecycle),
            progress: self.progress.clone(),
        }
    }

    /// Send `initialize` and read until its response, refusing every inbound
    /// request meanwhile.
    async fn initialize<Rd>(
        &mut self,
        reader: &mut Rd,
        params: InitializeParams,
    ) -> std::result::Result<(), InitializeFailure>
    where
        Rd: TransportReader,
    {
        let peer = self.peer.clone();
        let mut pending = Box::pin(peer.request::<Initialize>(params));
        loop {
            // Initialization must observe the same writer/admission failures
            // as the running connection, even if its read half stays open.
            let event = match futures_util::future::select(
                pending,
                Box::pin(self.protocol.next_event(reader)),
            )
            .await
            {
                futures_util::future::Either::Left((result, _)) => {
                    return result
                        .map(drop)
                        .map_err(|error| InitializeFailure::Request(error.into()));
                }
                futures_util::future::Either::Right((event, still_pending)) => {
                    pending = still_pending;
                    event
                }
            };
            match event {
                SessionEvent::Closed => return Err(InitializeFailure::Closed),
                SessionEvent::Request(request) => {
                    let error = if request.method() == "initialize" {
                        LspError::invalid_request("duplicate initialize")
                    } else {
                        LspError::ServerNotInitialized
                    };
                    request.respond(Err(error));
                }
                SessionEvent::Notification { method, .. } => {
                    debug!(%method, "notification during client initialization ignored");
                }
            }
        }
    }

    /// Close a connection whose initialization failed and select the error
    /// `connect` returns.
    async fn fail_initialize(&mut self, failure: InitializeFailure) -> Error {
        match failure {
            InitializeFailure::Request(error) => {
                self.protocol
                    .request_close(ClientCloseCause::InitializeFailed);
                self.protocol.finish().await;
                error
            }
            InitializeFailure::Closed => match self.protocol.finish().await {
                SessionEnd::ReaderEof => Error::Transport(TransportError::Closed),
                SessionEnd::ReaderFailed(error) => Error::Transport(error),
                SessionEnd::WriterFailed | SessionEnd::Endpoint(_) => {
                    ClientError::ConnectionClosed.into()
                }
            },
        }
    }

    async fn serve<Rd>(mut self, mut reader: Rd) -> Result<Outcome>
    where
        Rd: TransportReader,
    {
        loop {
            match self.protocol.next_event(&mut reader).await {
                SessionEvent::Request(request) => self.dispatch_request(request),
                SessionEvent::Notification { method, params } => {
                    self.dispatch_notification(&method, params)
                }
                SessionEvent::Closed => break,
            }
        }
        self.lifecycle.disconnect();
        into_result(self.protocol.finish().await)
    }

    fn dispatch_request(&mut self, request: AdmittedRequest) {
        if self.lifecycle.rejects_reverse_work() {
            request.respond(Err(LspError::invalid_request(
                "invalid request after shutdown",
            )));
            return;
        }
        if request.method() == "initialize" {
            request.respond(Err(LspError::invalid_request("duplicate initialize")));
            return;
        }
        let Some(handler) = self.request_handlers.get(request.method()).cloned() else {
            let method = request.method().to_string();
            request.respond(Err(LspError::MethodNotFound(method)));
            return;
        };
        let params = match decode_value(request.params()) {
            Ok(params) => params,
            Err(error) => {
                request.respond(Err(error));
                return;
            }
        };
        let ctx = ClientContext::for_request(
            request.id().clone(),
            request.span().clone(),
            self.server_handle(),
        );
        let cancellation = request.cancellation();
        let call = move |timeout: HandlerTimeout| {
            timeout.arm();
            async move {
                match handler(ctx, params, cancellation).await {
                    Ok(value) => ServiceResult::Response(value),
                    Err(error) => ServiceResult::Error(error),
                }
            }
        };
        if request.method() != WorkDoneProgressCreate::METHOD {
            self.protocol.spawn_request(request, call);
            return;
        }
        // A created token is committed only by the response that reports
        // success; every other ending releases it for a retry.
        let create = match serde_json::from_slice::<WorkDoneProgressCreateParams>(request.params())
        {
            Ok(create) => create,
            Err(error) => {
                request.respond(Err(LspError::invalid_params(error)));
                return;
            }
        };
        if !self.progress.try_reserve_create(create.token.clone()) {
            request.respond(Err(LspError::invalid_params(
                "duplicate work-done progress token",
            )));
            return;
        }
        let progress = self.progress.clone();
        let token = create.token;
        self.protocol
            .spawn_request_with_claim(request, call, move |settled| {
                let outcome = match settled {
                    Settled::Claimed { succeeded: true } => CreateOutcome::Succeeded,
                    Settled::Claimed { succeeded: false } | Settled::Lost => CreateOutcome::Failed,
                };
                progress.finish_create(&token, outcome);
            });
    }

    fn dispatch_notification(&mut self, method: &str, params: bytes::Bytes) {
        if self.lifecycle.rejects_reverse_work() {
            debug!(%method, "notification after client shutdown ignored");
            return;
        }
        let mut params = match decode_value(&params) {
            Ok(params) => params,
            Err(error) => {
                debug!(%method, %error, "server notification with malformed params ignored");
                return;
            }
        };
        let progress_delivery = if method == Progress::METHOD {
            let (Ok(Some(token)), Some(value)) =
                (request_token(&params, "token"), params.get_mut("value"))
            else {
                debug!(%method, "server progress with malformed params ignored");
                return;
            };
            let Some(delivery) = self.progress.accept(&token, value) else {
                return;
            };
            Some(delivery)
        } else {
            None
        };
        let Some((&method, handler)) = self.notification_handlers.get_key_value(method) else {
            debug!(%method, "unregistered server notification ignored");
            return;
        };
        let handler = Arc::clone(handler);
        let span = self.trace.notification_span(method);
        let ctx = ClientContext::for_notification(span.clone(), self.server_handle());
        self.protocol.spawn_notification(
            method,
            async move {
                let _progress_order = match progress_delivery {
                    Some(delivery) => Some(delivery.wait().await),
                    None => None,
                };
                if let Err(error) = handler(ctx, params).await {
                    debug!(%method, %error, "server notification with malformed params ignored");
                }
            }
            .instrument(span),
        );
    }
}

fn is_reserved_reverse_method(method: &str) -> bool {
    matches!(
        method,
        "initialize" | "initialized" | "shutdown" | "exit" | "$/cancelRequest"
    )
}

#[allow(deprecated)]
fn initialize_params(
    capabilities: ClientCapabilities,
    client_info: Option<ClientInfo>,
    initialization_options: Option<Value>,
) -> InitializeParams {
    InitializeParams {
        process_id: None,
        root_path: None,
        root_uri: None,
        initialization_options,
        capabilities,
        trace: None,
        workspace_folders_initialize_params: Default::default(),
        client_info,
        locale: None,
        work_done_progress_params: WorkDoneProgressParams::default(),
    }
}
