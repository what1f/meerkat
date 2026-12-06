use crate::message::cid;
use crate::{DispatchReason, Result, Storage, StorageError};
use meerkat_core::{AgentId, ChannelId, WorkspaceId};
use rusqlite::{OptionalExtension, params};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonitorChatTarget {
    pub chat_id: i64,
    pub channel_id: ChannelId,
    pub provider_chat_id: String,
}

impl Storage {
    /// Resolve which conversation a background monitor should wake into.
    /// When `target` is given, verify that the Agent belongs to that conversation;
    /// otherwise prefer the current execution's conversation, then the Agent's most
    /// recent active conversation.
    pub fn resolve_monitor_chat(
        &self,
        workspace: &WorkspaceId,
        agent: &AgentId,
        execution_id: i64,
        target: Option<(&ChannelId, &str)>,
    ) -> Result<MonitorChatTarget> {
        let c = self.read_conn()?;
        if let Some((channel_id, provider_chat_id)) = target {
            let found: Option<(i64, String, String)> = c
                .query_row(
                    "SELECT c.chat_id,c.channel_id,c.provider_chat_id FROM chats c WHERE c.workspace_id=?1 AND c.channel_id=?3 AND c.provider_chat_id=?4 AND c.last_message_id IS NOT NULL AND (c.receiving_agent_id=?2 OR EXISTS(SELECT 1 FROM chat_receivers r WHERE r.chat_id=c.chat_id AND r.workspace_id=?1 AND r.agent_id=?2)) ORDER BY c.receiving_agent_id DESC LIMIT 1",
                    params![workspace.as_str(), agent.as_str(), channel_id.as_str(), provider_chat_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((chat_id, channel, provider_chat)) = found else {
                return Err(StorageError::Invalid("monitor_chat_unavailable".into()));
            };
            return Ok(MonitorChatTarget {
                chat_id,
                channel_id: cid(channel)?,
                provider_chat_id: provider_chat,
            });
        }

        let from_execution: Option<(i64, String, String)> = c
            .query_row(
                "SELECT c.chat_id,c.channel_id,c.provider_chat_id FROM executions e JOIN unread_snapshot_chats sc ON sc.snapshot_id=e.snapshot_id JOIN chats c ON c.chat_id=sc.chat_id WHERE e.execution_id=?1 AND e.workspace_id=?2 AND e.agent_id=?3 AND c.last_message_id IS NOT NULL ORDER BY sc.chat_id LIMIT 1",
                params![execution_id, workspace.as_str(), agent.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((chat_id, channel, provider_chat)) = from_execution {
            return Ok(MonitorChatTarget {
                chat_id,
                channel_id: cid(channel)?,
                provider_chat_id: provider_chat,
            });
        }

        let from_cursor: Option<(i64, String, String)> = c
            .query_row(
                "SELECT c.chat_id,c.channel_id,c.provider_chat_id FROM agent_chat_cursors cur JOIN chats c ON c.chat_id=cur.chat_id WHERE cur.workspace_id=?1 AND cur.agent_id=?2 AND c.last_message_id IS NOT NULL ORDER BY cur.updated_at DESC LIMIT 1",
                params![workspace.as_str(), agent.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((chat_id, channel, provider_chat)) = from_cursor {
            return Ok(MonitorChatTarget {
                chat_id,
                channel_id: cid(channel)?,
                provider_chat_id: provider_chat,
            });
        }

        Err(StorageError::Invalid("monitor_chat_unavailable".into()))
    }

    /// Persist a background monitor event as a pending inbox item for `agent`.
    /// Returns `Some(inbox_item_id)` when newly inserted, or `None` if the event
    /// was already recorded (idempotent replay) or the Agent/chat no longer exists.
    pub fn enqueue_monitor_event(
        &self,
        workspace: &WorkspaceId,
        agent: &AgentId,
        preferred_chat_id: i64,
        event_id: i64,
        reason: &DispatchReason,
        now: i64,
    ) -> Result<Option<i64>> {
        let mut c = self.conn()?;
        let t = c.transaction()?;
        let agent_exists: bool = t.query_row(
            "SELECT EXISTS(SELECT 1 FROM agents WHERE workspace_id=?1 AND agent_id=?2)",
            params![workspace.as_str(), agent.as_str()],
            |row| row.get(0),
        )?;
        if !agent_exists {
            return Ok(None);
        }
        let chat_id: Option<i64> = if preferred_chat_id > 0 {
            t.query_row(
                "SELECT chat_id FROM chats WHERE chat_id=?1 AND workspace_id=?2 AND last_message_id IS NOT NULL",
                params![preferred_chat_id, workspace.as_str()],
                |row| row.get(0),
            )
            .optional()?
        } else {
            None
        };
        let chat_id = match chat_id {
            Some(chat_id) => Some(chat_id),
            None => t
                .query_row(
                    "SELECT c.chat_id FROM agent_chat_cursors cur JOIN chats c ON c.chat_id=cur.chat_id WHERE cur.workspace_id=?1 AND cur.agent_id=?2 AND c.last_message_id IS NOT NULL ORDER BY cur.updated_at DESC LIMIT 1",
                    params![workspace.as_str(), agent.as_str()],
                    |row| row.get(0),
                )
                .optional()?,
        };
        let Some(chat_id) = chat_id else {
            return Ok(None);
        };
        let reason_json = serde_json::to_string(reason)?;
        let changed = t.execute(
            "INSERT OR IGNORE INTO agent_inbox_items(workspace_id,agent_id,chat_id,source_id,source_kind,trigger_reason_json,available_at,state,created_at,updated_at) VALUES(?1,?2,?3,?4,'monitor',?5,?6,'pending',?6,?6)",
            params![
                workspace.as_str(),
                agent.as_str(),
                chat_id,
                event_id,
                reason_json,
                now
            ],
        )?;
        let inbox_item_id = if changed == 1 {
            Some(t.last_insert_rowid())
        } else {
            None
        };
        t.commit()?;
        Ok(inbox_item_id)
    }
}
