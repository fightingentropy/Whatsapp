//! Independent server for the standalone Cargo harness only.
use super::*;
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
    },
    service::RequestContext,
};
use std::sync::Arc;

/// Runs a headless command, printing only JSON (or MCP) to stdout.
pub fn run_cli(command: CliCommand) -> anyhow::Result<()> {
    let CliCommand::Agent(args) = command;
    let dirs = args
        .data_dir
        .as_deref()
        .map_or_else(AppDirs::discover, AppDirs::under);
    if matches!(args.command, AgentCommand::Mcp) {
        return serve(dirs);
    }
    let result = match args.command {
        AgentCommand::Tools => Ok(json!({"instructions": INSTRUCTIONS, "tools": tools()})),
        AgentCommand::Status => execute(&dirs, "status", json!({})).map(|r| r.value),
        AgentCommand::Call { tool, arguments } => {
            if arguments.len() > 16 * 1024 {
                Err(Failure::invalid())
            } else {
                serde_json::from_str(&arguments)
                    .map_err(|_| Failure::invalid())
                    .and_then(|arguments| execute(&dirs, &tool, arguments))
                    .map(|r| r.value)
            }
        }
        AgentCommand::Mcp => unreachable!(),
    };
    match result {
        Ok(value) => println!("{}", serde_json::to_string(&value)?),
        Err(error) => {
            println!("{}", error.value());
            anyhow::bail!("agent query failed");
        }
    }
    Ok(())
}

fn serve(dirs: AppDirs) -> anyhow::Result<()> {
    let result = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(async {
            Server {
                dirs,
                gate: Arc::new(tokio::sync::Semaphore::new(1)),
            }
            .serve(rmcp::transport::stdio())
            .await?
            .waiting()
            .await?;
            anyhow::Ok(())
        });
    // Errors may contain request payloads; never print them to logs/stderr.
    if result.is_err() {
        eprintln!("Whatsapp agent transport closed with an error.");
    }
    result
}

fn definition<T: JsonSchema>(name: &'static str, description: &'static str) -> Tool {
    let schema = schemars::schema_for!(T)
        .to_value()
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut tool = Tool::new(name, description, schema);
    tool.annotations = Some(
        ToolAnnotations::new()
            .read_only(true)
            .destructive(false)
            .idempotent(true)
            .open_world(false),
    );
    tool
}

pub(super) fn tools() -> Vec<Tool> {
    let mut tools = vec![
        definition::<Empty>(
            "status",
            "Check whether the local archive is available and its newest message time. This is not a live connection or complete-history guarantee.",
        ),
        definition::<ChatQuery>(
            "list_chats",
            "Find local chats by name or ID, including archived chats. Returns IDs, names, kind, unread count and cursor; no read receipts.",
        ),
        definition::<MessageQuery>(
            "read_messages",
            "Read a chat's locally archived messages with sender names, timestamps, structured content, replies and attachment availability. Requires chat_id; omit query. Each newest-first page is returned in chronological order. Follow next_cursor for older pages.",
        ),
        definition::<MessageQuery>(
            "search_messages",
            "Search literal text in messages, captions, document filenames, poll questions, contact and location names. Requires query; optionally filter by chat_id and dates. Results newest first. ASCII case-insensitive. Does not search inside attachments.",
        ),
        definition::<MessageKey>(
            "get_message",
            "Read one archived message by exact chat and message ID, for example to resolve a quoted reply. Does not change unread status.",
        ),
        definition::<AttachmentQuery>(
            "read_attachment",
            "Read a downloaded attachment belonging to an archived message. Returns PDF page text, UTF-8 text, or an image block for supported images up to 4 MiB. Other media return a validated local file path, without transcription. PDFs support page and character paging. Missing media must be downloaded in Whatsapp first. Never follows posted links.",
        ),
    ];
    // Both tools share a query implementation, but discovery must expose their
    // different required arguments so clients do not have to infer them.
    for tool in &mut tools {
        if tool.name == "read_messages" || tool.name == "search_messages" {
            let schema = Arc::make_mut(&mut tool.input_schema);
            let field = if tool.name == "read_messages" {
                "chat_id"
            } else {
                "query"
            };
            schema.insert("required".into(), json!([field]));
            schema["properties"][field]["type"] = json!("string");
            if tool.name == "read_messages" {
                schema
                    .get_mut("properties")
                    .and_then(Value::as_object_mut)
                    .unwrap()
                    .remove("query");
            }
        }
    }
    tools
}

struct Server {
    dirs: AppDirs,
    gate: Arc<tokio::sync::Semaphore>,
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("whatsapp", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools().into_iter().find(|tool| tool.name == name)
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, McpError> {
        Ok(ListToolsResult {
            tools: tools(),
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, McpError> {
        let dirs = self.dirs.clone();
        let permit = self
            .gate
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| McpError::internal_error("Archive reader unavailable", None))?;
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let args = Value::Object(request.arguments.unwrap_or_default());
            execute(&dirs, &request.name, args)
        })
        .await;
        let reply = match result {
            Ok(Ok(reply)) => {
                let mut result = CallToolResult::structured(reply.value);
                if let Some((data, mime)) = reply.image {
                    result
                        .content
                        .push(rmcp::model::ContentBlock::image(data, mime));
                }
                result
            }
            Ok(Err(error)) => CallToolResult::structured_error(error.value()),
            Err(_) => CallToolResult::structured_error(
                Failure::new("reader_failed", "Could not complete this local read.").value(),
            ),
        };
        Ok(reply.into())
    }
}
