//! Canonical JSON Machine link vocabulary.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ActiveAttempt {
    pub execution: Option<ExecutionRef>,
    pub last_event_sequence: u64,
    pub harness_process_state: String,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct AgentRef {
    pub workspace_id: String,
    pub agent_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct AgentRuntimeProfile {
    pub agent: Option<AgentRef>,
    pub name: String,
    pub role: String,
    pub bio: String,
    #[serde(default)]
    pub soul: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct AssignExecution {
    pub execution: Option<ExecutionRef>,
    pub workspace: Option<WorkspaceRef>,
    pub agent: Option<AgentRuntimeProfile>,
    pub harness: Option<HarnessConfig>,
    pub session: Option<SessionDirective>,
    pub initial_delivery: Option<Delivery>,
    pub system_prompt: String,
    pub tools: Vec<ToolDefinition>,
    pub cli_commands: Vec<CliCommand>,
    pub resources: Vec<ResourceRef>,
    pub execution_token: String,
    pub created_at: i64,
    /// Context rebuilt from Runtime records. Machine places it before the
    /// delivery only when the Harness starts a fresh native session.
    #[serde(default)]
    pub recovery_markdown: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct AssignmentResult {
    pub execution: Option<ExecutionRef>,
    pub accepted: bool,
    pub error_code: String,
    pub error_message: String,
    pub failure: Option<AttemptFailure>,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct AttemptFailure {
    pub code: String,
    pub category: String,
    pub retryable: bool,
    pub fingerprint: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct CancelExecution {
    pub execution: Option<ExecutionRef>,
    pub reason: String,
    pub force_close: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct CliCommand {
    pub name: String,
    pub description: String,
    pub argv: Vec<String>,
    #[serde(default)]
    pub wraps: String,
    #[serde(default)]
    pub private_directories: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct MachineHeartbeat {
    pub machine_id: String,
    pub instance_id: String,
    pub sent_at: i64,
    pub active_attempts: Vec<ActiveAttempt>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct MachineHello {
    pub device_credential: String,
    pub protocol_version: u32,
    pub machine_id: String,
    pub instance_id: String,
    pub machine_version: String,
    pub os: String,
    pub arch: String,
    pub harnesses: Vec<HarnessInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct DeleteAgentFiles {
    pub request_id: String,
    pub agent: Option<AgentRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct DeleteAgentFilesResult {
    pub request_id: String,
    pub success: bool,
    pub error_code: String,
    pub error_message: String,
}

/// Pack the Agent home into an archive the Runtime then reads in chunks.
/// Any earlier archive for the Agent is replaced.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ExportAgentFiles {
    pub request_id: String,
    pub agent: Option<AgentRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ReadAgentFiles {
    pub request_id: String,
    pub agent: Option<AgentRef>,
    pub offset: u64,
    pub length: u64,
}

/// One chunk of an archive for this Machine. The chunk marked `eof` checks
/// `size` and `sha256` and replaces the Agent home with the archive contents.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct WriteAgentFiles {
    pub request_id: String,
    pub agent: Option<AgentRef>,
    pub offset: u64,
    #[serde(with = "crate::management::base64_bytes")]
    pub bytes: Vec<u8>,
    pub eof: bool,
    pub size: u64,
    pub sha256: String,
}

/// Drop any archive kept for the Agent, sent or received.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ReleaseAgentFiles {
    pub request_id: String,
    pub agent: Option<AgentRef>,
}

/// Answer to every Agent file request; `size`, `sha256` and `bytes` are set
/// by export and read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct AgentFilesResult {
    pub request_id: String,
    pub success: bool,
    pub error_code: String,
    pub error_message: String,
    pub size: u64,
    pub sha256: String,
    #[serde(with = "crate::management::base64_bytes")]
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct DeliverSteer {
    pub execution: Option<ExecutionRef>,
    pub delivery: Option<Delivery>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct Delivery {
    pub delivery_id: i64,
    pub kind: i32,
    pub rendered_markdown: String,
    pub snapshot_id: i64,
    pub trigger_reasons: Vec<String>,
    pub resources: Vec<ResourceRef>,
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct DeliveryResult {
    pub execution: Option<ExecutionRef>,
    pub delivery_id: i64,
    pub accepted: bool,
    pub error_code: String,
    pub error_message: String,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct EnvironmentVariable {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ExecutionCommitted {
    pub execution: Option<ExecutionRef>,
    pub committed_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ExecutionEvent {
    pub execution: Option<ExecutionRef>,
    pub sequence: u64,
    pub occurred_at: i64,
    pub kind: i32,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ExecutionEventAck {
    pub execution: Option<ExecutionRef>,
    pub max_saved_sequence: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, Eq, Hash)]
pub struct ExecutionRef {
    pub execution_id: i64,
    pub attempt: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct HarnessConfig {
    pub harness_id: String,
    pub executable_path: String,
    pub launch_arguments: Vec<String>,
    pub model: String,
    pub thinking_level: String,
    pub environment_variables: Vec<EnvironmentVariable>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct HarnessInfo {
    pub harness_id: String,
    pub display_name: String,
    pub availability: i32,
    pub version: String,
    pub reason: String,
    pub model_catalog: Option<ModelCatalog>,
    pub model_catalog_error: String,
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub default_environment_variables: Vec<EnvironmentVariable>,
    #[serde(default)]
    pub default_launch_arguments: Vec<String>,
    /// Configured provider accounts of a Harness that holds its own sign-ins.
    #[serde(default)]
    pub accounts: Vec<HarnessAccount>,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HarnessAccountMethod {
    Chatgpt,
    ApiKey,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum HarnessApiProtocol {
    #[default]
    OpenaiCompletions,
    OpenaiResponses,
    AnthropicMessages,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HarnessAccountStatus {
    #[default]
    Ok,
    Error,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
pub struct HarnessAccount {
    pub id: String,
    pub method: HarnessAccountMethod,
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub protocol: Option<HarnessApiProtocol>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub manual_models: Vec<String>,
    #[serde(default)]
    pub status: HarnessAccountStatus,
}

/// Credentials for a Harness that keeps its own provider accounts. Each Machine
/// gets its own authorization; the Runtime never keeps a copy.
#[derive(Clone, PartialEq, Serialize, Deserialize, Eq)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum HarnessCredential {
    Chatgpt {
        auth_json: String,
    },
    ApiKey {
        name: String,
        #[serde(default)]
        preset: Option<String>,
        #[serde(default)]
        protocol: HarnessApiProtocol,
        base_url: String,
        api_key: String,
        #[serde(default)]
        manual_models: Vec<String>,
    },
}

impl std::fmt::Debug for HarnessCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Chatgpt { .. } => formatter.write_str("HarnessCredential::Chatgpt"),
            Self::ApiKey {
                name,
                protocol,
                base_url,
                ..
            } => {
                write!(
                    formatter,
                    "HarnessCredential::ApiKey({name}, {protocol:?}, {base_url})"
                )
            }
        }
    }
}

/// Add/update (`Some`) or remove (`None`) a Harness provider account on one Machine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
pub struct SetHarnessCredential {
    pub request_id: String,
    pub harness_id: String,
    #[serde(default)]
    pub provider_id: Option<String>,
    pub credential: Option<HarnessCredential>,
}

/// Empty `error` means the Machine stored the change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
pub struct SetHarnessCredentialResult {
    pub request_id: String,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct InventoryChanged {
    pub harnesses: Vec<HarnessInfo>,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ModelCatalog {
    pub models: Vec<ModelCatalogItem>,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ModelCatalogItem {
    pub model_id: String,
    pub display_name: String,
    pub description: String,
    pub available: bool,
    pub supported_thinking_levels: Vec<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub provider_name: Option<String>,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ResourceRef {
    pub resource_id: i64,
    pub file_name: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ResourceTransferResult {
    pub transfer_id: String,
    pub success: bool,
    pub error_code: String,
    pub error_message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct RuntimeHello {
    pub protocol_version: u32,
    pub runtime_instance_id: String,
    pub heartbeat_interval_ms: u64,
    pub max_message_bytes: u64,
    #[serde(default)]
    pub routes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct SessionDirective {
    pub logical_session_id: String,
    pub action: i32,
    pub native_session_id: Option<String>,
    pub config_fingerprint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct Shutdown {
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema_json: String,
    pub output_schema_json: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ToolError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct ToolResult {
    pub execution: Option<ExecutionRef>,
    pub tool_call_id: String,
    pub success: bool,
    pub content_markdown: String,
    pub structured_content_json: String,
    pub resources: Vec<ResourceRef>,
    pub error: Option<ToolError>,
}

#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct WorkspaceRef {
    pub workspace_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum MachinePayload {
    CapabilityRequest(CapabilityRequest),
    Hello(MachineHello),
    Heartbeat(MachineHeartbeat),
    AssignmentResult(AssignmentResult),
    ExecutionEvent(ExecutionEvent),
    DeliveryResult(DeliveryResult),
    ResourceTransferResult(ResourceTransferResult),
    InventoryChanged(InventoryChanged),
    DeleteAgentFilesResult(DeleteAgentFilesResult),
    AgentFilesResult(AgentFilesResult),
    TestHarnessResult(TestHarnessResult),
    ListModelsResult(ListModelsResult),
    SetHarnessCredentialResult(SetHarnessCredentialResult),
    MonitorCommandResult(MonitorCommandResult),
    MonitorEvent(MonitorEvent),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum RuntimePayload {
    CapabilityResponse(CapabilityResponse),
    Heartbeat,
    Hello(RuntimeHello),
    AssignExecution(AssignExecution),
    DeliverSteer(DeliverSteer),
    CancelExecution(CancelExecution),
    ExecutionEventAck(ExecutionEventAck),
    ExecutionCommitted(ExecutionCommitted),
    Shutdown(Shutdown),
    DeleteAgentFiles(DeleteAgentFiles),
    ExportAgentFiles(ExportAgentFiles),
    ReadAgentFiles(ReadAgentFiles),
    WriteAgentFiles(WriteAgentFiles),
    ReleaseAgentFiles(ReleaseAgentFiles),
    TestHarness(TestHarness),
    ListModels(ListModels),
    SetHarnessCredential(SetHarnessCredential),
    MonitorCommand(MonitorCommand),
    MonitorEventAck(MonitorEventAck),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairMachineRequest {
    pub code: String,
    pub display_name: String,
    pub os: String,
    pub version: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairMachineResponse {
    pub machine_id: String,
    pub device_credential: String,
    #[serde(default)]
    pub routes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct CapabilityRequest {
    pub request_id: String,
    pub method: String,
    pub context: Option<AgentRunContext>,
    pub payload: Vec<u8>,
    pub offset: u64,
    pub eof: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct CapabilityResponse {
    pub request_id: String,
    pub payload: Vec<u8>,
    pub offset: u64,
    pub eof: bool,
    pub error_code: i32,
    pub error_message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Eq)]
pub struct AgentRunContext {
    pub execution: Option<ExecutionRef>,
    pub execution_token: String,
}

pub use crate::wire::{MachineFrame, RuntimeFrame};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
pub struct TestHarness {
    pub request_id: String,
    pub harness: HarnessConfig,
    pub budget_millis: u64,
}

/// Ask a Machine for a CLI's models now; nothing lists them on its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
pub struct ListModels {
    pub request_id: String,
    pub harness_id: String,
    #[serde(default)]
    pub provider_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
pub struct ListModelsResult {
    pub request_id: String,
    pub catalog: Option<ModelCatalog>,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Eq)]
pub struct TestHarnessResult {
    pub request_id: String,
    pub result: crate::management::TestHarnessResponse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorNotifyMode {
    Lines,
    Exit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum MonitorAction {
    Start {
        name: String,
        command: String,
        #[serde(default)]
        cwd: Option<String>,
        notify: MonitorNotifyMode,
        timeout_seconds: u64,
        #[serde(default)]
        stall_seconds: Option<u64>,
        chat_id: i64,
        channel_id: String,
        provider_chat_id: String,
        #[serde(default)]
        environment: Vec<EnvironmentVariable>,
    },
    List,
    Read {
        monitor_id: String,
        tail_lines: u32,
    },
    Stop {
        monitor_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorCommand {
    pub request_id: String,
    pub agent: Option<AgentRef>,
    pub action: MonitorAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorCommandResult {
    pub request_id: String,
    pub ok: bool,
    pub payload_json: String,
    pub error: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorEventKind {
    Lines,
    Stalled,
    Exited,
    Timeout,
    Flood,
    Restarted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorEvent {
    pub event_id: i64,
    pub agent: Option<AgentRef>,
    pub chat_id: i64,
    pub channel_id: String,
    pub provider_chat_id: String,
    pub monitor_id: String,
    pub name: String,
    pub kind: MonitorEventKind,
    #[serde(default)]
    pub exit_code: Option<i32>,
    pub output_path: String,
    #[serde(default)]
    pub lines: Vec<String>,
    pub occurred_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorEventAck {
    pub event_id: i64,
}
