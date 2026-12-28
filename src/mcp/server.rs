//! The stdio transport: one JSON-RPC message per line in each direction.
//!
//! Tool calls run on a worker thread in the order they arrive, because tools
//! change shared state. With language servers enabled, the calls that may wait
//! on one have a worker of their own so that the others keep answering.
//! Everything else is answered as soon as it is read.

use std::io::{self, BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{bounded, select, unbounded, Receiver, RecvTimeoutError, Sender};

use super::args::Args;
use super::json::Json;
use super::protocol::{self, Action, Request};
use super::{panic_message, resources, Runtime};
use crate::{log_error, log_warn};

/// Tools that may wait on a language server.
const SERVER_TOOLS: [&str; 3] = ["find_references", "analyze_impact", "review_changes"];
/// Tool code recurses over syntax trees.
const WORKER_STACK: usize = 16 << 20;
/// How long calls in progress get to finish once asked to stop, before and
/// after the language servers are killed.
const STOP_PATIENCE: Duration = Duration::from_millis(500);
const STOP_GRACE: Duration = Duration::from_secs(5);

struct Job {
    request: Request,
    name: &'static str,
    arguments: Args,
}

/// Where replies go. Each is written whole, whichever thread sends it.
struct Output<W> {
    writer: Mutex<Option<W>>,
    /// Signalled when the client stops reading.
    broken: Sender<()>,
}

impl<W: Write> Output<W> {
    fn send(&self, reply: &Json) {
        let mut line = reply.encode();
        line.push('\n');
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(out) = writer.as_mut() else {
            return;
        };
        if let Err(error) = out.write_all(line.as_bytes()).and_then(|()| out.flush()) {
            log_warn!("cannot write to the client: {error}");
            *writer = None;
            let _ = self.broken.try_send(());
        }
    }

    /// Waits for a reply being written and drops any later one.
    fn close(&self) {
        *self.writer.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

struct Workers {
    calls: Sender<Job>,
    server_calls: Option<Sender<Job>>,
    /// Disconnects when every worker has returned.
    done: Receiver<()>,
    /// Makes workers drop the calls still queued.
    cancel: Arc<AtomicBool>,
}

fn spawn_workers<W: Write + Send + 'static>(
    runtime: &Arc<Runtime>,
    output: &Arc<Output<W>>,
) -> io::Result<Workers> {
    let cancel = Arc::new(AtomicBool::new(false));
    let (done_sender, done) = bounded::<()>(0);
    let spawn = |name: &str| -> io::Result<Sender<Job>> {
        let (sender, jobs) = unbounded::<Job>();
        let (runtime, output) = (runtime.clone(), output.clone());
        let (cancel, done) = (cancel.clone(), done_sender.clone());
        thread::Builder::new()
            .name(name.to_string())
            .stack_size(WORKER_STACK)
            .spawn(move || {
                let _done = done;
                for job in jobs {
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    let result = runtime.call_tool(job.name, &job.arguments);
                    output.send(&protocol::tool_reply(job.request, result));
                }
            })?;
        Ok(sender)
    };
    let calls = spawn("tools")?;
    let server_calls = match runtime.servers {
        Some(_) => Some(spawn("tools-lsp")?),
        None => None,
    };
    Ok(Workers {
        calls,
        server_calls,
        done,
        cancel,
    })
}

fn read_lines(mut input: impl BufRead, lines: Sender<Vec<u8>>) {
    loop {
        let mut line = Vec::new();
        match input.read_until(b'\n', &mut line) {
            Ok(0) => return,
            Ok(_) => {
                if line.last() == Some(&b'\n') {
                    line.pop();
                }
                if lines.send(line).is_err() {
                    return;
                }
            }
            Err(error) => {
                log_error!("Error reading input: {error}");
                return;
            }
        }
    }
}

fn read_resource(runtime: &Runtime, request: Request, uri: &str) -> Json {
    let outcome =
        catch_unwind(AssertUnwindSafe(|| resources::read(runtime, uri))).unwrap_or_else(|panic| {
            let why = panic_message(panic.as_ref());
            log_error!("panic reading {uri}: {why}");
            Err(format!("internal error in {uri}: {why}"))
        });
    protocol::resource_reply(request, uri, outcome)
}

fn handle<W: Write>(runtime: &Runtime, output: &Output<W>, workers: &Workers, line: &[u8]) {
    match protocol::receive(line) {
        Action::Nothing => {}
        Action::Send(replies) => replies.iter().for_each(|reply| output.send(reply)),
        Action::ReadResource { request, uri } => {
            output.send(&read_resource(runtime, request, uri));
        }
        Action::CallTool {
            request,
            name,
            arguments,
        } => {
            let queue = match &workers.server_calls {
                Some(queue) if SERVER_TOOLS.contains(&name) => queue,
                _ => &workers.calls,
            };
            let job = Job {
                request,
                name,
                arguments,
            };
            if queue.send(job).is_err() {
                log_error!("the tool worker is gone; {name} was not run");
            }
        }
    }
}

/// Serves requests from `input` until it ends or `stop` delivers. At the end of
/// input the accepted calls still finish; a stop abandons the queued ones and
/// interrupts language servers. The caller closes the runtime afterwards.
pub fn serve(
    runtime: &Arc<Runtime>,
    input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    stop: &Receiver<()>,
) -> io::Result<()> {
    let (broken_sender, broken) = bounded(1);
    let output = Arc::new(Output {
        writer: Mutex::new(Some(output)),
        broken: broken_sender,
    });
    let workers = spawn_workers(runtime, &output)?;
    let (line_sender, lines) = bounded(64);
    thread::Builder::new()
        .name("stdin".to_string())
        .spawn(move || read_lines(input, line_sender))?;

    let stopped = loop {
        select! {
            recv(stop) -> _ => break true,
            recv(broken) -> _ => break true,
            recv(lines) -> line => match line {
                Ok(line) => {
                    let handled = catch_unwind(AssertUnwindSafe(|| {
                        handle(runtime, &output, &workers, &line);
                    }));
                    if let Err(panic) = handled {
                        log_error!("panic handling a message: {}", panic_message(panic.as_ref()));
                    }
                }
                Err(_) => break false,
            },
        }
    };

    let Workers {
        calls,
        server_calls,
        done,
        cancel,
    } = workers;
    drop((calls, server_calls));
    // Nothing is ever sent on `done`, so receiving means every worker returned.
    let finished = !stopped
        && select! {
            recv(done) -> _ => true,
            recv(stop) -> _ => false,
            recv(broken) -> _ => false,
        };
    if !finished {
        cancel.store(true, Ordering::SeqCst);
        let still_running = |wait| done.recv_timeout(wait) == Err(RecvTimeoutError::Timeout);
        // Idle language servers are left to be shut down politely. A call
        // still running is probably waiting on one, so they are killed.
        if still_running(STOP_PATIENCE) {
            if let Some(servers) = &runtime.servers {
                servers.interrupt();
            }
            if still_running(STOP_GRACE) {
                log_warn!("a tool call is still running; shutting down anyway");
            }
        }
    }
    output.close();
    Ok(())
}
