use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct PersistedSession {
    pub harness_id: String,
    pub native_session_id: String,
    pub config_fingerprint: String,
    pub recovery: SessionRecovery,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SessionRecovery {
    Ready,
    Interrupted,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(crate) struct PersistedState {
    #[serde(default)]
    pub accepted_steers: BTreeMap<String, BTreeMap<i64, meerkat_protocol::DeliveryResult>>,
    #[serde(default)]
    pub uploaded_resources: BTreeMap<String, BTreeMap<String, meerkat_protocol::ResourceRef>>,
    pub sessions: BTreeMap<String, PersistedSession>,
    pub accepted_assignments: BTreeMap<String, PersistedAssignment>,
    pub pending_events: BTreeMap<String, BTreeMap<u64, PersistedEvent>>,
    #[serde(default)]
    pub next_monitor_event_id: i64,
    #[serde(default)]
    pub pending_monitor_events: BTreeMap<i64, meerkat_protocol::MonitorEvent>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct PersistedAssignment {
    pub fingerprint: String,
    pub delivery: meerkat_protocol::DeliveryResult,
    pub lifecycle: AssignmentLifecycle,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AssignmentLifecycle {
    Active,
    Terminal,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct PersistedEvent {
    pub execution_id: i64,
    pub attempt: u32,
    pub sequence: u64,
    pub occurred_at: i64,
    pub kind: i32,
    pub payload: Vec<u8>,
}

impl PersistedState {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "state_path_has_no_parent")
        })?;
        fs::create_dir_all(parent)?;
        let temporary = path.with_extension("json.tmp");
        let mut file = fs::File::create(&temporary)?;
        file.write_all(
            &serde_json::to_vec(self)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
        )?;
        file.sync_all()?;
        drop(file);
        fs::rename(temporary, path)?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}

pub(crate) fn assignment_key(execution_id: i64, attempt: u32) -> String {
    format!("{execution_id}:{attempt}")
}
