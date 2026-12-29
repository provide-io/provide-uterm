// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The MCP server around the tools.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use provide_telemetry::get_logger;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer, ServerInitializeError};
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::{ErrorData, ServerHandler, ServiceExt};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Semaphore;

use super::args::input_schema;
use super::auth::{Authorization, McpPrincipal};
use super::dispatch::{ObjectBodies, Toolbox};
use super::policy::Role;
use super::tools::{self, ToolSpec, TOOLS};
use super::McpError;
use crate::client::secrets::Secrets;
use crate::client::{
    ClientError, HijackClient, HttpTransport, ReqwestTransport, DEFAULT_ENTITY_PREFIX,
};

const LOGGER: &str = "uterm.mcp";
/// The name the server introduces itself with.
const SERVER_NAME: &str = "uterm";

/// Largest message accepted from the peer. The longest arguments fit.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// Most tool calls in progress at once; more are refused.
pub const MAX_CONCURRENT_CALLS: usize = 64;
/// Largest response accepted from the provide-uterm server.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// Request deadline: longer than the longest wait a tool may ask for (30 s).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);

/// What to serve, and as whom.
#[derive(Clone)]
pub struct Config {
    /// Root URL of the provide-uterm server.
    pub base_url: String,
    /// Path prefix of the worker routes.
    pub entity_prefix: String,
    /// Sent with every request. `X-Uterm-Principal` and `X-Uterm-Role` also
    /// name the caller, unless `default_principal` does.
    pub headers: Vec<(String, String)>,
    /// The caller's role when nothing else names one.
    pub default_role: Role,
    /// The caller, whatever the headers say.
    pub default_principal: Option<McpPrincipal>,
    /// Lets `session_create` name hosts in private ranges. Loopback and
    /// link-local stay refused.
    pub allow_private_hosts: bool,
}

/// Header values and the URL, which may hold a password, are left out.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("Config")
            .field("entity_prefix", &self.entity_prefix)
            .field("headers", &headers)
            .field("default_role", &self.default_role)
            .field("default_principal", &self.default_principal)
            .field("allow_private_hosts", &self.allow_private_hosts)
            .finish_non_exhaustive()
    }
}

impl Config {
    /// The defaults for the server at `base_url`: an operator, no headers.
    /// Admin has to be asked for, since the caller is a model.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            entity_prefix: DEFAULT_ENTITY_PREFIX.to_owned(),
            headers: Vec::new(),
            default_role: Role::Operator,
            default_principal: None,
            allow_private_hosts: false,
        }
    }

    /// Authenticates with `Authorization: Bearer <token>`.
    #[must_use]
    pub fn bearer_token(mut self, token: &str) -> Self {
        self.headers
            .push(("Authorization".to_owned(), format!("Bearer {token}")));
        self
    }

    /// Adds a header written `name: value`, as on a command line. One without
    /// a name is skipped.
    ///
    /// # Errors
    ///
    /// [`McpError::MalformedHeader`] when there is no colon.
    pub fn header_line(mut self, line: &str) -> Result<Self, McpError> {
        let (name, value) = line.split_once(':').ok_or(McpError::MalformedHeader)?;
        if !name.trim().is_empty() {
            self.headers
                .push((name.trim().to_owned(), value.trim().to_owned()));
        }
        Ok(self)
    }

    fn principal(&self) -> McpPrincipal {
        self.default_principal
            .clone()
            .or_else(|| McpPrincipal::from_headers(&self.headers))
            .unwrap_or_else(|| McpPrincipal::new("local", [self.default_role.as_str()]))
    }
}

/// The MCP server. Clones share one client and one concurrency bound.
#[derive(Clone)]
pub struct McpServer(Arc<Shared>);

struct Shared {
    toolbox: Toolbox,
    secrets: Secrets,
    calls: Semaphore,
}

impl fmt::Debug for McpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpServer")
            .field("client", &self.0.toolbox.client)
            .field("auth", &self.0.toolbox.auth)
            .finish_non_exhaustive()
    }
}

impl McpServer {
    /// A server controlling the one `config` names. Nothing is sent yet.
    ///
    /// # Errors
    ///
    /// [`McpError::Client`] when the URL, prefix or a header is malformed.
    pub fn new(config: &Config) -> Result<Self, McpError> {
        let transport = ReqwestTransport::new().map_err(ClientError::from)?;
        Self::with_transport(config, transport)
    }

    /// As [`new`](Self::new), sending through `transport`.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub fn with_transport(
        config: &Config,
        transport: impl HttpTransport + 'static,
    ) -> Result<Self, McpError> {
        let mut client = HijackClient::builder(&config.base_url)
            .entity_prefix(&config.entity_prefix)
            .timeout(REQUEST_TIMEOUT)
            .transport(ObjectBodies(transport))
            .max_response_bytes(MAX_RESPONSE_BYTES);
        for (name, value) in &config.headers {
            client = client.header(name, value);
        }
        Ok(Self(Arc::new(Shared {
            toolbox: Toolbox {
                client: client.build()?,
                auth: Authorization {
                    default_principal: config.principal(),
                },
                allow_private_hosts: config.allow_private_hosts,
            },
            secrets: Secrets::collect(&config.base_url, &config.headers),
            calls: Semaphore::new(MAX_CONCURRENT_CALLS),
        })))
    }

    /// The tools as published.
    #[must_use]
    pub fn tools() -> Vec<Tool> {
        TOOLS.iter().map(definition).collect()
    }

    /// Calls a tool. `identity` is the subject a transport authenticated; its
    /// roles are the default principal's. Standard input authenticates nobody.
    ///
    /// Whatever goes wrong is in the result, which holds one JSON object, or
    /// a message when `is_error` is set.
    pub async fn call(
        &self,
        identity: Option<&str>,
        tool: &str,
        arguments: Map<String, Value>,
    ) -> CallToolResult {
        let Some(spec) = tools::find(tool) else {
            let name: String = tool.chars().take(64).collect();
            return self.failure(format!("Unknown tool: {name}"));
        };
        let Ok(_permit) = self.0.calls.try_acquire() else {
            return self.failure(format!(
                "Error executing tool {tool}: more than {MAX_CONCURRENT_CALLS} calls in progress"
            ));
        };
        match self.0.toolbox.call(spec, identity, arguments).await {
            Ok(object) => render(self.0.secrets.mask_object(object)),
            Err(error) => self.failure(format!("Error executing tool {tool}: {error}")),
        }
    }

    fn failure(&self, message: String) -> CallToolResult {
        CallToolResult::error(vec![ContentBlock::text(self.0.secrets.mask_text(message))])
    }

    /// Serves one session over a byte stream of newline-delimited JSON-RPC
    /// messages, until it ends or the peer goes away.
    ///
    /// # Errors
    ///
    /// [`McpError::Session`] when the session was not opened correctly or did
    /// not end in order. Closing the stream is in order at any time.
    pub async fn serve<R, W>(self, read: R, write: W) -> Result<(), McpError>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let transport =
            AsyncRwTransport::new_server(read, write).with_max_line_length(MAX_MESSAGE_BYTES);
        let running = match ServiceExt::serve(self, transport).await {
            Ok(running) => running,
            Err(error) => return initialize_failure(&error),
        };
        get_logger(Some(LOGGER)).info("mcp session opened");
        running
            .waiting()
            .await
            .map_err(|_| McpError::Session("the session task failed"))?;
        get_logger(Some(LOGGER)).info("mcp session closed");
        Ok(())
    }
}

/// The library's error quotes the peer's message, which may hold anything, so
/// only its kind is kept.
fn initialize_failure(error: &ServerInitializeError) -> Result<(), McpError> {
    Err(McpError::Session(match error {
        ServerInitializeError::ConnectionClosed(_) => return Ok(()),
        ServerInitializeError::ExpectedInitializeRequest(_) => "expected an initialize request",
        ServerInitializeError::TransportError { .. } => "the transport failed",
        ServerInitializeError::Cancelled => "cancelled",
        _ => "initialization failed",
    }))
}

fn definition(spec: &ToolSpec) -> Tool {
    let output = json!({
        "additionalProperties": true,
        "title": format!("{}DictOutput", spec.name),
        "type": "object",
    });
    let schema = Arc::new(input_schema(spec.name, spec.params));
    let tool = Tool::new(spec.name, spec.description, schema);
    match output {
        Value::Object(output) => tool.with_raw_output_schema(Arc::new(output)),
        _ => tool,
    }
}

/// The object as text, for the model, and as structured content.
fn render(object: Map<String, Value>) -> CallToolResult {
    let value = Value::Object(object);
    let mut result = CallToolResult::success(vec![ContentBlock::text(format!("{value:#}"))]);
    result.structured_content = Some(value);
    result
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
    }

    fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListToolsResult, ErrorData>> {
        std::future::ready(Ok(ListToolsResult::with_all_items(Self::tools())))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools::find(name).map(definition)
    }

    /// Dropping the call when the peer cancels it aborts its request.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = request.arguments.unwrap_or_default();
        tokio::select! {
            result = self.call(None, &request.name, arguments) => Ok(result.into()),
            () = context.ct.cancelled() => Err(ErrorData::internal_error("cancelled", None)),
        }
    }
}

/// Serves `config` over standard input and output until the peer closes them.
///
/// # Errors
///
/// As [`McpServer::new`] and [`McpServer::serve`].
pub async fn run(config: &Config) -> Result<(), McpError> {
    let (stdin, stdout) = rmcp::transport::stdio();
    McpServer::new(config)?.serve(stdin, stdout).await
}
