use super::assignment::{handle_assignment, handle_delete_agent_files};
use super::control::{active_attempts, handle_cancel, handle_steer, replay_pending};
use super::events::terminal_protocol_event;
use super::{Inner, MachineError, MachineHandle, now_millis};
use crate::STANDARD_HARNESS_IDS;
use crate::state::assignment_key;
use meerkat_harness::HarnessAvailability as NativeHarnessAvailability;
use meerkat_protocol::link::{CloseReason, LinkError, MachineLink};
use meerkat_protocol::{
    HarnessAvailability, HarnessInfo, MachineFrame, MachineHeartbeat, MachineHello, RuntimeFrame,
    machine_frame, runtime_frame,
};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

pub(super) async fn run_loop(
    inner: Arc<Inner>,
    mut stop_rx: watch::Receiver<Option<String>>,
) -> Result<(), MachineError> {
    let mut delay = inner.config.reconnect.initial;
    loop {
        // A reconnect backoff may already have consumed the watch notification.
        // Check the value as well as awaiting future notifications.
        if stop_rx.borrow().is_some() {
            let reason = stop_rx
                .borrow()
                .clone()
                .unwrap_or_else(|| "machine_shutdown".into());
            MachineHandle::cancel_inner(&inner, &reason).await;
            return if inner.persistence_failed.load(Ordering::Acquire) {
                Err(MachineError::PersistenceFailed)
            } else {
                Ok(())
            };
        }
        tokio::select! {
            _ = stop_rx.changed() => continue,
            result = run_connection(inner.clone()) => {
                *inner.connection.write().await = None;
                *inner
                    .active_link_url
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                inner.connected.send_replace(false);
                super::proxy::disconnected(&inner).await;
                if let Err(error) = &result {
                    log::error!("machine={} link failed: {error}", inner.config.machine_id);
                    if is_terminal_link_error(error) {
                        MachineHandle::cancel_inner(&inner, "machine_link_rejected").await;
                        return result.map(|_| ());
                    }
                }
                if stop_rx.borrow().is_some() {
                    continue;
                }
                if result.as_ref().is_ok_and(|healthy| *healthy >= inner.config.reconnect.healthy_duration) {
                    delay = inner.config.reconnect.initial;
                }
                // Independent per-attempt jitter in the range 75%-125%.
                let entropy = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos();
                let sleep_delay = delay.mul_f64(0.75 + f64::from(entropy % 501) / 1000.0);
                tokio::select! {
                    _ = stop_rx.changed() => {}
                    _ = tokio::time::sleep(sleep_delay) => {
                        delay = std::cmp::min(inner.config.reconnect.maximum,
                            delay.saturating_mul(inner.config.reconnect.multiplier));
                    }
                }
            }
        }
    }
}

const NEARBY_FAILOVER_TIMEOUT: Duration = Duration::from_millis(2_500);

fn is_terminal_link_error(error: &MachineError) -> bool {
    matches!(
        error,
        MachineError::InvalidAssignment(_)
            | MachineError::ProtocolVersionUnsupported
            | MachineError::Link(LinkError::Closed(
                CloseReason::MachineRevoked | CloseReason::MachineUnknown
            ))
    )
}

fn is_nearby_route(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let bare = host.trim_matches(['[', ']']);
    if bare.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            let octets = ip.octets();
            let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
            (ip.is_loopback() || ip.is_private()) && !is_cgnat
        }
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback(),
        Err(_) => false,
    }
}

fn attempt_timeout(url: &str, total_routes: usize, handshake_timeout: Duration) -> Duration {
    if total_routes > 1 && is_nearby_route(url) {
        handshake_timeout.min(NEARBY_FAILOVER_TIMEOUT)
    } else {
        handshake_timeout
    }
}

fn merge_learned_routes(advertised: &[String], connected_url: &str) -> Vec<String> {
    let mut routes = Vec::new();
    let mut push_valid = |candidate: &str| {
        let normalized = candidate.trim().trim_end_matches('/');
        if normalized.starts_with("wss://")
            && meerkat_protocol::tls::validate_url(normalized, None).is_ok()
            && !routes.iter().any(|existing| existing == normalized)
        {
            routes.push(normalized.to_owned());
        }
    };
    for route in advertised {
        push_valid(route);
    }
    push_valid(connected_url);
    routes
}

async fn connect_and_handshake(
    inner: &Arc<Inner>,
    url: &str,
    secret: &str,
    timeout: Duration,
) -> Result<
    (
        meerkat_protocol::link::ClientLink,
        meerkat_protocol::RuntimeHello,
    ),
    MachineError,
> {
    let mut link = tokio::time::timeout(
        timeout,
        meerkat_protocol::link::connect_pinned(
            url,
            secret,
            meerkat_protocol::DEFAULT_MAX_MESSAGE_BYTES,
            inner.cert_sha256.as_deref(),
        ),
    )
    .await
    .map_err(|_| LinkError::Closed(CloseReason::Timeout))??;
    tokio::time::timeout(
        timeout,
        link.send(MachineFrame {
            protocol_version: meerkat_protocol::PROTOCOL_VERSION,
            frame: Some(machine_frame::Frame::Hello(make_hello(inner).await)),
        }),
    )
    .await
    .map_err(|_| LinkError::Closed(CloseReason::Timeout))??;
    let first = tokio::time::timeout(timeout, link.receive())
        .await
        .map_err(|_| LinkError::Closed(CloseReason::Timeout))??
        .ok_or(LinkError::Closed(CloseReason::Shutdown))?;
    if first.protocol_version != meerkat_protocol::PROTOCOL_VERSION {
        return Err(MachineError::ProtocolVersionUnsupported);
    }
    let first: RuntimeFrame = first;
    meerkat_protocol::validate_runtime_frame(&first)?;
    let hello = match first.frame {
        Some(runtime_frame::Frame::Hello(hello))
            if hello.protocol_version == meerkat_protocol::PROTOCOL_VERSION =>
        {
            hello
        }
        _ => {
            return Err(MachineError::InvalidAssignment(
                "invalid_runtime_hello".into(),
            ));
        }
    };
    Ok((link, hello))
}

async fn establish_link(
    inner: &Arc<Inner>,
) -> Result<
    (
        meerkat_protocol::link::ClientLink,
        meerkat_protocol::RuntimeHello,
    ),
    MachineError,
> {
    match &inner.link_routes {
        None => {
            let (url, _) = meerkat_protocol::link::discover(&inner.runtime_run)?;
            let connected = connect_and_handshake(
                inner,
                &url,
                &inner.device_credential,
                inner.config.reconnect.handshake_timeout,
            )
            .await?;
            *inner
                .active_link_url
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(url);
            Ok(connected)
        }
        Some((routes_lock, secret)) => {
            let routes = routes_lock
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let mut last_error = None;
            for url in &routes {
                let timeout =
                    attempt_timeout(url, routes.len(), inner.config.reconnect.handshake_timeout);
                match connect_and_handshake(inner, url, secret, timeout).await {
                    Ok((link, hello)) => {
                        *inner
                            .active_link_url
                            .write()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(url.clone());
                        if !hello.routes.is_empty() && url.starts_with("wss://") {
                            let merged = merge_learned_routes(&hello.routes, url);
                            if !merged.is_empty() && merged != routes {
                                *routes_lock
                                    .write()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                                    merged.clone();
                                if let Some(hook) = &inner.on_routes_updated {
                                    hook(merged);
                                }
                            }
                        }
                        return Ok((link, hello));
                    }
                    Err(error) => {
                        if is_terminal_link_error(&error) {
                            return Err(error);
                        }
                        if routes.len() > 1 {
                            log::warn!(
                                "machine={} route={} unreachable: {error}",
                                inner.config.machine_id,
                                url
                            );
                        }
                        last_error = Some(error);
                    }
                }
            }
            Err(last_error.unwrap_or_else(|| LinkError::Closed(CloseReason::Shutdown).into()))
        }
    }
}

async fn run_connection(inner: Arc<Inner>) -> Result<Duration, MachineError> {
    let (link, hello) = establish_link(&inner).await?;
    let heartbeat_interval = Duration::from_millis(hello.heartbeat_interval_ms.max(1));
    let (tx, rx) = mpsc::channel::<MachineFrame>(64);
    let started = tokio::time::Instant::now();
    let (inbound_tx, mut inbound) = mpsc::channel(64);
    let _link_task = LinkTask(tokio::spawn(pump_link(
        link,
        rx,
        inbound_tx,
        heartbeat_interval,
    )));
    *inner.connection.write().await = Some(tx.clone());
    inner.connected.send_replace(true);
    publish_inventory(&inner).await;
    let replay = replay_pending(&inner, &tx);
    tokio::pin!(replay);
    let mut replay_done = false;
    let mut heartbeat = tokio::time::interval(heartbeat_interval);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick is immediate: short reconnects must report live attempts
    // before the link can flap again, rather than waiting a full interval.
    let mut stop_rx = inner.stop_tx.subscribe();
    let deadline = tokio::time::sleep(heartbeat_interval * 3);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut replay, if !replay_done => replay_done = true,
            _ = &mut deadline => {
                log::warn!("machine={} link heartbeat timed out", inner.config.machine_id);
                return Ok(started.elapsed());
            },
            _ = heartbeat.tick() => {
                let frame = MachineFrame {
                    protocol_version: meerkat_protocol::PROTOCOL_VERSION,
                    frame: Some(machine_frame::Frame::Heartbeat(MachineHeartbeat {
                        machine_id: inner.config.machine_id.clone(),
                        instance_id: inner.config.instance_id.clone(),
                        sent_at: now_millis(),
                        active_attempts: active_attempts(&inner).await,
                    })),
                };
                // Replay can fill the send queue. Keep draining ACKs instead
                // of waiting for another slot; the next tick retries heartbeat.
                match tx.try_send(frame) {
                    Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => return Err(LinkError::Closed(CloseReason::Shutdown).into()),
                }
            }
            changed = stop_rx.changed() => {
                let _ = changed;
                return Ok(started.elapsed());
            }
            frame = inbound.recv() => match frame {
                Some(Ok((frame, received_at))) => {
                    if frame.protocol_version != meerkat_protocol::PROTOCOL_VERSION { return Err(MachineError::ProtocolVersionUnsupported); }
                    deadline.as_mut().reset(tokio::time::Instant::now() + heartbeat_interval * 3);
                    if !matches!(frame.frame, Some(meerkat_protocol::link::RuntimePayload::Heartbeat)) {
                        dispatch(inner.clone(), frame, received_at).await?
                    }
                }
                Some(Err(error @ LinkError::Closed(CloseReason::MachineRevoked | CloseReason::MachineUnknown))) => return Err(error.into()),
                Some(Err(error)) => {
                    log::warn!("machine={} link closed: {error}", inner.config.machine_id);
                    return Ok(started.elapsed());
                },
                None => return Ok(started.elapsed()),
            }
        }
    }
}

// Keep outbound delivery active while business handlers persist or replay work.
// Dropping the connection cancels its pump and releases both channel halves.
struct LinkTask(tokio::task::JoinHandle<()>);
impl Drop for LinkTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn pump_link<
    L: MachineLink<
            SendFrame = meerkat_protocol::link::MachineFrame,
            ReceiveFrame = meerkat_protocol::link::RuntimeFrame,
        >,
>(
    mut link: L,
    mut outgoing: mpsc::Receiver<MachineFrame>,
    incoming: mpsc::Sender<
        Result<(meerkat_protocol::link::RuntimeFrame, tokio::time::Instant), LinkError>,
    >,
    interval: Duration,
) {
    let result: Result<(), LinkError> = async {
        loop {
            tokio::select! {
                _ = incoming.closed() => return Ok(()),
                frame = outgoing.recv() => {
                    let Some(frame) = frame else { return Ok(()) };
                    tokio::time::timeout(interval * 3, link.send(frame)).await.map_err(|_| LinkError::Closed(CloseReason::Timeout))??;
                }
                frame = link.receive() => {
                    let Some(frame) = frame? else { return Ok(()) };
                    if incoming.send(Ok((frame, tokio::time::Instant::now()))).await.is_err() { return Ok(()); }
                }
            }
        }
    }
    .await;
    if let Err(error) = result {
        let _ = incoming.send(Err(error)).await;
    }
}

pub(super) async fn make_hello(inner: &Inner) -> MachineHello {
    let mut ids: Vec<&str> = STANDARD_HARNESS_IDS.to_vec();
    let mut extra: Vec<_> = inner
        .factories
        .keys()
        .map(String::as_str)
        .filter(|id| !ids.contains(id))
        .collect();
    extra.sort_unstable();
    ids.extend(extra);
    let probes = inner.probes.lock().unwrap().clone();
    let harnesses = ids
        .iter()
        .map(|id| {
            let factory = inner.factories.get(*id);
            let probe = probes.get(*id);
            let defaults = factory.map(|f| f.defaults()).unwrap_or_default();
            HarnessInfo {
                default_environment_variables: defaults
                    .environment
                    .into_iter()
                    .map(|(name, value)| meerkat_protocol::EnvironmentVariable { name, value })
                    .collect(),
                default_launch_arguments: defaults.launch_arguments,
                capabilities: probe
                    .map(|probe| {
                        probe
                            .capabilities
                            .iter()
                            .map(|capability| capability.as_str().to_owned())
                            .collect()
                    })
                    .unwrap_or_default(),
                // The last list someone asked for; a fresh one comes on request.
                model_catalog: inner
                    .defaults
                    .get(*id)
                    .and_then(|config| inner.cli_versions.models(config)),
                model_catalog_error: String::new(),
                accounts: factory
                    .map(|factory| factory.accounts())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|account| meerkat_protocol::HarnessAccount {
                        id: account.id,
                        method: match account.method {
                            meerkat_harness::HarnessAccountMethod::Chatgpt => {
                                meerkat_protocol::HarnessAccountMethod::Chatgpt
                            }
                            meerkat_harness::HarnessAccountMethod::ApiKey => {
                                meerkat_protocol::HarnessAccountMethod::ApiKey
                            }
                        },
                        name: account.name,
                        label: account.label,
                        preset: account.preset,
                        protocol: account.protocol.map(|protocol| match protocol {
                            meerkat_harness::HarnessApiProtocol::OpenaiCompletions => {
                                meerkat_protocol::HarnessApiProtocol::OpenaiCompletions
                            }
                            meerkat_harness::HarnessApiProtocol::OpenaiResponses => {
                                meerkat_protocol::HarnessApiProtocol::OpenaiResponses
                            }
                            meerkat_harness::HarnessApiProtocol::AnthropicMessages => {
                                meerkat_protocol::HarnessApiProtocol::AnthropicMessages
                            }
                        }),
                        base_url: account.base_url,
                        manual_models: account.manual_models,
                        status: match account.status {
                            meerkat_harness::HarnessAccountStatus::Ok => {
                                meerkat_protocol::HarnessAccountStatus::Ok
                            }
                            meerkat_harness::HarnessAccountStatus::Error => {
                                meerkat_protocol::HarnessAccountStatus::Error
                            }
                        },
                    })
                    .collect(),
                harness_id: (*id).to_owned(),
                display_name: factory
                    .map(|factory| factory.info().display_name.clone())
                    .unwrap_or_else(|| match *id {
                        "builtin" => "Meerkat".into(),
                        "pi" => "Pi".into(),
                        "codex" => "Codex".into(),
                        _ => "Claude Code".into(),
                    }),
                availability: probe
                    .map(|probe| match probe.availability {
                        NativeHarnessAvailability::Available => HarnessAvailability::Available,
                        NativeHarnessAvailability::Unavailable => HarnessAvailability::Unavailable,
                        NativeHarnessAvailability::Unknown => HarnessAvailability::Unknown,
                    })
                    .unwrap_or(HarnessAvailability::Unavailable)
                    .into(),
                version: probe
                    .and_then(|probe| probe.version.clone())
                    .unwrap_or_default(),
                reason: probe
                    .and_then(|probe| probe.reason.clone())
                    .unwrap_or_else(|| {
                        if factory.is_some() {
                            String::new()
                        } else {
                            "not installed".into()
                        }
                    }),
            }
        })
        .collect();
    MachineHello {
        protocol_version: meerkat_protocol::PROTOCOL_VERSION,
        device_credential: inner.device_credential.clone(),
        machine_id: inner.config.machine_id.clone(),
        instance_id: inner.config.instance_id.clone(),
        machine_version: env!("CARGO_PKG_VERSION").into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        harnesses,
    }
}

pub(super) async fn publish_inventory(inner: &Inner) {
    send_frame(
        inner,
        MachineFrame {
            protocol_version: meerkat_protocol::PROTOCOL_VERSION,
            frame: Some(machine_frame::Frame::InventoryChanged(
                meerkat_protocol::InventoryChanged {
                    harnesses: make_hello(inner).await.harnesses,
                },
            )),
        },
    )
    .await;
}

async fn dispatch(
    inner: Arc<Inner>,
    frame: RuntimeFrame,
    received_at: tokio::time::Instant,
) -> Result<(), MachineError> {
    match frame.frame {
        Some(runtime_frame::Frame::CapabilityResponse(response)) => {
            super::proxy::response(&inner, response).await
        }
        Some(runtime_frame::Frame::ListModels(request)) => {
            let task = tokio::spawn(super::models::run(inner.clone(), request));
            let mut tasks = inner.assignment_tasks.lock().await;
            tasks.retain(|task| !task.is_finished());
            tasks.push(task);
        }
        Some(runtime_frame::Frame::SetHarnessCredential(request)) => {
            let task = tokio::spawn(super::accounts::run(inner.clone(), request));
            let mut tasks = inner.assignment_tasks.lock().await;
            tasks.retain(|task| !task.is_finished());
            tasks.push(task);
        }
        Some(runtime_frame::Frame::TestHarness(request)) => {
            let task = tokio::spawn(super::harness_test::run(
                inner.clone(),
                request,
                received_at,
            ));
            let mut tasks = inner.assignment_tasks.lock().await;
            tasks.retain(|task| !task.is_finished());
            tasks.push(task);
        }
        Some(runtime_frame::Frame::AssignExecution(assign)) => {
            let task_inner = inner.clone();
            let task = tokio::spawn(async move {
                handle_assignment(task_inner, assign).await;
            });
            let mut tasks = inner.assignment_tasks.lock().await;
            tasks.retain(|task| !task.is_finished());
            tasks.push(task);
        }
        Some(runtime_frame::Frame::DeliverSteer(steer)) => {
            let task_inner = inner.clone();
            let task = tokio::spawn(async move { handle_steer(&task_inner, steer).await });
            let mut tasks = inner.assignment_tasks.lock().await;
            tasks.retain(|task| !task.is_finished());
            tasks.push(task);
        }
        Some(runtime_frame::Frame::CancelExecution(cancel)) => {
            handle_cancel(&inner, cancel.execution, cancel.reason, cancel.force_close).await;
        }
        Some(runtime_frame::Frame::DeleteAgentFiles(request)) => {
            handle_delete_agent_files(&inner, request).await;
        }
        Some(runtime_frame::Frame::ExportAgentFiles(request)) => {
            spawn_task(
                &inner,
                super::relocation::handle_export(inner.clone(), request),
            )
            .await;
        }
        Some(runtime_frame::Frame::ReadAgentFiles(request)) => {
            spawn_task(
                &inner,
                super::relocation::handle_read(inner.clone(), request),
            )
            .await;
        }
        Some(runtime_frame::Frame::WriteAgentFiles(request)) => {
            spawn_task(
                &inner,
                super::relocation::handle_write(inner.clone(), request),
            )
            .await;
        }
        Some(runtime_frame::Frame::ReleaseAgentFiles(request)) => {
            spawn_task(
                &inner,
                super::relocation::handle_release(inner.clone(), request),
            )
            .await;
        }
        Some(runtime_frame::Frame::MonitorCommand(command)) => {
            spawn_task(
                &inner,
                super::monitors::handle_command(inner.clone(), command),
            )
            .await;
        }
        Some(runtime_frame::Frame::MonitorEventAck(ack)) => {
            super::monitors::handle_event_ack(&inner, ack).await;
        }
        Some(runtime_frame::Frame::ExecutionEventAck(ack)) => {
            if let Some(execution) = ack.execution {
                let key = assignment_key(execution.execution_id, execution.attempt);
                let mut pending = inner.pending_events.lock().await;
                if let Some(events) = pending.get_mut(&key) {
                    events.retain(|sequence, event| {
                        *sequence > ack.max_saved_sequence || terminal_protocol_event(event.kind)
                    });
                    if events.is_empty() {
                        pending.remove(&key);
                    }
                }
                drop(pending);
                let mut state = inner.state.lock().await;
                if let Some(events) = state.pending_events.get_mut(&key) {
                    events.retain(|sequence, event| {
                        *sequence > ack.max_saved_sequence || terminal_protocol_event(event.kind)
                    });
                    if events.is_empty() {
                        state.pending_events.remove(&key);
                    }
                    state.save(&inner.state_path)?;
                }
            }
        }
        Some(runtime_frame::Frame::ExecutionCommitted(committed)) => {
            if let Some(execution) = committed.execution {
                let key = assignment_key(execution.execution_id, execution.attempt);
                inner.pending_events.lock().await.remove(&key);
                let mut state = inner.state.lock().await;
                state.pending_events.remove(&key);
                state.accepted_assignments.remove(&key);
                state.accepted_steers.remove(&key);
                state.uploaded_resources.remove(&key);
                state.save(&inner.state_path)?;
            }
        }
        Some(runtime_frame::Frame::Hello(_) | runtime_frame::Frame::Heartbeat) => {}
        Some(runtime_frame::Frame::Shutdown(shutdown)) => {
            MachineHandle::cancel_inner(&inner, &shutdown.reason).await;
            let _ = inner.stop_tx.send(Some(shutdown.reason));
        }
        None => {
            return Err(MachineError::InvalidAssignment(
                "unknown_runtime_frame".into(),
            ));
        }
    }
    Ok(())
}

async fn spawn_task(inner: &Inner, work: impl std::future::Future<Output = ()> + Send + 'static) {
    let task = tokio::spawn(work);
    let mut tasks = inner.assignment_tasks.lock().await;
    tasks.retain(|task| !task.is_finished());
    tasks.push(task);
}

pub(super) async fn send_frame(inner: &Inner, frame: MachineFrame) {
    if let Some(sender) = inner.connection.read().await.clone() {
        let _ = sender.send(frame).await;
    }
}
