//! The headless desktop bridge. Transport owns framing, argument schemas and
//! responses. Dune consumes one request at a time and selects a read operation
//! and bound search values. It never receives a database handle.
use super::*;
use std::{io::Write, sync::mpsc, thread};

/// Only these operations can be selected by the desktop program.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Read {
    Invalid,
    Unknown,
    Status,
    Chats,
    Messages,
    Search,
    Message,
    Attachment,
}

impl Read {
    // Reference path for the standalone CLI and the transport's tests.
    pub(super) fn named(name: &str) -> Self {
        match name {
            "status" => Self::Status,
            "list_chats" => Self::Chats,
            "read_messages" => Self::Messages,
            "search_messages" => Self::Search,
            "get_message" => Self::Message,
            "read_attachment" => Self::Attachment,
            _ => Self::Unknown,
        }
    }
}

pub(super) struct Pattern {
    pub(super) literal: String,
    pub(super) trigram: Option<String>,
}

impl Pattern {
    pub(super) fn messages(query: &str) -> Self {
        let lower = query.to_ascii_lowercase();
        Self {
            literal: store::like(&lower),
            trigram: (lower.chars().count() >= 3)
                .then(|| format!("\"{}\"", lower.replace('"', "\"\""))),
        }
    }
}

pub(super) struct Pending {
    tool: String,
    arguments: String,
    answer: Option<mpsc::SyncSender<Result<Reply>>>,
}

pub(super) type Route = mpsc::SyncSender<Pending>;

fn unavailable() -> Failure {
    Failure::new("reader_failed", "Could not complete this local read.")
}

// Called on the same bounded blocking worker as the standalone reader. Keep
// the permit until a response is ready. At most one request waits on Dune.
pub(super) fn forward(route: &Route, tool: &str, args: Value) -> Result<Reply> {
    let (answer, result) = mpsc::sync_channel(1);
    route
        .send(Pending {
            tool: tool.to_owned(),
            arguments: serde_json::to_string(&args).map_err(|_| Failure::invalid())?,
            answer: Some(answer),
        })
        .map_err(|_| unavailable())?;
    result.recv().map_err(|_| unavailable())?
}

/// Drives the existing stdio transport without constructing a desktop session.
pub struct Reader {
    dirs: AppDirs,
    inbox: Option<mpsc::Receiver<Pending>>,
    transport: Option<thread::JoinHandle<anyhow::Result<()>>>,
    pending: Option<Pending>,
    tools: bool,
    failed: bool,
}

pub enum Event {
    Query,
    Discovery,
    Exit(bool),
}

impl Reader {
    pub fn open(command: CliCommand) -> Self {
        let CliCommand::Agent(args) = command;
        let dirs = args
            .data_dir
            .as_deref()
            .map_or_else(AppDirs::discover, AppDirs::under);
        let mut this = Self {
            dirs,
            inbox: None,
            transport: None,
            pending: None,
            tools: false,
            failed: false,
        };
        match args.command {
            AgentCommand::Status => {
                this.pending = Some(Pending {
                    tool: "status".into(),
                    arguments: "{}".into(),
                    answer: None,
                })
            }
            AgentCommand::Tools => this.tools = true,
            AgentCommand::Call { tool, arguments } => {
                this.pending = Some(Pending {
                    tool,
                    arguments,
                    answer: None,
                })
            }
            AgentCommand::Mcp => {
                let (route, inbox) = mpsc::sync_channel(1);
                let root = this.dirs.clone();
                this.inbox = Some(inbox);
                this.transport = Some(thread::spawn(move || serve(root, Some(route))));
            }
        }
        this
    }

    pub fn receive(&mut self) -> Event {
        if self.tools {
            return Event::Discovery;
        }
        if self.pending.is_none()
            && let Some(inbox) = &self.inbox
        {
            self.pending = inbox.recv().ok();
        }
        if self.pending.is_some() {
            return Event::Query;
        }
        if let Some(worker) = self.transport.take() {
            self.failed |= !matches!(worker.join(), Ok(Ok(())));
        }
        Event::Exit(self.failed)
    }

    pub fn input(&self, arguments: bool) -> &str {
        self.pending
            .as_ref()
            .map_or("", |p| if arguments { &p.arguments } else { &p.tool })
    }

    fn output(&mut self, value: &Value) {
        self.failed |= writeln!(std::io::stdout().lock(), "{value}").is_err();
    }

    pub fn discover(&mut self) {
        if std::mem::take(&mut self.tools) {
            self.output(&json!({"instructions":INSTRUCTIONS,"tools":tools()}));
        }
    }

    /// Patterns are data bound to fixed statements and cannot specify SQL.
    /// The underlying reader still enforces the full typed schema, path,
    /// cursor, byte, row and time limits independently of the frontend.
    pub fn respond(&mut self, operation: Read, literal: &str, trigram: &str) {
        let Some(p) = self.pending.take() else { return };
        let result =
            if p.arguments.len() > 16 * 1024 || literal.len() > 1026 || trigram.len() > 1026 {
                Err(Failure::invalid())
            } else {
                serde_json::from_str::<Value>(&p.arguments)
                    .map_err(|_| Failure::invalid())
                    .and_then(|args| {
                        #[cfg(feature = "demo")]
                        if operation != Read::Invalid {
                            assert_eq!(operation, Read::named(&p.tool));
                            if let Some(query) = args.get("query").and_then(Value::as_str) {
                                if operation == Read::Chats {
                                    assert_eq!(literal, store::like(query))
                                }
                                if operation == Read::Search {
                                    let original = Pattern::messages(query);
                                    assert_eq!(original.literal, literal);
                                    assert_eq!(
                                        original.trigram.as_deref().unwrap_or_default(),
                                        trigram
                                    );
                                }
                            }
                        }
                        let pattern = Pattern {
                            literal: literal.to_owned(),
                            trigram: (!trigram.is_empty()).then(|| trigram.to_owned()),
                        };
                        read(&self.dirs, operation, args, Some(&pattern))
                    })
            };
        if let Some(answer) = p.answer {
            let _ = answer.send(result);
        } else {
            match result {
                Ok(reply) => self.output(&reply.value),
                Err(err) => {
                    self.failed = true;
                    self.output(&err.value())
                }
            }
        }
    }
}
