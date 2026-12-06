use super::*;
use meerkat_core::ChannelId;
use meerkat_protocol::{AgentRef, MonitorAction, MonitorEventKind, MonitorNotifyMode};
use meerkat_storage::StorageError;

pub(crate) const DEFAULT_MONITOR_TIMEOUT_SECONDS: u64 = 1_800;
pub(crate) const MAX_MONITOR_TIMEOUT_SECONDS: u64 = 86_400;
pub(crate) const MIN_STALL_SECONDS: u64 = 1;
pub(crate) const MAX_STALL_SECONDS: u64 = 3_600;
pub(crate) const DEFAULT_TAIL_LINES: u32 = 50;
pub(crate) const MAX_TAIL_LINES: u32 = 200;

pub(crate) fn monitor_event_kind_str(kind: MonitorEventKind) -> &'static str {
    match kind {
        MonitorEventKind::Lines => "lines",
        MonitorEventKind::Stalled => "stalled",
        MonitorEventKind::Exited => "exited",
        MonitorEventKind::Timeout => "timeout",
        MonitorEventKind::Flood => "flood",
        MonitorEventKind::Restarted => "restarted",
    }
}

pub(crate) fn render_monitor_event_markdown(
    monitor_id: &str,
    name: &str,
    event_kind: &str,
    exit_code: Option<i32>,
    output_path: &str,
    lines: &[String],
) -> String {
    let mut text = match event_kind {
        "lines" => format!("后台监控「{name}」[id={monitor_id}] 有新输出（日志：{output_path}）："),
        "stalled" => format!(
            "后台监控「{name}」[id={monitor_id}] 长时间无输出，可能正在等待交互输入（日志：{output_path}）。可用 monitor_read 查看日志，或用 monitor_stop 停止后改用非交互参数重启。"
        ),
        "timeout" => {
            format!("后台监控「{name}」[id={monitor_id}] 已超时停止（日志：{output_path}）。")
        }
        "flood" => format!(
            "后台监控「{name}」[id={monitor_id}] 因输出过快（超过 200 行/分钟）已自动停止（日志：{output_path}）。请过滤输出（如 grep --line-buffered）后重新启动。"
        ),
        "restarted" => format!(
            "后台监控「{name}」[id={monitor_id}] 因工作机重启已中断（日志：{output_path}）。如仍需跟进请重新启动。"
        ),
        _ => match exit_code {
            Some(code) => format!(
                "后台监控「{name}」[id={monitor_id}] 已退出（exit_code={code}，日志：{output_path}）。"
            ),
            None => format!("后台监控「{name}」[id={monitor_id}] 已退出（日志：{output_path}）。"),
        },
    };
    if !lines.is_empty() {
        text.push_str("\n```\n");
        text.push_str(&lines.join("\n"));
        text.push_str("\n```");
    }
    text
}

impl RuntimeApplication {
    /// The Agent's `monitor_*` tools; None for any other tool.
    pub(crate) async fn invoke_monitor_tool(
        &self,
        name: &str,
        validated: &ValidatedRunContext,
        arguments: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>, RuntimeError> {
        let workspace = &validated.workspace_id;
        let agent = &validated.agent_id;
        let agent_ref = AgentRef {
            workspace_id: workspace.to_string(),
            agent_id: agent.to_string(),
        };
        let machine_id = &validated.agent.machine_id;
        let action = match name {
            "monitor_start" => {
                let object = arguments.as_object().ok_or_else(|| {
                    RuntimeError::Application("tool arguments must be an object".into())
                })?;
                let req_str = |key: &str| {
                    object
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .ok_or_else(|| RuntimeError::Application(format!("{key} required")))
                };
                let opt_str = |key: &str| {
                    object
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                };
                let title = req_str("name")?.to_owned();
                let command = req_str("command")?.to_owned();
                let cwd = opt_str("cwd");
                let notify = match opt_str("notify").as_deref() {
                    None | Some("lines") => MonitorNotifyMode::Lines,
                    Some("exit") => MonitorNotifyMode::Exit,
                    Some(_) => {
                        return Err(RuntimeError::Application(
                            "notify must be 'lines' or 'exit'".into(),
                        ));
                    }
                };
                let timeout_seconds = match object.get("timeout_seconds") {
                    None => DEFAULT_MONITOR_TIMEOUT_SECONDS,
                    Some(value) => {
                        let seconds = value.as_u64().ok_or_else(|| {
                            RuntimeError::Application(
                                "timeout_seconds must be a positive integer".into(),
                            )
                        })?;
                        if !(1..=MAX_MONITOR_TIMEOUT_SECONDS).contains(&seconds) {
                            return Err(RuntimeError::Application(format!(
                                "timeout_seconds must be between 1 and {MAX_MONITOR_TIMEOUT_SECONDS}"
                            )));
                        }
                        seconds
                    }
                };
                let stall_seconds = match object.get("stall_seconds") {
                    None => None,
                    Some(value) => {
                        let seconds = value.as_u64().ok_or_else(|| {
                            RuntimeError::Application(
                                "stall_seconds must be a non-negative integer".into(),
                            )
                        })?;
                        if seconds != 0
                            && !(MIN_STALL_SECONDS..=MAX_STALL_SECONDS).contains(&seconds)
                        {
                            return Err(RuntimeError::Application(format!(
                                "stall_seconds must be 0 (disabled) or between {MIN_STALL_SECONDS} and {MAX_STALL_SECONDS}"
                            )));
                        }
                        Some(seconds)
                    }
                };

                let channel_arg = opt_str("channel_id");
                let chat_arg = opt_str("chat_id");
                let target = match (channel_arg, chat_arg) {
                    (Some(channel), Some(chat)) => {
                        let channel_id = ChannelId::new(channel)
                            .map_err(|error| RuntimeError::InvalidCore(error.to_string()))?;
                        Some((channel_id, chat))
                    }
                    (None, None) => None,
                    _ => {
                        return Err(RuntimeError::Application(
                            "channel_id and chat_id must be provided together".into(),
                        ));
                    }
                };
                let database = self.runtime()?.database().clone();
                let target_chat = database
                    .resolve_monitor_chat(
                        workspace,
                        agent,
                        validated.execution_id,
                        target.as_ref().map(|(c, chat)| (c, chat.as_str())),
                    )
                    .await
                    .map_err(|error| match error {
                        StorageError::Invalid(_) => RuntimeError::Application(
                            "You can only bind a monitor to a conversation you belong to.".into(),
                        ),
                        error => error.into(),
                    })?;

                MonitorAction::Start {
                    name: title,
                    command,
                    cwd,
                    notify,
                    timeout_seconds,
                    stall_seconds,
                    chat_id: target_chat.chat_id,
                    channel_id: target_chat.channel_id.to_string(),
                    provider_chat_id: target_chat.provider_chat_id,
                    environment: validated.agent.harness.environment_variables.clone(),
                }
            }
            "monitor_list" => MonitorAction::List,
            "monitor_read" => {
                let object = arguments.as_object().ok_or_else(|| {
                    RuntimeError::Application("tool arguments must be an object".into())
                })?;
                let monitor_id = object
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| RuntimeError::Application("id required".into()))?
                    .to_owned();
                let tail_lines = match object.get("tail_lines") {
                    None => DEFAULT_TAIL_LINES,
                    Some(value) => {
                        let lines = value.as_u64().ok_or_else(|| {
                            RuntimeError::Application(
                                "tail_lines must be a positive integer".into(),
                            )
                        })?;
                        if !(1..=u64::from(MAX_TAIL_LINES)).contains(&lines) {
                            return Err(RuntimeError::Application(format!(
                                "tail_lines must be between 1 and {MAX_TAIL_LINES}"
                            )));
                        }
                        lines as u32
                    }
                };
                MonitorAction::Read {
                    monitor_id,
                    tail_lines,
                }
            }
            "monitor_stop" => {
                let object = arguments.as_object().ok_or_else(|| {
                    RuntimeError::Application("tool arguments must be an object".into())
                })?;
                let monitor_id = object
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| RuntimeError::Application("id required".into()))?
                    .to_owned();
                MonitorAction::Stop { monitor_id }
            }
            _ => return Ok(None),
        };
        let value = self
            .machine_broker()
            .monitor_command(machine_id, agent_ref, action)
            .await?;
        Ok(Some(value))
    }
}
