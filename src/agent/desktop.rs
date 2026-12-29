//! Typed read-only archive boundary for the desktop program.
//! Blood owns the request queue, stdio protocol and tool responses.
use super::*;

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

#[cfg(any(feature = "standalone", feature = "demo", test))]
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

pub struct Reader(AppDirs);

pub enum Command {
    Call(String, String),
    Tools,
    Mcp,
}

pub struct Query {
    pub operation: Read,
    pub tool: String,
    pub arguments: String,
    pub literal: String,
    pub trigram: String,
}

pub struct Answer {
    pub json: String,
    pub image: Option<(String, String)>,
    pub failed: bool,
}

impl Reader {
    pub fn open(command: CliCommand) -> (Self, Command) {
        let CliCommand::Agent(args) = command;
        let dirs = args
            .data_dir
            .as_deref()
            .map_or_else(AppDirs::discover, AppDirs::under);
        let command = match args.command {
            AgentCommand::Status => Command::Call("status".into(), "{}".into()),
            AgentCommand::Tools => Command::Tools,
            AgentCommand::Call { tool, arguments } => Command::Call(tool, arguments),
            AgentCommand::Mcp => Command::Mcp,
        };
        (Self(dirs), command)
    }

    pub fn answer(&self, query: Query) -> Answer {
        match self.execute(query) {
            Ok(reply) => Answer {
                json: reply.value.to_string(),
                image: reply.image,
                failed: false,
            },
            Err(error) => Answer {
                json: error.value().to_string(),
                image: None,
                failed: true,
            },
        }
    }

    /// Patterns are bound to fixed statements. The archive independently
    /// enforces type, cursor, row, byte, time and attachment constraints.
    fn execute(&self, query: Query) -> Result<Reply> {
        let Query {
            operation,
            tool: _tool,
            arguments,
            literal,
            trigram,
        } = query;
        if arguments.len() > 16 * 1024 || literal.len() > 1026 || trigram.len() > 1026 {
            return Err(Failure::invalid());
        }
        let args: Value = serde_json::from_str(&arguments).map_err(|_| Failure::invalid())?;
        #[cfg(feature = "demo")]
        if operation != Read::Invalid {
            assert_eq!(operation, Read::named(&_tool));
            if let Some(query) = args.get("query").and_then(Value::as_str) {
                if operation == Read::Chats {
                    assert_eq!(literal, store::like(query));
                }
                if operation == Read::Search {
                    let original = Pattern::messages(query);
                    assert_eq!(original.literal, literal);
                    assert_eq!(original.trigram.as_deref().unwrap_or_default(), trigram);
                }
            }
        }
        let pattern = Pattern {
            literal,
            trigram: (!trigram.is_empty()).then_some(trigram),
        };
        read(&self.0, operation, args, Some(&pattern))
    }
}
