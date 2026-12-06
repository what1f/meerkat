use super::connection::send_frame;
use super::{Inner, now_millis};
use meerkat_protocol::{
    AgentRef, EnvironmentVariable, MachineFrame, MonitorAction, MonitorCommand,
    MonitorCommandResult, MonitorEvent, MonitorEventAck, MonitorEventKind, MonitorNotifyMode,
    machine_frame,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex, mpsc, watch};
use tokio::time::Instant;

const MAX_RUNNING_PER_AGENT: usize = 10;
const MAX_HISTORY_PER_AGENT: usize = 50;
const COALESCE_WINDOW: Duration = Duration::from_millis(200);
const FLOOD_LINES: usize = 200;
const FLOOD_WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_TAIL_LINES: usize = 50;
const DEFAULT_STALL_SECONDS: u64 = 45;
const EXIT_DRAIN_GRACE: Duration = Duration::from_millis(200);
const MAX_LINE_BYTES: usize = 4_096;
const MAX_BATCH_BYTES: usize = 32 * 1024;
const MAX_READ_TAIL_LINES: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedMonitor {
    id: String,
    workspace_id: String,
    agent_id: String,
    chat_id: i64,
    channel_id: String,
    provider_chat_id: String,
    name: String,
    command: String,
    cwd: String,
    notify: MonitorNotifyMode,
    started_at_ms: i64,
    output_path: String,
    pid: u32,
    #[serde(default)]
    process_start: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopSignal {
    UserStop,
    Shutdown,
}

#[derive(Clone, Debug)]
enum MonitorStatus {
    Running {
        pid: u32,
        stop_tx: watch::Sender<Option<StopSignal>>,
        done_rx: watch::Receiver<bool>,
    },
    Finished {
        state: &'static str,
        exit_code: Option<i32>,
        ended_at_ms: i64,
    },
}

#[derive(Clone, Debug)]
struct MonitorEntry {
    id: String,
    agent_key: String,
    name: String,
    command: String,
    cwd: String,
    notify: MonitorNotifyMode,
    started_at_ms: i64,
    last_output_at_ms: i64,
    output_path: PathBuf,
    status: MonitorStatus,
}

impl MonitorEntry {
    fn is_running(&self) -> bool {
        matches!(self.status, MonitorStatus::Running { .. })
    }
}

#[derive(Default)]
struct ManagerState {
    closing: bool,
    entries: BTreeMap<String, MonitorEntry>,
    ledger: Vec<PersistedMonitor>,
}

pub(super) struct MonitorManager {
    ledger_path: PathBuf,
    logs_root: PathBuf,
    state: Mutex<ManagerState>,
}

impl MonitorManager {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            ledger_path: root.join(".machine/monitors.json"),
            logs_root: root.join(".machine/monitor-logs"),
            state: Mutex::new(ManagerState::default()),
        }
    }

    /// Reconcile any monitors persisted by a previous Machine run: kill leftover
    /// process groups safely (verifying process start time when available) and
    /// enqueue `restarted` notifications so each owning Agent knows what stopped.
    pub(super) async fn reconcile(&self, inner: &Arc<Inner>) {
        let previous = load_ledger(&self.ledger_path);
        if previous.is_empty() {
            return;
        }
        for record in &previous {
            kill_if_same_process(record.pid, record.process_start.as_deref());
        }
        {
            let mut state = self.state.lock().await;
            state.ledger.clear();
            let _ = save_ledger(&self.ledger_path, &state.ledger);
        }
        let now = now_millis();
        for record in previous {
            let tail = read_tail_lines(&PathBuf::from(&record.output_path), DEFAULT_TAIL_LINES);
            emit_monitor_event(
                inner,
                MonitorEvent {
                    event_id: 0,
                    agent: Some(AgentRef {
                        workspace_id: record.workspace_id,
                        agent_id: record.agent_id,
                    }),
                    chat_id: record.chat_id,
                    channel_id: record.channel_id,
                    provider_chat_id: record.provider_chat_id,
                    monitor_id: record.id,
                    name: record.name,
                    kind: MonitorEventKind::Restarted,
                    exit_code: None,
                    output_path: record.output_path,
                    lines: tail,
                    occurred_at: now,
                },
            )
            .await;
        }
    }

    pub(super) async fn has_running_for_agent(&self, agent_key: &str) -> bool {
        let state = self.state.lock().await;
        state
            .entries
            .values()
            .any(|entry| entry.agent_key == agent_key && entry.is_running())
    }

    pub(super) async fn stop_all_for_agent(&self, agent_key: &str) {
        let waiters: Vec<watch::Receiver<bool>> = {
            let state = self.state.lock().await;
            state
                .entries
                .values()
                .filter(|entry| entry.agent_key == agent_key)
                .filter_map(|entry| match &entry.status {
                    MonitorStatus::Running {
                        stop_tx, done_rx, ..
                    } => {
                        let _ = stop_tx.send(Some(StopSignal::UserStop));
                        Some(done_rx.clone())
                    }
                    MonitorStatus::Finished { .. } => None,
                })
                .collect()
        };
        for mut done_rx in waiters {
            let _ =
                tokio::time::timeout(Duration::from_secs(5), done_rx.wait_for(|done| *done)).await;
        }
        let mut state = self.state.lock().await;
        state
            .entries
            .retain(|_, entry| entry.agent_key != agent_key);
        let before = state.ledger.len();
        state
            .ledger
            .retain(|record| format!("{}/{}", record.workspace_id, record.agent_id) != agent_key);
        if state.ledger.len() != before {
            let _ = save_ledger(&self.ledger_path, &state.ledger);
        }
    }

    /// Stop all running monitors on Machine shutdown while preserving the ledger
    /// so the next startup reports them as interrupted.
    pub(super) async fn shutdown(&self) {
        let waiters: Vec<(u32, watch::Receiver<bool>)> = {
            let mut state = self.state.lock().await;
            state.closing = true;
            state
                .entries
                .values()
                .filter_map(|entry| match &entry.status {
                    MonitorStatus::Running {
                        pid,
                        stop_tx,
                        done_rx,
                    } => {
                        let _ = stop_tx.send(Some(StopSignal::Shutdown));
                        Some((*pid, done_rx.clone()))
                    }
                    MonitorStatus::Finished { .. } => None,
                })
                .collect()
        };
        for (pid, mut done_rx) in waiters {
            if tokio::time::timeout(Duration::from_secs(3), done_rx.wait_for(|done| *done))
                .await
                .is_err()
            {
                meerkat_harness::kill_process_group(pid);
            }
        }
    }
}

pub(super) async fn handle_command(inner: Arc<Inner>, command: MonitorCommand) {
    let request_id = command.request_id.clone();
    let result = match execute_command(&inner, command).await {
        Ok(payload) => MonitorCommandResult {
            request_id,
            ok: true,
            payload_json: payload.to_string(),
            error: String::new(),
        },
        Err(error) => MonitorCommandResult {
            request_id,
            ok: false,
            payload_json: "{}".into(),
            error,
        },
    };
    send_frame(
        &inner,
        MachineFrame {
            protocol_version: meerkat_protocol::PROTOCOL_VERSION,
            frame: Some(machine_frame::Frame::MonitorCommandResult(result)),
        },
    )
    .await;
}

pub(super) async fn handle_event_ack(inner: &Inner, ack: MonitorEventAck) {
    let mut state = inner.state.lock().await;
    if state.pending_monitor_events.remove(&ack.event_id).is_some()
        && let Err(error) = state.save(&inner.state_path)
    {
        log::error!("[machine] failed to persist monitor ack: {error}");
    }
}

pub(super) async fn replay_pending(inner: &Inner, sender: &mpsc::Sender<MachineFrame>) {
    let events: Vec<MonitorEvent> = inner
        .state
        .lock()
        .await
        .pending_monitor_events
        .values()
        .cloned()
        .collect();
    for event in events {
        let _ = sender
            .send(MachineFrame {
                protocol_version: meerkat_protocol::PROTOCOL_VERSION,
                frame: Some(machine_frame::Frame::MonitorEvent(event)),
            })
            .await;
    }
}

async fn execute_command(
    inner: &Arc<Inner>,
    command: MonitorCommand,
) -> Result<serde_json::Value, String> {
    let agent = command
        .agent
        .ok_or_else(|| "monitor command missing agent".to_owned())?;
    let agent_key = format!("{}/{}", agent.workspace_id, agent.agent_id);
    match command.action {
        MonitorAction::Start {
            name,
            command: shell_cmd,
            cwd,
            notify,
            timeout_seconds,
            stall_seconds,
            chat_id,
            channel_id,
            provider_chat_id,
            environment,
        } => {
            start_monitor(
                inner,
                StartParams {
                    agent_key,
                    workspace_id: agent.workspace_id,
                    agent_id: agent.agent_id,
                    chat_id,
                    channel_id,
                    provider_chat_id,
                    name,
                    command: shell_cmd,
                    cwd,
                    notify,
                    timeout: Duration::from_secs(timeout_seconds),
                    stall: resolve_stall_duration(notify, stall_seconds),
                    environment,
                },
            )
            .await
        }
        MonitorAction::List => {
            let state = inner.monitors.state.lock().await;
            let mut running: Vec<_> = state
                .entries
                .values()
                .filter(|entry| entry.agent_key == agent_key && entry.is_running())
                .collect();
            running.sort_by_key(|entry| entry.started_at_ms);
            let items: Vec<_> = running
                .into_iter()
                .map(|entry| {
                    serde_json::json!({
                        "id": entry.id,
                        "name": entry.name,
                        "command": entry.command,
                        "cwd": entry.cwd,
                        "notify": match entry.notify {
                            MonitorNotifyMode::Lines => "lines",
                            MonitorNotifyMode::Exit => "exit",
                        },
                        "started_at": entry.started_at_ms,
                        "last_output_at": entry.last_output_at_ms,
                        "output_path": entry.output_path.display().to_string(),
                    })
                })
                .collect();
            Ok(serde_json::json!({ "monitors": items }))
        }
        MonitorAction::Read {
            monitor_id,
            tail_lines,
        } => {
            let tail_limit = (tail_lines as usize).clamp(1, MAX_READ_TAIL_LINES);
            let entry = {
                let state = inner.monitors.state.lock().await;
                state
                    .entries
                    .get(&monitor_id)
                    .filter(|entry| entry.agent_key == agent_key)
                    .cloned()
                    .ok_or_else(|| {
                        format!(
                            "No monitor with id '{monitor_id}'. Use monitor_list to see running monitors."
                        )
                    })?
            };
            let lines = read_tail_lines(&entry.output_path, tail_limit);
            let (status, exit_code, ended_at) = match &entry.status {
                MonitorStatus::Running { .. } => ("running", None, None),
                MonitorStatus::Finished {
                    state,
                    exit_code,
                    ended_at_ms,
                } => (*state, *exit_code, Some(*ended_at_ms)),
            };
            Ok(serde_json::json!({
                "id": entry.id,
                "name": entry.name,
                "command": entry.command,
                "cwd": entry.cwd,
                "status": status,
                "exit_code": exit_code,
                "started_at": entry.started_at_ms,
                "last_output_at": entry.last_output_at_ms,
                "ended_at": ended_at,
                "output_path": entry.output_path.display().to_string(),
                "lines": lines,
            }))
        }
        MonitorAction::Stop { monitor_id } => {
            let waiter = {
                let state = inner.monitors.state.lock().await;
                let entry = state
                    .entries
                    .get(&monitor_id)
                    .filter(|entry| entry.agent_key == agent_key)
                    .ok_or_else(|| {
                        format!(
                            "No running monitor with id '{monitor_id}'. Use monitor_list to see running monitors."
                        )
                    })?;
                match &entry.status {
                    MonitorStatus::Running {
                        stop_tx, done_rx, ..
                    } => {
                        let _ = stop_tx.send(Some(StopSignal::UserStop));
                        Some(done_rx.clone())
                    }
                    MonitorStatus::Finished { .. } => None,
                }
            };
            let Some(mut done_rx) = waiter else {
                return Err(format!("Monitor '{monitor_id}' is not running."));
            };
            let _ =
                tokio::time::timeout(Duration::from_secs(5), done_rx.wait_for(|done| *done)).await;
            Ok(serde_json::json!({
                "stopped": true,
                "id": monitor_id,
            }))
        }
    }
}

struct StartParams {
    agent_key: String,
    workspace_id: String,
    agent_id: String,
    chat_id: i64,
    channel_id: String,
    provider_chat_id: String,
    name: String,
    command: String,
    cwd: Option<String>,
    notify: MonitorNotifyMode,
    timeout: Duration,
    stall: Option<Duration>,
    environment: Vec<EnvironmentVariable>,
}

fn resolve_stall_duration(
    notify: MonitorNotifyMode,
    stall_seconds: Option<u64>,
) -> Option<Duration> {
    match stall_seconds {
        Some(0) => None,
        Some(seconds) => Some(Duration::from_secs(seconds)),
        None => match notify {
            MonitorNotifyMode::Exit => Some(Duration::from_secs(DEFAULT_STALL_SECONDS)),
            MonitorNotifyMode::Lines => None,
        },
    }
}

async fn start_monitor(
    inner: &Arc<Inner>,
    params: StartParams,
) -> Result<serde_json::Value, String> {
    if params.command.contains('\0') {
        return Err("Invalid command".into());
    }
    let agent_home = crate::agent_directory(&inner.root, &params.workspace_id, &params.agent_id)
        .map_err(|error| format!("Could not resolve agent directory: {error}"))?;
    fs::create_dir_all(&agent_home)
        .map_err(|error| format!("Could not create agent directory: {error}"))?;

    let working_dir = resolve_cwd(&agent_home, params.cwd.as_deref())?;
    if !working_dir.is_dir() {
        return Err(format!(
            "Working directory not found: {}",
            working_dir.display()
        ));
    }

    {
        let state = inner.monitors.state.lock().await;
        if state.closing {
            return Err("Machine is shutting down".into());
        }
        let running = state
            .entries
            .values()
            .filter(|entry| entry.agent_key == params.agent_key && entry.is_running())
            .count();
        if running >= MAX_RUNNING_PER_AGENT {
            return Err(format!(
                "At most {MAX_RUNNING_PER_AGENT} monitors can run at once. Stop one with monitor_stop first."
            ));
        }
    }

    let id = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect::<String>();
    let log_dir = inner
        .monitors
        .logs_root
        .join(&params.workspace_id)
        .join(&params.agent_id);
    fs::create_dir_all(&log_dir)
        .map_err(|error| format!("Could not create monitor log directory: {error}"))?;
    let output_path = log_dir.join(format!("{id}.log"));
    let log_file = File::create(&output_path)
        .map_err(|error| format!("Could not create monitor log file: {error}"))?;

    let mut cmd = build_shell_command(&params.command);
    cmd.current_dir(&working_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.env("MEERKAT_AGENT_HOME", agent_home.display().to_string());
    let mut secrets = Vec::new();
    for var in &params.environment {
        if !var.name.is_empty() {
            cmd.env(&var.name, &var.value);
        }
        if var.value.len() >= 8 {
            secrets.push(var.value.clone());
        }
    }
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.dedup();

    let mut child = cmd
        .spawn()
        .map_err(|error| format!("Could not start monitor command: {error}"))?;
    let Some(pid) = child.id() else {
        let _ = fs::remove_file(&output_path);
        return Err("Monitor process exited immediately without a PID".into());
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let process_start = read_process_start(pid);
    let started_at_ms = now_millis();
    let (stop_tx, stop_rx) = watch::channel(None);
    let (done_tx, done_rx) = watch::channel(false);

    let persisted = PersistedMonitor {
        id: id.clone(),
        workspace_id: params.workspace_id.clone(),
        agent_id: params.agent_id.clone(),
        chat_id: params.chat_id,
        channel_id: params.channel_id.clone(),
        provider_chat_id: params.provider_chat_id.clone(),
        name: params.name.clone(),
        command: params.command.clone(),
        cwd: working_dir.display().to_string(),
        notify: params.notify,
        started_at_ms,
        output_path: output_path.display().to_string(),
        pid,
        process_start,
    };

    let entry = MonitorEntry {
        id: id.clone(),
        agent_key: params.agent_key.clone(),
        name: params.name.clone(),
        command: params.command.clone(),
        cwd: working_dir.display().to_string(),
        notify: params.notify,
        started_at_ms,
        last_output_at_ms: started_at_ms,
        output_path: output_path.clone(),
        status: MonitorStatus::Running {
            pid,
            stop_tx,
            done_rx,
        },
    };

    {
        let mut state = inner.monitors.state.lock().await;
        if state.closing {
            meerkat_harness::kill_process_group(pid);
            let _ = fs::remove_file(&output_path);
            return Err("Machine is shutting down".into());
        }
        state.entries.insert(id.clone(), entry);
        state.ledger.push(persisted);
        if let Err(error) = save_ledger(&inner.monitors.ledger_path, &state.ledger) {
            state.entries.remove(&id);
            state.ledger.retain(|item| item.id != id);
            meerkat_harness::kill_process_group(pid);
            let _ = fs::remove_file(&output_path);
            return Err(format!("Could not save monitor ledger: {error}"));
        }
    }

    let runner_inner = Arc::clone(inner);
    let monitor_id = id.clone();
    let runner_ctx = MonitorRunnerContext {
        id: monitor_id,
        agent_key: params.agent_key,
        workspace_id: params.workspace_id,
        agent_id: params.agent_id,
        chat_id: params.chat_id,
        channel_id: params.channel_id,
        provider_chat_id: params.provider_chat_id,
        name: params.name.clone(),
        notify: params.notify,
        output_path: output_path.clone(),
        pid,
        timeout: params.timeout,
        stall: params.stall,
        secrets,
    };
    tokio::spawn(async move {
        run_monitor(
            runner_inner,
            runner_ctx,
            child,
            stdout,
            stderr,
            log_file,
            stop_rx,
            done_tx,
        )
        .await;
    });

    Ok(serde_json::json!({
        "id": id,
        "name": params.name,
        "notify": match params.notify {
            MonitorNotifyMode::Lines => "lines",
            MonitorNotifyMode::Exit => "exit",
        },
        "timeout_seconds": params.timeout.as_secs(),
        "output_path": output_path.display().to_string(),
    }))
}

struct MonitorRunnerContext {
    id: String,
    agent_key: String,
    workspace_id: String,
    agent_id: String,
    chat_id: i64,
    channel_id: String,
    provider_chat_id: String,
    name: String,
    notify: MonitorNotifyMode,
    output_path: PathBuf,
    pid: u32,
    timeout: Duration,
    stall: Option<Duration>,
    secrets: Vec<String>,
}

struct OutputChunk {
    is_stderr: bool,
    data: Vec<u8>,
}

#[allow(clippy::too_many_arguments)]
async fn run_monitor(
    inner: Arc<Inner>,
    ctx: MonitorRunnerContext,
    mut child: tokio::process::Child,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    mut log_file: File,
    mut stop_rx: watch::Receiver<Option<StopSignal>>,
    done_tx: watch::Sender<bool>,
) {
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<OutputChunk>(128);
    if let Some(mut reader) = stdout {
        let tx = chunk_tx.clone();
        tokio::spawn(async move {
            let mut buf = [0_u8; 4096];
            loop {
                match reader.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx
                            .send(OutputChunk {
                                is_stderr: false,
                                data: buf[..n].to_vec(),
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
    }
    if let Some(mut reader) = stderr {
        let tx = chunk_tx.clone();
        tokio::spawn(async move {
            let mut buf = [0_u8; 4096];
            loop {
                match reader.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx
                            .send(OutputChunk {
                                is_stderr: true,
                                data: buf[..n].to_vec(),
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
    }
    drop(chunk_tx);

    let mut stdout_buf = Vec::<u8>::new();
    let mut stderr_buf = Vec::<u8>::new();
    let mut tail = VecDeque::<String>::with_capacity(DEFAULT_TAIL_LINES);
    let mut batch = Vec::<String>::new();
    let mut batch_bytes = 0_usize;
    let mut line_times = VecDeque::<Instant>::new();

    let mut exit_status: Option<std::process::ExitStatus> = None;
    let mut readers_done = false;
    let mut end_reason: Option<MonitorEventKind> = None;
    let mut stop_signal: Option<StopSignal> = None;
    let mut stall_warned = false;

    let timeout_deadline = Instant::now() + ctx.timeout;
    let mut flush_deadline: Option<Instant> = None;
    let mut drain_deadline: Option<Instant> = None;
    let mut stall_deadline: Option<Instant> = ctx.stall.map(|d| Instant::now() + d);

    let child_wait = child.wait();
    tokio::pin!(child_wait);

    loop {
        if exit_status.is_some() && readers_done {
            break;
        }
        let now = Instant::now();
        let next_flush = async {
            match flush_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let next_drain = async {
            match drain_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let next_stall = async {
            match stall_deadline {
                Some(deadline) if !stall_warned && exit_status.is_none() => {
                    tokio::time::sleep_until(deadline).await
                }
                _ => std::future::pending().await,
            }
        };
        let next_timeout = async {
            if exit_status.is_none() && end_reason.is_none() && stop_signal.is_none() {
                tokio::time::sleep_until(timeout_deadline).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let _ = now;

        tokio::select! {
            biased;
            changed = stop_rx.changed(), if stop_signal.is_none() => {
                if changed.is_ok()
                    && let Some(signal) = *stop_rx.borrow()
                {
                    stop_signal = Some(signal);
                    meerkat_harness::kill_process_group(ctx.pid);
                }
            }
            status = &mut child_wait, if exit_status.is_none() => {
                exit_status = Some(status.unwrap_or_else(|_| failure_exit_status()));
                if !readers_done {
                    drain_deadline = Some(Instant::now() + EXIT_DRAIN_GRACE);
                }
            }
            maybe_chunk = chunk_rx.recv(), if !readers_done => {
                match maybe_chunk {
                    Some(chunk) => {
                        let text = redact(&String::from_utf8_lossy(&chunk.data), &ctx.secrets);
                        let _ = log_file.write_all(text.as_bytes());
                        let _ = log_file.flush();
                        let ts = now_millis();
                        {
                            let mut state = inner.monitors.state.lock().await;
                            if let Some(entry) = state.entries.get_mut(&ctx.id) {
                                entry.last_output_at_ms = ts;
                            }
                        }
                        stall_warned = false;
                        if let Some(stall_dur) = ctx.stall {
                            stall_deadline = Some(Instant::now() + stall_dur);
                        }

                        let line_buf = if chunk.is_stderr { &mut stderr_buf } else { &mut stdout_buf };
                        let lines = extract_lines(line_buf, text.as_bytes());
                        for line in lines {
                            push_tail(&mut tail, line.clone());
                            if !chunk.is_stderr
                                && ctx.notify == MonitorNotifyMode::Lines
                                && stop_signal.is_none()
                                && end_reason.is_none()
                            {
                                let instant = Instant::now();
                                line_times.push_back(instant);
                                while let Some(&front) = line_times.front() {
                                    if instant.saturating_duration_since(front) > FLOOD_WINDOW {
                                        line_times.pop_front();
                                    } else {
                                        break;
                                    }
                                }
                                if line_times.len() > FLOOD_LINES {
                                    end_reason = Some(MonitorEventKind::Flood);
                                    batch.clear();
                                    batch_bytes = 0;
                                    flush_deadline = None;
                                    meerkat_harness::kill_process_group(ctx.pid);
                                    break;
                                }
                                let line_len = line.len();
                                batch.push(line);
                                batch_bytes += line_len;
                                if batch_bytes >= MAX_BATCH_BYTES {
                                    flush_batch(&inner, &ctx, &mut batch, &mut batch_bytes).await;
                                    flush_deadline = None;
                                } else if flush_deadline.is_none() {
                                    flush_deadline = Some(Instant::now() + COALESCE_WINDOW);
                                }
                            }
                        }
                        if exit_status.is_some() {
                            drain_deadline = Some(Instant::now() + EXIT_DRAIN_GRACE);
                        }
                    }
                    None => {
                        readers_done = true;
                        drain_deadline = None;
                    }
                }
            }
            _ = next_flush => {
                flush_deadline = None;
                if stop_signal.is_none() && end_reason.is_none() {
                    flush_batch(&inner, &ctx, &mut batch, &mut batch_bytes).await;
                }
            }
            _ = next_stall => {
                stall_warned = true;
                if stop_signal.is_none() && end_reason.is_none() {
                    emit_monitor_event(
                        &inner,
                        MonitorEvent {
                            event_id: 0,
                            agent: Some(AgentRef {
                                workspace_id: ctx.workspace_id.clone(),
                                agent_id: ctx.agent_id.clone(),
                            }),
                            chat_id: ctx.chat_id,
                            channel_id: ctx.channel_id.clone(),
                            provider_chat_id: ctx.provider_chat_id.clone(),
                            monitor_id: ctx.id.clone(),
                            name: ctx.name.clone(),
                            kind: MonitorEventKind::Stalled,
                            exit_code: None,
                            output_path: ctx.output_path.display().to_string(),
                            lines: tail.iter().cloned().collect(),
                            occurred_at: now_millis(),
                        },
                    )
                    .await;
                }
            }
            _ = next_timeout => {
                end_reason = Some(MonitorEventKind::Timeout);
                meerkat_harness::kill_process_group(ctx.pid);
            }
            _ = next_drain => {
                readers_done = true;
                drain_deadline = None;
            }
        }
    }

    // Flush trailing partial lines without a newline terminator.
    for (is_stderr, buf) in [(false, &mut stdout_buf), (true, &mut stderr_buf)] {
        if !buf.is_empty() {
            let line = truncate_line(&String::from_utf8_lossy(buf));
            buf.clear();
            push_tail(&mut tail, line.clone());
            if !is_stderr
                && ctx.notify == MonitorNotifyMode::Lines
                && stop_signal.is_none()
                && end_reason.is_none()
            {
                batch.push(line);
            }
        }
    }
    if stop_signal.is_none() && end_reason != Some(MonitorEventKind::Flood) && !batch.is_empty() {
        flush_batch(&inner, &ctx, &mut batch, &mut batch_bytes).await;
    }

    let ended_at_ms = now_millis();
    let raw_code = exit_status.and_then(|status| status.code());
    let final_kind = end_reason.unwrap_or(MonitorEventKind::Exited);
    let final_state = match stop_signal {
        Some(StopSignal::UserStop) => "stopped",
        Some(StopSignal::Shutdown) => "interrupted",
        None => match final_kind {
            MonitorEventKind::Timeout => "timeout",
            MonitorEventKind::Flood => "flood",
            _ => "exited",
        },
    };
    let reported_exit_code = if end_reason.is_none() && stop_signal.is_none() {
        raw_code
    } else {
        None
    };

    {
        let mut state = inner.monitors.state.lock().await;
        if let Some(entry) = state.entries.get_mut(&ctx.id) {
            entry.status = MonitorStatus::Finished {
                state: final_state,
                exit_code: reported_exit_code,
                ended_at_ms,
            };
        }
        prune_finished_history(&mut state.entries, &ctx.agent_key);
        if stop_signal != Some(StopSignal::Shutdown) {
            let before = state.ledger.len();
            state.ledger.retain(|item| item.id != ctx.id);
            if state.ledger.len() != before {
                let _ = save_ledger(&inner.monitors.ledger_path, &state.ledger);
            }
        }
    }

    if stop_signal.is_none() {
        let include_tail = ctx.notify == MonitorNotifyMode::Exit
            || end_reason.is_some()
            || reported_exit_code != Some(0);
        let lines = if include_tail {
            tail.into_iter().collect()
        } else {
            Vec::new()
        };
        emit_monitor_event(
            &inner,
            MonitorEvent {
                event_id: 0,
                agent: Some(AgentRef {
                    workspace_id: ctx.workspace_id,
                    agent_id: ctx.agent_id,
                }),
                chat_id: ctx.chat_id,
                channel_id: ctx.channel_id,
                provider_chat_id: ctx.provider_chat_id,
                monitor_id: ctx.id,
                name: ctx.name,
                kind: final_kind,
                exit_code: reported_exit_code,
                output_path: ctx.output_path.display().to_string(),
                lines,
                occurred_at: ended_at_ms,
            },
        )
        .await;
    }

    let _ = done_tx.send(true);
}

async fn flush_batch(
    inner: &Inner,
    ctx: &MonitorRunnerContext,
    batch: &mut Vec<String>,
    batch_bytes: &mut usize,
) {
    if batch.is_empty() {
        return;
    }
    let lines = std::mem::take(batch);
    *batch_bytes = 0;
    emit_monitor_event(
        inner,
        MonitorEvent {
            event_id: 0,
            agent: Some(AgentRef {
                workspace_id: ctx.workspace_id.clone(),
                agent_id: ctx.agent_id.clone(),
            }),
            chat_id: ctx.chat_id,
            channel_id: ctx.channel_id.clone(),
            provider_chat_id: ctx.provider_chat_id.clone(),
            monitor_id: ctx.id.clone(),
            name: ctx.name.clone(),
            kind: MonitorEventKind::Lines,
            exit_code: None,
            output_path: ctx.output_path.display().to_string(),
            lines,
            occurred_at: now_millis(),
        },
    )
    .await;
}

async fn emit_monitor_event(inner: &Inner, mut event: MonitorEvent) {
    {
        let mut state = inner.state.lock().await;
        let floor = now_millis().saturating_mul(1_000).max(1);
        let next_id = state.next_monitor_event_id.saturating_add(1).max(floor);
        state.next_monitor_event_id = next_id;
        event.event_id = next_id;
        state.pending_monitor_events.insert(next_id, event.clone());
        if let Err(error) = state.save(&inner.state_path) {
            log::error!("[machine] failed to persist monitor event: {error}");
        }
    }
    send_frame(
        inner,
        MachineFrame {
            protocol_version: meerkat_protocol::PROTOCOL_VERSION,
            frame: Some(machine_frame::Frame::MonitorEvent(event)),
        },
    )
    .await;
}

fn resolve_cwd(agent_home: &Path, cwd: Option<&str>) -> Result<PathBuf, String> {
    let Some(raw) = cwd.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(agent_home.to_path_buf());
    };
    if raw.contains('\0') {
        return Err("Invalid cwd".into());
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(agent_home.join(path))
    }
}

fn build_shell_command(command: &str) -> tokio::process::Command {
    #[cfg(unix)]
    {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg(command);
        cmd.process_group(0);
        cmd
    }
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/C", command]);
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(any(unix, windows)))]
    {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}

fn extract_lines(buf: &mut Vec<u8>, incoming: &[u8]) -> Vec<String> {
    buf.extend_from_slice(incoming);
    let mut lines = Vec::new();
    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
        let mut raw: Vec<u8> = buf.drain(..=pos).collect();
        if raw.last() == Some(&b'\n') {
            raw.pop();
        }
        if raw.last() == Some(&b'\r') {
            raw.pop();
        }
        lines.push(truncate_line(&String::from_utf8_lossy(&raw)));
    }
    if buf.len() > MAX_LINE_BYTES * 2 {
        let truncated = truncate_line(&String::from_utf8_lossy(buf));
        buf.clear();
        lines.push(truncated);
    }
    lines
}

fn truncate_line(line: &str) -> String {
    if line.len() <= MAX_LINE_BYTES {
        return line.to_owned();
    }
    let mut end = MAX_LINE_BYTES;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...[truncated]", &line[..end])
}

fn push_tail(tail: &mut VecDeque<String>, line: String) {
    if tail.len() >= DEFAULT_TAIL_LINES {
        tail.pop_front();
    }
    tail.push_back(line);
}

fn redact(text: &str, secrets: &[String]) -> String {
    if secrets.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    for secret in secrets {
        out = out.replace(secret, "[redacted]");
    }
    out
}

fn read_tail_lines(path: &Path, limit: usize) -> Vec<String> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut ring = VecDeque::with_capacity(limit);
    for line in text.lines() {
        if ring.len() >= limit {
            ring.pop_front();
        }
        ring.push_back(truncate_line(line));
    }
    ring.into_iter().collect()
}

fn prune_finished_history(entries: &mut BTreeMap<String, MonitorEntry>, agent_key: &str) {
    let mut finished: Vec<(i64, String)> = entries
        .iter()
        .filter(|(_, entry)| entry.agent_key == agent_key)
        .filter_map(|(id, entry)| match entry.status {
            MonitorStatus::Finished { ended_at_ms, .. } => Some((ended_at_ms, id.clone())),
            MonitorStatus::Running { .. } => None,
        })
        .collect();
    if finished.len() <= MAX_HISTORY_PER_AGENT {
        return;
    }
    finished.sort_by_key(|(ended_at, _)| *ended_at);
    let remove_count = finished.len() - MAX_HISTORY_PER_AGENT;
    for (_, id) in finished.into_iter().take(remove_count) {
        entries.remove(&id);
    }
}

fn load_ledger(path: &Path) -> Vec<PersistedMonitor> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn save_ledger(path: &Path, ledger: &[PersistedMonitor]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = File::create(&tmp)?;
    file.write_all(&serde_json::to_vec(ledger).unwrap_or_else(|_| b"[]".to_vec()))?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)?;
    Ok(())
}

fn read_process_start(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        let output = std::process::Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        None
    }
}

fn kill_if_same_process(pid: u32, expected_start: Option<&str>) {
    #[cfg(unix)]
    {
        if let Some(expected) = expected_start {
            match read_process_start(pid) {
                Some(actual) if actual == expected => {
                    meerkat_harness::kill_process_group(pid);
                }
                _ => {}
            }
        } else {
            meerkat_harness::kill_process_group(pid);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = expected_start;
        meerkat_harness::kill_process_group(pid);
    }
}

fn failure_exit_status() -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1 << 8)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1)
    }
    #[cfg(not(any(unix, windows)))]
    {
        unreachable!()
    }
}
