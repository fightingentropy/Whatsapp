//! Raw stdio and a single bounded read worker. The Blood frontend frames the
//! input stream, schedules calls and emits complete lines. No App, worker for
//! the linked account, writable Archive or network is constructed here.
use std::{
    cell::RefCell,
    io::{self, Read as _, Write},
    sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel},
    thread,
};
use whatsapp::agent::{
    CliCommand, INSTRUCTIONS,
    desktop::{Answer, Command, Query, Read, Reader},
};

thread_local! { static PORT:RefCell<Option<Port>>=const{RefCell::new(None)}; }

struct Port {
    command: Command,
    direct: Option<Reader>,
    stream: Option<Stream>,
    chunk: Vec<u8>,
    reply: Option<Answer>,
}

struct Stream {
    input: Receiver<Vec<u8>>,
    work: SyncSender<Query>,
    done: Receiver<Answer>,
    ready: Receiver<()>,
}

impl Stream {
    fn open(reader: Reader) -> Self {
        // Wakeups can coalesce. Always inspect both channels before sleeping.
        // One raw chunk can wait while a database read runs, even if the
        // client is blocked waiting for a response before its next write.
        let (wake, ready) = sync_channel(1);
        let (send, input) = sync_channel(1);
        let signal = wake.clone();
        thread::spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut bytes = vec![0; 16 * 1024];
                let n = match stdin.read(&mut bytes) {
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => 0,
                };
                bytes.truncate(n);
                if send.send(bytes).is_err() {
                    break;
                }
                let _ = signal.try_send(());
                if n == 0 {
                    break;
                }
            }
        });
        let (work, jobs) = sync_channel(1);
        let (results, done) = sync_channel(1);
        thread::spawn(move || {
            for job in jobs {
                if results.send(reader.answer(job)).is_err() {
                    break;
                }
                let _ = wake.try_send(());
            }
        });
        Self {
            input,
            work,
            done,
            ready,
        }
    }
}

pub fn prepare(command: CliCommand) -> u32 {
    let (reader, command) = Reader::open(command);
    let (direct, stream) = match command {
        Command::Mcp => (None, Some(Stream::open(reader))),
        _ => (Some(reader), None),
    };
    PORT.with(|slot| {
        *slot.borrow_mut() = Some(Port {
            command,
            direct,
            stream,
            chunk: Vec::new(),
            reply: None,
        })
    });
    254
}

impl Port {
    fn receive(&mut self, mode: u64) -> u64 {
        if mode == 0 {
            return match self.command {
                Command::Call(..) => 2,
                Command::Tools => 3,
                Command::Mcp => 4,
            };
        }
        let Some(stream) = &self.stream else { return 1 };
        self.reply = None;
        loop {
            let answer = if mode == 2 {
                // The frontend has paused input for backpressure or EOF.
                stream.done.recv().map_err(|_| TryRecvError::Disconnected)
            } else {
                stream.done.try_recv()
            };
            match answer {
                Ok(answer) => {
                    let kind = if answer.failed { 7 } else { 6 };
                    self.reply = Some(answer);
                    return kind;
                }
                Err(TryRecvError::Disconnected) => return 1,
                Err(TryRecvError::Empty) => {}
            }
            match stream.input.try_recv() {
                Ok(bytes) => {
                    self.chunk = bytes;
                    return if self.chunk.is_empty() { 0 } else { 5 };
                }
                Err(TryRecvError::Disconnected) => return 0,
                Err(TryRecvError::Empty) => {}
            }
            if stream.ready.recv().is_err() {
                return 1;
            }
        }
    }

    fn data(&self, field: u64) -> &[u8] {
        let reply = self.reply.as_ref();
        let image = reply.and_then(|r| r.image.as_ref());
        match (field, &self.command) {
            (0, Command::Call(name, _)) => name.as_bytes(),
            (1, Command::Call(_, args)) => args.as_bytes(),
            (2, _) => &self.chunk,
            (3, _) => reply.map_or(&[], |r| r.json.as_bytes()),
            (4, _) => image.map_or(&[], |r| r.0.as_bytes()),
            (5, _) => image.map_or(&[], |r| r.1.as_bytes()),
            (6, _) => env!("CARGO_PKG_VERSION").as_bytes(),
            (7, _) => INSTRUCTIONS.as_bytes(),
            _ => &[],
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn wa_receive(mode: u64) -> u64 {
    PORT.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map_or(1, |port| port.receive(mode))
    })
}

/// # Safety
/// Output, if nonempty, must be a writable unique slice of len bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_request(field: u64, dst: *mut u8, len: usize) -> usize {
    PORT.with(|slot| {
        let slot = slot.borrow();
        let Some(port) = slot.as_ref() else { return 0 };
        let data = port.data(field);
        if !dst.is_null() && !data.is_empty() && len >= data.len() {
            // SAFETY: the host owns its output buffer through this call.
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len()) }
        }
        data.len()
    })
}

/// # Safety
/// Each nonempty slice must be readable through this synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_answer(
    id: u64,
    name: *const u8,
    n: usize,
    args: *const u8,
    m: usize,
    pattern: *const u8,
    p: usize,
    phrase: *const u8,
    q: usize,
) -> u64 {
    let data = |ptr: *const u8, size: usize, max: usize| {
        if size == 0 {
            return Some(String::new());
        }
        if ptr.is_null() || size > max {
            return None;
        }
        // SAFETY: copy borrowed slices before handing the job to a thread.
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, size) })
            .ok()
            .map(str::to_owned)
    };
    let operation = match id {
        1 => Read::Unknown,
        2 => Read::Status,
        3 => Read::Chats,
        4 => Read::Messages,
        5 => Read::Search,
        6 => Read::Message,
        7 => Read::Attachment,
        _ => Read::Invalid,
    };
    let query = match (
        data(args, m, 16384),
        data(pattern, p, 1026),
        data(phrase, q, 1026),
    ) {
        (Some(arguments), Some(literal), Some(trigram)) => Query {
            operation,
            tool: data(name, n, 16384).unwrap_or_default(),
            arguments,
            literal,
            trigram,
        },
        _ => Query {
            operation: Read::Invalid,
            tool: String::new(),
            arguments: String::new(),
            literal: String::new(),
            trigram: String::new(),
        },
    };
    PORT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(port) = slot.as_mut() else { return 1 };
        if let Some(stream) = &port.stream {
            return u64::from(stream.work.try_send(query).is_err());
        }
        let Some(reader) = &port.direct else { return 1 };
        let answer = reader.answer(query);
        u64::from(wa_write_bytes(answer.json.as_bytes()) != 0 || answer.failed)
    })
}

fn wa_write_bytes(line: &[u8]) -> u64 {
    let mut out = io::stdout().lock();
    u64::from(
        out.write_all(line)
            .and_then(|_| out.write_all(b"\n"))
            .and_then(|_| out.flush())
            .is_err(),
    )
}

/// # Safety
/// A nonempty frame must be readable through the synchronous write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wa_write(line: *const u8, n: usize) -> u64 {
    if n == 0 || line.is_null() {
        eprintln!("Whatsapp agent transport closed with an error.");
        return 1;
    }
    // SAFETY: the frontend holds this immutable line until the write returns.
    wa_write_bytes(unsafe { std::slice::from_raw_parts(line, n) })
}
