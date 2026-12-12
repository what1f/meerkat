use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use tokio_stream::Stream;

pub type HarnessFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, HarnessError>> + Send + 'a>>;
pub type AgentEventStream =
    Pin<Box<dyn Stream<Item = Result<AgentEvent, HarnessError>> + Send + 'static>>;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HarnessInfo {
    pub harness_id: String,
    pub display_name: String,
}

impl HarnessInfo {
    pub fn new(
        harness_id: impl Into<String>,
        display_name: impl Into<String>,
    ) -> Result<Self, HarnessError> {
        let value = Self {
            harness_id: harness_id.into(),
            display_name: display_name.into(),
        };
        validate_harness_id(&value.harness_id)?;
        if value.display_name.trim().is_empty() {
            return Err(HarnessError::invalid_config("display_name is empty"));
        }
        Ok(value)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModelRef {
    pub model_id: String,
    pub display_name: String,
}

impl ModelRef {
    pub fn new(model_id: impl Into<String>, display_name: impl Into<String>) -> Self {
        Self {
            model_id: model_id.into(),
            display_name: display_name.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct NativeModel {
    pub id: String,
    pub name: String,
    pub description: String,
    pub thinking_levels: Vec<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub provider_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum HarnessCapability {
    SystemPrompt,
    Streaming,
    Resume,
    Steer,
    Cancel,
    Tools,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HarnessAvailability {
    Available,
    Unavailable,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProbeResult {
    pub info: HarnessInfo,
    pub availability: HarnessAvailability,
    pub version: Option<String>,
    pub capabilities: BTreeSet<HarnessCapability>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HarnessConfig {
    pub harness_id: String,
    pub model: ModelRef,
    pub thinking_level: String,
    pub cli_path: PathBuf,
    pub launch_arguments: Vec<String>,
    pub environment: BTreeMap<String, String>,
    pub config_fingerprint: String,
}

impl HarnessCapability {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SystemPrompt => "system_prompt",
            Self::Streaming => "streaming",
            Self::Resume => "resume",
            Self::Steer => "steer",
            Self::Cancel => "cancel",
            Self::Tools => "tools",
        }
    }
}

impl HarnessConfig {
    pub fn validate(&self) -> Result<(), HarnessError> {
        self.validate_executable()?;
        if self.model.model_id.trim().is_empty() {
            return Err(HarnessError::invalid_config("model_id is empty"));
        }
        if self.config_fingerprint.trim().is_empty() {
            return Err(HarnessError::invalid_config("config_fingerprint is empty"));
        }
        Ok(())
    }
    pub fn validate_executable(&self) -> Result<(), HarnessError> {
        validate_harness_id(&self.harness_id)?;
        if self.cli_path.as_os_str().is_empty() {
            return Err(HarnessError::invalid_config("cli_path is empty"));
        }
        if self.environment.keys().any(|key| key.is_empty()) {
            return Err(HarnessError::invalid_config(
                "environment variable name is empty",
            ));
        }
        Ok(())
    }
}

fn validate_harness_id(value: &str) -> Result<(), HarnessError> {
    let valid = !value.is_empty()
        && value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    if !valid {
        return Err(HarnessError::invalid_config("invalid harness_id"));
    }
    if value == "dcc" {
        return Err(HarnessError::invalid_config(
            "dcc is a CLI path choice, not a harness_id",
        ));
    }
    Ok(())
}

/// Native permission policy shared by all adapters.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionPolicy {
    #[default]
    FullAccess,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SessionRequest {
    pub permission_policy: PermissionPolicy,
    pub config: HarnessConfig,
    pub working_directory: PathBuf,
    pub system_prompt: String,
    pub tools: Vec<ToolDefinition>,
    pub native_session_id: Option<String>,
    /// Version of `config.cli_path` as last detected by the Machine.
    #[serde(default)]
    pub cli_version: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionHealth {
    Starting,
    Healthy,
    Broken,
    Cancelled,
    Closed,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SessionEntry {
    pub harness_id: String,
    pub native_session_id: String,
    pub config_fingerprint: String,
    pub health: SessionHealth,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ExecuteRequest {
    pub input: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct AgentEvent {
    pub sequence: u64,
    #[serde(flatten)]
    pub kind: AgentEventKind,
}

impl AgentEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.kind,
            AgentEventKind::Completed { .. }
                | AgentEventKind::Failed { .. }
                | AgentEventKind::Cancelled { .. }
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentEventKind {
    Started,
    NativeSessionBound {
        native_session_id: String,
    },
    AssistantDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    ToolStarted {
        tool_call_id: String,
        tool_name: String,
        arguments: Value,
    },
    ToolFinished {
        tool_call_id: String,
        success: bool,
        output: Value,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
    },
    Warning {
        message: String,
    },
    Completed {
        final_output: String,
    },
    Failed {
        code: String,
        message: String,
        failure: Option<HarnessFailure>,
    },
    Cancelled {
        reason: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SteerReceipt {
    pub delivery_id: String,
    pub accepted: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ToolResultResource {
    pub local_path: PathBuf,
    pub file_name: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ToolResultError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ToolResultRequest {
    pub tool_call_id: String,
    pub success: bool,
    pub content_markdown: String,
    pub structured_content: Value,
    pub resources: Vec<ToolResultResource>,
    pub error: Option<ToolResultError>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ToolResultReceipt {
    pub tool_call_id: String,
    pub already_applied: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CancelReceipt {
    pub accepted: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CloseReceipt {
    pub already_closed: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HarnessErrorCode {
    InvalidConfig,
    Unavailable,
    SpawnFailed,
    BindFailed,
    SessionNotFound,
    InvalidEvent,
    StreamInterrupted,
    InvalidState,
    Timeout,
    Io,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HarnessFailure {
    pub code: String,
    pub category: FailureCategory,
    pub retryable: bool,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FailureCategory {
    Configuration,
    Authentication,
    RateLimit,
    Transient,
    /// Runtime and Machine disagree about ownership of an active run.
    Conflict,
    Agent,
    Cancelled,
    Timeout,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HarnessError {
    pub code: HarnessErrorCode,
    pub message: String,
    pub failure: HarnessFailure,
}

impl HarnessError {
    pub fn new(code: HarnessErrorCode, message: impl Into<String>) -> Self {
        let message = message.into();
        let category = match code {
            HarnessErrorCode::InvalidConfig | HarnessErrorCode::Unavailable => {
                FailureCategory::Configuration
            }
            HarnessErrorCode::Timeout => FailureCategory::Timeout,
            HarnessErrorCode::SpawnFailed
            | HarnessErrorCode::StreamInterrupted
            | HarnessErrorCode::Io => FailureCategory::Transient,
            _ => FailureCategory::Agent,
        };
        Self {
            code,
            failure: HarnessFailure {
                code: format!(
                    "harness_{}",
                    serde_json::to_value(code)
                        .expect("error code")
                        .as_str()
                        .expect("error code string")
                ),
                category,
                retryable: matches!(
                    category,
                    FailureCategory::Transient | FailureCategory::Timeout
                ),
                detail: message.clone(),
            },
            message,
        }
    }

    pub fn invalid_config(message: impl Into<String>) -> Self {
        Self::new(HarnessErrorCode::InvalidConfig, message)
    }
}

impl fmt::Display for HarnessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for HarnessError {}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct HarnessDefaults {
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub launch_arguments: Vec<String>,
}
/// How a Harness that holds its own account is signed in.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HarnessAccountMethod {
    Chatgpt,
    ApiKey,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum HarnessApiProtocol {
    #[default]
    OpenaiCompletions,
    OpenaiResponses,
    AnthropicMessages,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HarnessAccountStatus {
    #[default]
    Ok,
    Error,
}

/// Sign-in / provider entry a Harness reports from its own files, without starting a CLI.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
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

/// Credentials handed to a Harness that keeps its own provider accounts.
#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum HarnessCredential {
    /// The auth file written by a completed browser sign-in.
    Chatgpt { auth_json: String },
    /// An API-key backed provider speaking Chat Completions, Responses, or Anthropic Messages.
    ApiKey {
        name: String,
        #[serde(default)]
        preset: Option<String>,
        #[serde(default)]
        protocol: HarnessApiProtocol,
        base_url: String,
        /// Empty when updating an existing provider while keeping its saved key.
        api_key: String,
        #[serde(default)]
        manual_models: Vec<String>,
    },
}

impl fmt::Debug for HarnessCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print secrets.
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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HarnessTestPlan {
    pub request: SessionRequest,
    pub input: String,
}

pub trait HarnessFactory: Send + Sync {
    fn info(&self) -> &HarnessInfo;
    fn defaults(&self) -> HarnessDefaults {
        HarnessDefaults::default()
    }
    fn test<'a>(&'a self, request: SessionRequest) -> HarnessFuture<'a, HarnessTestPlan> {
        Box::pin(async move {
            Ok(HarnessTestPlan {
                request,
                input: "Hello! Please reply with a short greeting.".into(),
            })
        })
    }
    fn probe<'a>(&'a self, config: &'a HarnessConfig) -> HarnessFuture<'a, ProbeResult>;
    /// What the adapter supports, known without starting the native CLI.
    fn capabilities(&self, _config: &HarnessConfig) -> BTreeSet<HarnessCapability> {
        BTreeSet::new()
    }
    fn models<'a>(&'a self, _config: &'a HarnessConfig) -> HarnessFuture<'a, Vec<NativeModel>> {
        Box::pin(async {
            Err(HarnessError::new(
                HarnessErrorCode::Unavailable,
                "This Harness does not provide a model directory",
            ))
        })
    }
    /// Refresh models for one provider (or all providers when `provider_id` is `None`),
    /// returning the full aggregated catalog.
    fn refresh_models<'a>(
        &'a self,
        config: &'a HarnessConfig,
        _provider_id: Option<&'a str>,
    ) -> HarnessFuture<'a, Vec<NativeModel>> {
        self.models(config)
    }
    /// Configured provider accounts for Harnesses that hold their own sign-ins.
    /// Read from files only; never starts the native CLI.
    fn accounts(&self) -> Vec<HarnessAccount> {
        Vec::new()
    }
    /// Whether this Harness keeps its own accounts (see [`Self::accounts`]).
    fn has_account(&self) -> bool {
        false
    }
    /// Add or update a provider credential, or remove one (`provider_id = Some`) /
    /// all (`provider_id = None`) when `credential` is `None`.
    fn set_credential<'a>(
        &'a self,
        _provider_id: Option<&'a str>,
        _credential: Option<HarnessCredential>,
    ) -> HarnessFuture<'a, ()> {
        Box::pin(async {
            Err(HarnessError::new(
                HarnessErrorCode::Unavailable,
                "This Harness does not keep an account",
            ))
        })
    }
    fn start<'a>(&'a self, request: SessionRequest) -> HarnessFuture<'a, Box<dyn HarnessSession>>;
    /// Start within a caller's local monotonic deadline. Adapters with a
    /// synchronous bind wait must bound it too, and reap their owned process
    /// group before returning a startup timeout.
    fn start_before<'a>(
        &'a self,
        request: SessionRequest,
        deadline: std::time::Instant,
    ) -> HarnessFuture<'a, Box<dyn HarnessSession>> {
        Box::pin(async move {
            if std::time::Instant::now() >= deadline {
                return Err(HarnessError::new(
                    HarnessErrorCode::Timeout,
                    "Harness startup timed out",
                ));
            }
            tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.start(request),
            )
            .await
            .map_err(|_| {
                HarnessError::new(HarnessErrorCode::Timeout, "Harness startup timed out")
            })?
        })
    }
    fn resume<'a>(&'a self, request: SessionRequest) -> HarnessFuture<'a, Box<dyn HarnessSession>>;
}

pub trait HarnessSession: Send + Sync {
    fn entry(&self) -> SessionEntry;
    /// Opt in only when the native transport supports multiple completed turns.
    fn reusable(&self) -> bool {
        false
    }
    /// Refresh attempt-local state before an idle session is reused.
    fn rebind<'a>(&'a self, _request: SessionRequest) -> HarnessFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    /// The isolated native process group, including tools spawned by the CLI.
    /// Capture this before cancellation: an adapter may reap the parent early.
    fn process_group_id(&self) -> Option<u32> {
        None
    }
    /// Whether this session still owns active in-flight background work (for
    /// example a detached shell process) that must prevent idle eviction.
    fn has_active_background_work(&self) -> bool {
        false
    }

    fn execute<'a>(&'a self, request: ExecuteRequest) -> HarnessFuture<'a, AgentEventStream>;
    fn steer<'a>(&'a self, delivery_id: String, input: String) -> HarnessFuture<'a, SteerReceipt>;
    fn tool_result<'a>(
        &'a self,
        request: ToolResultRequest,
    ) -> HarnessFuture<'a, ToolResultReceipt>;
    fn cancel<'a>(&'a self, reason: String) -> HarnessFuture<'a, CancelReceipt>;
    fn close<'a>(&'a self) -> HarnessFuture<'a, CloseReceipt>;
}
