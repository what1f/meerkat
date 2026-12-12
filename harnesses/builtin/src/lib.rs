#![forbid(unsafe_code)]

//! Built-in Agent: in-process Rust execution powered by `jimu-*` crates.
//! Unlike the external CLI Harnesses it keeps its own provider accounts, so this
//! crate also owns the Machine-shared home where those accounts live.

mod session;

use base64::Engine;
use jimu_ai::oauth::{CodexCredentials, fetch_codex_models, refresh_codex_credentials};
use jimu_ai::{CancelToken, TransportError};
use jimu_http::ReqwestTransport;
use meerkat_harness::{
    FailureCategory, HarnessAccount, HarnessAccountMethod, HarnessAccountStatus,
    HarnessApiProtocol, HarnessCapability, HarnessConfig, HarnessCredential, HarnessDefaults,
    HarnessError, HarnessErrorCode, HarnessFactory, HarnessFailure, HarnessFuture, HarnessInfo,
    HarnessSession, HarnessTestPlan, NativeModel, ProbeResult, SessionRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const HARNESS_ID: &str = "builtin";
/// Default model after a ChatGPT sign-in.
pub const CHATGPT_MODEL: &str = "gpt-6-luna";

const SETTINGS_FILE: &str = "settings.json";
const AUTH_FILE: &str = "chatgpt-auth.json";
const KEYS_DIR: &str = "keys";
const CHATGPT_PROVIDER_ID: &str = "codex";
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Context window assumed for every model; the Machine may override it.
pub const DEFAULT_CONTEXT_WINDOW: u32 = 200_000;
/// Output room declared for API-key models.
pub(crate) const MAX_OUTPUT_TOKENS: u32 = 128_000;
/// Refresh OAuth access tokens when within 60 seconds of expiry.
const REFRESH_MARGIN_MS: u64 = 60_000;
/// Client version advertised to ChatGPT's `/codex/models` endpoint so models
/// gated behind Codex CLI `minimal_client_version` thresholds are not filtered out.
const CODEX_CLIENT_VERSION: &str = "1.0.0";
/// Thinking levels offered on API-key connections; "disable" is sent as "none".
const API_KEY_LEVELS: [&str; 6] = ["disable", "low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StoredSettings {
    #[serde(default)]
    providers: Vec<StoredProvider>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredProvider {
    id: String,
    method: HarnessAccountMethod,
    name: String,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    protocol: Option<HarnessApiProtocol>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    manual_models: Vec<String>,
    #[serde(default)]
    status: HarnessAccountStatus,
    #[serde(default)]
    cached_models: Vec<CachedModel>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct CachedModel {
    id: String,
    name: String,
    #[serde(default)]
    thinking_levels: Vec<String>,
}

pub(crate) enum ActiveConnection {
    ApiKey {
        provider_id: String,
        protocol: HarnessApiProtocol,
        base_url: String,
        api_key: String,
    },
    Chatgpt {
        credentials: CodexCredentials,
    },
}

pub(crate) struct ConnectionSnapshot {
    pub connection: ActiveConnection,
    pub raw_model_id: String,
    pub auth_revision: u64,
}

#[derive(Clone, Debug)]
pub struct BuiltinHarness {
    info: HarnessInfo,
    home: PathBuf,
    context_window: u32,
    writes: Arc<Mutex<()>>,
    refresh_gate: Arc<tokio::sync::Mutex<()>>,
    auth_revision: Arc<AtomicU64>,
}

impl BuiltinHarness {
    /// `home` is the Machine-shared home, `<machine root>/.machine/builtin-agent`.
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self {
            info: HarnessInfo::new(HARNESS_ID, "Meerkat").expect("valid builtin harness info"),
            home: home.into(),
            context_window: DEFAULT_CONTEXT_WINDOW,
            writes: Arc::default(),
            refresh_gate: Arc::default(),
            auth_revision: Arc::new(AtomicU64::new(1)),
        }
    }

    pub(crate) fn auth_revision(&self) -> u64 {
        self.auth_revision.load(Ordering::SeqCst)
    }

    /// The context window every model is budgeted for. Zero is ignored.
    pub fn with_context_window(mut self, tokens: u32) -> Self {
        if tokens > 0 {
            self.context_window = tokens;
        }
        self
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub(crate) fn context_window(&self) -> u32 {
        self.context_window
    }

    fn load_settings(&self) -> StoredSettings {
        fs::read(self.home.join(SETTINGS_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<StoredSettings>(&bytes).ok())
            .unwrap_or_default()
    }

    fn key_path(&self, provider_id: &str) -> PathBuf {
        self.home.join(KEYS_DIR).join(provider_id)
    }

    fn read_api_key(&self, provider_id: &str) -> Option<String> {
        let key = fs::read_to_string(self.key_path(provider_id)).ok()?;
        let key = key.trim();
        (!key.is_empty()).then(|| key.to_owned())
    }

    fn write_api_key(&self, provider_id: &str, api_key: &str) -> Result<(), HarnessError> {
        let dir = self.home.join(KEYS_DIR);
        create_private_dir(&dir).map_err(io_error)?;
        write_private(&dir.join(provider_id), api_key.trim().as_bytes())
    }

    fn has_valid_chatgpt_auth(&self) -> Option<Option<String>> {
        let text = fs::read_to_string(self.home.join(AUTH_FILE)).ok()?;
        let auth: Value = serde_json::from_str(&text).ok()?;
        let token = auth.get("access_token")?.as_str()?;
        if token.is_empty() {
            return None;
        }
        let label = ["id_token", "access_token"]
            .iter()
            .filter_map(|key| auth.get(*key).and_then(Value::as_str))
            .find_map(token_email);
        Some(label)
    }

    fn active_providers(&self) -> Vec<StoredProvider> {
        self.load_settings()
            .providers
            .into_iter()
            .filter(|provider| match provider.method {
                HarnessAccountMethod::Chatgpt => self.has_valid_chatgpt_auth().is_some(),
                HarnessAccountMethod::ApiKey => {
                    provider
                        .base_url
                        .as_deref()
                        .is_some_and(|url| !url.trim().is_empty())
                        && self.read_api_key(&provider.id).is_some()
                }
            })
            .collect()
    }

    /// Atomically snapshot active connection settings, credentials, and `auth_revision`
    /// under `writes` so concurrent credential updates cannot mix an old endpoint with a new key.
    pub(crate) fn resolve_connection_snapshot(
        &self,
        model_id: &str,
    ) -> Result<ConnectionSnapshot, HarnessError> {
        let _guard = self
            .writes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let auth_revision = self.auth_revision();
        let providers = self.active_providers();
        if providers.is_empty() {
            return Err(signed_out());
        }

        let trimmed = model_id.trim();
        let (provider, raw_model_id) = if let Some((prefix, rest)) = trimmed.split_once('/')
            && !rest.is_empty()
            && let Some(found) = providers.iter().find(|p| p.id == prefix)
        {
            (found, rest.to_owned())
        } else if let Some(found) = providers.iter().find(|p| {
            p.cached_models.iter().any(|m| m.id == trimmed)
                || p.manual_models.iter().any(|m| m == trimmed)
        }) {
            (found, trimmed.to_owned())
        } else {
            (&providers[0], trimmed.to_owned())
        };

        let connection = match provider.method {
            HarnessAccountMethod::ApiKey => {
                let api_key = self.read_api_key(&provider.id).ok_or_else(signed_out)?;
                let base_url = provider
                    .base_url
                    .clone()
                    .filter(|url| !url.trim().is_empty())
                    .ok_or_else(signed_out)?;
                let protocol = provider.protocol.unwrap_or_default();
                ActiveConnection::ApiKey {
                    provider_id: provider.id.clone(),
                    protocol,
                    base_url,
                    api_key,
                }
            }
            HarnessAccountMethod::Chatgpt => {
                let credentials = self.load_codex_credentials()?;
                ActiveConnection::Chatgpt { credentials }
            }
        };

        Ok(ConnectionSnapshot {
            connection,
            raw_model_id,
            auth_revision,
        })
    }

    fn default_test_model(&self) -> Option<String> {
        let providers = self.active_providers();
        for provider in &providers {
            if let Some(first) = provider.cached_models.first() {
                return Some(qualify_model_id(&provider.id, &first.id));
            }
            if let Some(first) = provider.manual_models.first() {
                return Some(qualify_model_id(&provider.id, first));
            }
            if provider.method == HarnessAccountMethod::Chatgpt {
                return Some(qualify_model_id(&provider.id, CHATGPT_MODEL));
            }
        }
        None
    }

    pub(crate) fn load_codex_credentials(&self) -> Result<CodexCredentials, HarnessError> {
        let text = fs::read_to_string(self.home.join(AUTH_FILE)).map_err(|_| signed_out())?;
        let raw: Value = serde_json::from_str(&text).map_err(|_| signed_out())?;
        let access_token = raw
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(signed_out)?
            .to_owned();
        let refresh_token = raw
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let account_id = raw
            .get("account_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id_token = raw
            .get("id_token")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let expires_at_ms = raw
            .get("expires_at_ms")
            .and_then(Value::as_u64)
            .or_else(|| {
                raw.get("expires_at")
                    .and_then(Value::as_u64)
                    .map(|secs| secs.saturating_mul(1000))
            });
        CodexCredentials {
            access_token,
            refresh_token,
            account_id,
            expires_at_ms,
            id_token,
        }
        .normalized()
        .map_err(|_| signed_out())
    }

    fn save_refreshed_codex_credentials(
        &self,
        expected_revision: u64,
        expected_account_id: Option<&str>,
        expected_refresh_token: Option<&str>,
        credentials: &CodexCredentials,
    ) -> Result<bool, HarnessError> {
        let _guard = self
            .writes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.auth_revision() != expected_revision {
            return Ok(false);
        }
        let Ok(current_disk) = self.load_codex_credentials() else {
            return Ok(false);
        };
        if current_disk.account_id.as_deref() != expected_account_id
            || current_disk.refresh_token.as_deref() != expected_refresh_token
        {
            return Ok(false);
        }
        create_private_dir(&self.home).map_err(io_error)?;
        let bytes = serde_json::to_vec_pretty(credentials)
            .map_err(|error| HarnessError::new(HarnessErrorCode::Io, error.to_string()))?;
        write_private(&self.home.join(AUTH_FILE), &bytes)?;
        Ok(true)
    }

    pub(crate) async fn fresh_codex_credentials(
        &self,
        transport: &ReqwestTransport,
        force_refresh: bool,
    ) -> Result<CodexCredentials, HarnessError> {
        let _refresh_guard = self.refresh_gate.lock().await;
        let revision_before = self.auth_revision();
        let creds = self.load_codex_credentials()?;
        let needs_refresh = force_refresh || creds.is_expiring_within(now_ms(), REFRESH_MARGIN_MS);
        if needs_refresh && creds.refresh_token.is_some() {
            let refreshed = refresh_codex_credentials(transport, &creds, CancelToken::new())
                .await
                .map_err(transport_error)?;
            let saved = self.save_refreshed_codex_credentials(
                revision_before,
                creds.account_id.as_deref(),
                creds.refresh_token.as_deref(),
                &refreshed,
            )?;
            if saved {
                return Ok(refreshed);
            }
            return self.load_codex_credentials();
        }
        Ok(creds)
    }

    async fn fetch_chatgpt_models(&self) -> Result<Vec<CachedModel>, HarnessError> {
        let transport = ReqwestTransport::new()
            .map_err(|error| HarnessError::new(HarnessErrorCode::Io, error.to_string()))?;
        let creds = self.fresh_codex_credentials(&transport, false).await?;
        let catalog = match fetch_codex_models(
            &transport,
            None,
            &creds,
            CODEX_CLIENT_VERSION,
            CancelToken::new(),
        )
        .await
        {
            Ok(models) => models,
            Err(TransportError::HttpStatus { status: 401, .. })
                if creds.refresh_token.is_some() =>
            {
                let refreshed = self.fresh_codex_credentials(&transport, true).await?;
                fetch_codex_models(
                    &transport,
                    None,
                    &refreshed,
                    CODEX_CLIENT_VERSION,
                    CancelToken::new(),
                )
                .await
                .map_err(transport_error)?
            }
            Err(err) => return Err(transport_error(err)),
        };
        let mut catalog: Vec<_> = catalog
            .into_iter()
            .filter(|model| {
                model
                    .visibility
                    .as_deref()
                    .is_none_or(|value| value == "list")
            })
            .collect();
        catalog.sort_by_key(|model| model.priority.unwrap_or(i64::MAX));
        Ok(catalog
            .into_iter()
            .map(|model| {
                let name = model.display_name.unwrap_or_else(|| model.id.clone());
                let thinking_levels = model
                    .reasoning_levels
                    .into_iter()
                    .filter(|level| level != "auto")
                    .collect();
                CachedModel {
                    id: model.id,
                    name,
                    thinking_levels,
                }
            })
            .collect())
    }

    async fn discover_provider_models(
        &self,
        provider: &StoredProvider,
    ) -> Result<Vec<CachedModel>, HarnessError> {
        match provider.method {
            HarnessAccountMethod::Chatgpt => self.fetch_chatgpt_models().await,
            HarnessAccountMethod::ApiKey => {
                let api_key = self.read_api_key(&provider.id).ok_or_else(signed_out)?;
                let base_url = provider
                    .base_url
                    .as_deref()
                    .filter(|url| !url.trim().is_empty())
                    .ok_or_else(signed_out)?;
                let protocol = provider.protocol.unwrap_or_default();
                match list_api_key_models(protocol, base_url, &api_key).await {
                    Ok(discovered) => Ok(merge_api_key_models(discovered, &provider.manual_models)),
                    Err(error)
                        if error.failure.code != "invalid_key"
                            && !provider.manual_models.is_empty() =>
                    {
                        Ok(merge_api_key_models(Vec::new(), &provider.manual_models))
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    fn persist_provider_refresh(
        &self,
        updates: &[(String, HarnessAccountStatus, Option<Vec<CachedModel>>)],
    ) {
        if updates.is_empty() {
            return;
        }
        let _guard = self
            .writes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut settings = self.load_settings();
        let mut changed = false;
        for (id, status, models) in updates {
            if let Some(provider) = settings.providers.iter_mut().find(|p| p.id == *id) {
                if provider.status != *status {
                    provider.status = *status;
                    changed = true;
                }
                if let Some(next_models) = models
                    && provider.cached_models != *next_models
                {
                    provider.cached_models = next_models.clone();
                    changed = true;
                }
            }
        }
        if changed {
            let _ = write_settings(&self.home, &settings);
        }
    }

    async fn collect_models(
        &self,
        target_provider_id: Option<&str>,
    ) -> Result<Vec<NativeModel>, HarnessError> {
        let providers = {
            let _guard = self
                .writes
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.active_providers()
        };
        if providers.is_empty() {
            return Err(signed_out());
        }

        let mut updates: Vec<(String, HarnessAccountStatus, Option<Vec<CachedModel>>)> = Vec::new();
        let mut aggregated: Vec<NativeModel> = Vec::new();
        let mut last_error: Option<HarnessError> = None;

        for provider in &providers {
            let should_fetch = match target_provider_id {
                Some(target) => provider.id == target,
                None => true,
            };

            let models = if should_fetch {
                match self.discover_provider_models(provider).await {
                    Ok(models) => {
                        updates.push((
                            provider.id.clone(),
                            HarnessAccountStatus::Ok,
                            Some(models.clone()),
                        ));
                        models
                    }
                    Err(error) => {
                        updates.push((provider.id.clone(), HarnessAccountStatus::Error, None));
                        last_error = Some(error);
                        Vec::new()
                    }
                }
            } else if provider.status == HarnessAccountStatus::Error {
                Vec::new()
            } else if !provider.cached_models.is_empty() {
                provider.cached_models.clone()
            } else if !provider.manual_models.is_empty() {
                merge_api_key_models(Vec::new(), &provider.manual_models)
            } else {
                match self.discover_provider_models(provider).await {
                    Ok(models) => {
                        updates.push((
                            provider.id.clone(),
                            HarnessAccountStatus::Ok,
                            Some(models.clone()),
                        ));
                        models
                    }
                    Err(error) => {
                        updates.push((provider.id.clone(), HarnessAccountStatus::Error, None));
                        last_error = Some(error);
                        Vec::new()
                    }
                }
            };

            for model in models {
                aggregated.push(NativeModel {
                    id: qualify_model_id(&provider.id, &model.id),
                    name: model.name,
                    description: String::new(),
                    thinking_levels: model.thinking_levels,
                    provider_id: Some(provider.id.clone()),
                    provider_name: Some(provider.name.clone()),
                });
            }
        }

        self.persist_provider_refresh(&updates);

        if aggregated.is_empty()
            && let Some(error) = last_error
        {
            return Err(error);
        }
        Ok(aggregated)
    }
}

fn qualify_model_id(provider_id: &str, raw_model_id: &str) -> String {
    format!("{provider_id}/{raw_model_id}")
}

fn normalize_manual_models(models: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in models {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn merge_api_key_models(
    discovered: Vec<(String, String)>,
    manual_models: &[String],
) -> Vec<CachedModel> {
    let levels: Vec<String> = API_KEY_LEVELS.iter().map(|l| (*l).to_owned()).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (id, name) in discovered {
        if seen.insert(id.clone()) {
            out.push(CachedModel {
                id,
                name,
                thinking_levels: levels.clone(),
            });
        }
    }
    for id in manual_models {
        if seen.insert(id.clone()) {
            out.push(CachedModel {
                id: id.clone(),
                name: id.clone(),
                thinking_levels: levels.clone(),
            });
        }
    }
    out
}

fn all_capabilities() -> BTreeSet<HarnessCapability> {
    BTreeSet::from([
        HarnessCapability::SystemPrompt,
        HarnessCapability::Streaming,
        HarnessCapability::Resume,
        HarnessCapability::Steer,
        HarnessCapability::Cancel,
        HarnessCapability::Tools,
    ])
}

fn write_settings(home: &Path, settings: &StoredSettings) -> Result<(), HarnessError> {
    create_private_dir(home).map_err(io_error)?;
    let bytes = serde_json::to_vec_pretty(settings)
        .map_err(|error| HarnessError::new(HarnessErrorCode::Io, error.to_string()))?;
    write_private(&home.join(SETTINGS_FILE), &bytes)
}

impl HarnessFactory for BuiltinHarness {
    fn info(&self) -> &HarnessInfo {
        &self.info
    }

    fn defaults(&self) -> HarnessDefaults {
        HarnessDefaults::default()
    }

    fn test<'a>(&'a self, mut request: SessionRequest) -> HarnessFuture<'a, HarnessTestPlan> {
        Box::pin(async move {
            if self.accounts().is_empty() {
                return Err(signed_out());
            }
            if request.config.model.model_id.trim().is_empty()
                && let Some(default_model) = self.default_test_model()
            {
                request.config.model.model_id = default_model;
            }
            // Validate that a provider can serve this model.
            self.resolve_connection_snapshot(&request.config.model.model_id)?;
            Ok(HarnessTestPlan {
                request,
                input: "Reply with one short greeting. Do not use tools.".into(),
            })
        })
    }

    fn probe<'a>(&'a self, _config: &'a HarnessConfig) -> HarnessFuture<'a, ProbeResult> {
        Box::pin(async move {
            Ok(ProbeResult {
                info: self.info.clone(),
                availability: meerkat_harness::HarnessAvailability::Available,
                version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                capabilities: all_capabilities(),
                reason: None,
            })
        })
    }

    fn capabilities(&self, _config: &HarnessConfig) -> BTreeSet<HarnessCapability> {
        all_capabilities()
    }

    fn models<'a>(&'a self, _config: &'a HarnessConfig) -> HarnessFuture<'a, Vec<NativeModel>> {
        Box::pin(async move { self.collect_models(None).await })
    }

    fn refresh_models<'a>(
        &'a self,
        _config: &'a HarnessConfig,
        provider_id: Option<&'a str>,
    ) -> HarnessFuture<'a, Vec<NativeModel>> {
        Box::pin(async move { self.collect_models(provider_id).await })
    }

    fn accounts(&self) -> Vec<HarnessAccount> {
        let settings = self.load_settings();
        settings
            .providers
            .into_iter()
            .filter_map(|provider| match provider.method {
                HarnessAccountMethod::Chatgpt => {
                    let label = self.has_valid_chatgpt_auth()?;
                    Some(HarnessAccount {
                        id: provider.id,
                        method: HarnessAccountMethod::Chatgpt,
                        name: provider.name,
                        label,
                        preset: provider.preset.or_else(|| Some("chatgpt".into())),
                        protocol: None,
                        base_url: None,
                        manual_models: Vec::new(),
                        status: provider.status,
                    })
                }
                HarnessAccountMethod::ApiKey => {
                    self.read_api_key(&provider.id)?;
                    let base_url = provider.base_url?;
                    Some(HarnessAccount {
                        id: provider.id,
                        method: HarnessAccountMethod::ApiKey,
                        name: provider.name,
                        label: url_host(&base_url),
                        preset: provider.preset,
                        protocol: Some(provider.protocol.unwrap_or_default()),
                        base_url: Some(base_url),
                        manual_models: provider.manual_models,
                        status: provider.status,
                    })
                }
            })
            .collect()
    }

    fn has_account(&self) -> bool {
        true
    }

    fn set_credential<'a>(
        &'a self,
        provider_id: Option<&'a str>,
        credential: Option<HarnessCredential>,
    ) -> HarnessFuture<'a, ()> {
        Box::pin(async move {
            match credential {
                None => {
                    let _guard = self
                        .writes
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    let mut settings = self.load_settings();
                    match provider_id.map(str::trim).filter(|id| !id.is_empty()) {
                        Some(target_id) => {
                            if let Some(pos) =
                                settings.providers.iter().position(|p| p.id == target_id)
                            {
                                let removed = settings.providers.remove(pos);
                                match removed.method {
                                    HarnessAccountMethod::Chatgpt => {
                                        remove_file(&self.home.join(AUTH_FILE))?;
                                    }
                                    HarnessAccountMethod::ApiKey => {
                                        remove_file(&self.key_path(&removed.id))?;
                                    }
                                }
                            }
                        }
                        None => {
                            for removed in settings.providers.drain(..) {
                                match removed.method {
                                    HarnessAccountMethod::Chatgpt => {
                                        remove_file(&self.home.join(AUTH_FILE))?;
                                    }
                                    HarnessAccountMethod::ApiKey => {
                                        remove_file(&self.key_path(&removed.id))?;
                                    }
                                }
                            }
                            remove_file(&self.home.join(AUTH_FILE))?;
                        }
                    }
                    write_settings(&self.home, &settings)?;
                    self.auth_revision.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
                Some(HarnessCredential::Chatgpt { auth_json }) => {
                    let parsed: Value = serde_json::from_str(&auth_json)
                        .map_err(|_| HarnessError::invalid_config("Sign-in result is not valid"))?;
                    if parsed
                        .get("access_token")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    {
                        return Err(HarnessError::invalid_config("Sign-in result is not valid"));
                    }
                    let _guard = self
                        .writes
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    create_private_dir(&self.home).map_err(io_error)?;
                    write_private(&self.home.join(AUTH_FILE), auth_json.as_bytes())?;
                    let mut settings = self.load_settings();
                    if let Some(existing) = settings
                        .providers
                        .iter_mut()
                        .find(|p| p.id == CHATGPT_PROVIDER_ID)
                    {
                        existing.status = HarnessAccountStatus::Ok;
                    } else {
                        settings.providers.insert(
                            0,
                            StoredProvider {
                                id: CHATGPT_PROVIDER_ID.into(),
                                method: HarnessAccountMethod::Chatgpt,
                                name: "ChatGPT".into(),
                                preset: Some("chatgpt".into()),
                                protocol: None,
                                base_url: None,
                                manual_models: Vec::new(),
                                status: HarnessAccountStatus::Ok,
                                cached_models: Vec::new(),
                            },
                        );
                    }
                    write_settings(&self.home, &settings)?;
                    self.auth_revision.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
                Some(HarnessCredential::ApiKey {
                    name,
                    preset,
                    protocol,
                    base_url,
                    api_key,
                    manual_models,
                }) => {
                    let target_id = provider_id
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                    let trimmed_key = api_key.trim();
                    let effective_key = if !trimmed_key.is_empty() {
                        trimmed_key.to_owned()
                    } else if let Some(ref existing_id) = target_id {
                        self.read_api_key(existing_id)
                            .ok_or_else(|| connection_error("invalid_key", "Missing API key"))?
                    } else {
                        return Err(connection_error("invalid_key", "Missing API key"));
                    };

                    let manual_models = normalize_manual_models(manual_models);
                    let base_url = base_url.trim().to_owned();
                    let cached_models =
                        match list_api_key_models(protocol, &base_url, &effective_key).await {
                            Ok(discovered) => {
                                let merged = merge_api_key_models(discovered, &manual_models);
                                if merged.is_empty() {
                                    return Err(connection_error(
                                        "no_models",
                                        "No model is available for this connection",
                                    ));
                                }
                                merged
                            }
                            Err(error)
                                if error.failure.code != "invalid_key"
                                    && !manual_models.is_empty() =>
                            {
                                merge_api_key_models(Vec::new(), &manual_models)
                            }
                            Err(error) => return Err(error),
                        };

                    let display_name = {
                        let trimmed = name.trim();
                        if !trimmed.is_empty() {
                            trimmed.to_owned()
                        } else {
                            url_host(&base_url).unwrap_or_else(|| "Custom".into())
                        }
                    };
                    let preset = preset
                        .map(|p| p.trim().to_owned())
                        .filter(|p| !p.is_empty());

                    let _guard = self
                        .writes
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    let mut settings = self.load_settings();
                    let id = match target_id {
                        Some(existing_id) => {
                            if !settings.providers.iter().any(|p| p.id == existing_id) {
                                return Err(HarnessError::invalid_config(
                                    "Provider does not exist",
                                ));
                            }
                            existing_id
                        }
                        None => format!("p_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                    };

                    self.write_api_key(&id, &effective_key)?;

                    let entry = StoredProvider {
                        id: id.clone(),
                        method: HarnessAccountMethod::ApiKey,
                        name: display_name,
                        preset,
                        protocol: Some(protocol),
                        base_url: Some(base_url),
                        manual_models,
                        status: HarnessAccountStatus::Ok,
                        cached_models,
                    };
                    if let Some(existing) = settings.providers.iter_mut().find(|p| p.id == id) {
                        *existing = entry;
                    } else {
                        settings.providers.push(entry);
                    }
                    write_settings(&self.home, &settings)?;
                    self.auth_revision.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            }
        })
    }

    fn start<'a>(&'a self, request: SessionRequest) -> HarnessFuture<'a, Box<dyn HarnessSession>> {
        Box::pin(async move { session::open_session(self.clone(), request, false).await })
    }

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
                session::open_session(self.clone(), request, false),
            )
            .await
            .map_err(|_| {
                HarnessError::new(HarnessErrorCode::Timeout, "Harness startup timed out")
            })?
        })
    }

    fn resume<'a>(&'a self, request: SessionRequest) -> HarnessFuture<'a, Box<dyn HarnessSession>> {
        Box::pin(async move { session::open_session(self.clone(), request, true).await })
    }
}

pub(crate) fn signed_out() -> HarnessError {
    let message = "Meerkat has no model connected";
    let mut error = HarnessError::new(HarnessErrorCode::Unavailable, message);
    error.failure = HarnessFailure {
        code: "harness_signed_out".into(),
        category: FailureCategory::Authentication,
        retryable: false,
        detail: message.into(),
    };
    error
}

pub(crate) fn classify_agent_failure(code: &str, message: &str) -> HarnessFailure {
    let lower = message.to_ascii_lowercase();
    let category = if (lower.contains("model")
        && (lower.contains("not found")
            || lower.contains("not available")
            || lower.contains("not supported")))
        || lower.contains("unknown model")
        || lower.contains("invalid model")
        || lower.contains("does not exist")
        || lower.contains("no such file")
        || lower.contains("permission denied")
    {
        FailureCategory::Configuration
    } else if lower.contains("unauthor")
        || lower.contains("authenticat")
        || lower.contains("invalid api key")
        || lower.contains("invalid key")
        || lower.contains("invalid token")
        || lower.contains("token expired")
        || lower.contains("no api key")
        || lower.contains("missing api key")
        || lower.contains("not logged in")
        || lower.contains("login required")
        || lower.contains("401")
        || lower.contains("forbidden")
        || lower.contains("403")
    {
        FailureCategory::Authentication
    } else if lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("usage limit")
        || lower.contains("resource_exhausted")
        || lower.contains("quota")
        || lower.contains("too many requests")
        || lower.contains("429")
    {
        FailureCategory::RateLimit
    } else if lower.contains("cancelled") || lower.contains("canceled") || lower.contains("aborted")
    {
        FailureCategory::Cancelled
    } else if lower.contains("timeout") || lower.contains("timed out") {
        FailureCategory::Timeout
    } else if lower.contains("stream")
        || lower.contains("connection")
        || lower.contains("network")
        || lower.contains("503")
        || lower.contains("502")
        || lower.contains("temporarily unavailable")
    {
        FailureCategory::Transient
    } else {
        FailureCategory::Agent
    };
    HarnessFailure {
        code: format!("harness_{code}"),
        category,
        retryable: matches!(
            category,
            FailureCategory::RateLimit | FailureCategory::Transient | FailureCategory::Timeout
        ),
        detail: message.to_owned(),
    }
}

fn transport_error(error: TransportError) -> HarnessError {
    match error {
        TransportError::HttpStatus {
            status: 401 | 403, ..
        } => {
            let message = "Authentication failed for Meerkat";
            let mut err = HarnessError::new(HarnessErrorCode::Unavailable, message);
            err.failure = HarnessFailure {
                code: "harness_authentication".into(),
                category: FailureCategory::Authentication,
                retryable: false,
                detail: message.into(),
            };
            err
        }
        TransportError::Timeout => {
            HarnessError::new(HarnessErrorCode::Timeout, "Model service request timed out")
        }
        TransportError::Aborted => {
            HarnessError::new(HarnessErrorCode::StreamInterrupted, "Request cancelled")
        }
        other => HarnessError::new(
            HarnessErrorCode::StreamInterrupted,
            format!("Could not reach the model service: {other}"),
        ),
    }
}

/// Discover models for an API-key provider. OpenAI protocols use `GET {base_url}/models`
/// with Bearer auth; Anthropic Messages uses `GET {base_url}/v1/models` (or `{base_url}/models`
/// if `base_url` already ends with `/v1`) with `x-api-key` + `anthropic-version`.
async fn list_api_key_models(
    protocol: HarnessApiProtocol,
    base_url: &str,
    key: &str,
) -> Result<Vec<(String, String)>, HarnessError> {
    let trimmed = base_url.trim_end_matches('/');
    let client = reqwest::Client::new();
    let request = match protocol {
        HarnessApiProtocol::AnthropicMessages => {
            let url = if trimmed.ends_with("/v1") {
                format!("{trimmed}/models")
            } else {
                format!("{trimmed}/v1/models")
            };
            client
                .get(url)
                .header("x-api-key", key)
                .header("anthropic-version", ANTHROPIC_VERSION)
        }
        HarnessApiProtocol::OpenaiCompletions | HarnessApiProtocol::OpenaiResponses => {
            let url = format!("{trimmed}/models");
            client.get(url).bearer_auth(key)
        }
    };

    let response = request
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| connection_error("unreachable", "The connection could not be reached"))?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(connection_error("invalid_key", "The key was not accepted"));
    }
    if !status.is_success() {
        return Err(connection_error(
            "unreachable",
            "The connection could not be reached",
        ));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|_| connection_error("unreachable", "The connection returned no model list"))?;
    let entries = body
        .get("data")
        .or_else(|| body.get("models"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(entries
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str)?.to_owned();
            let name = ["display_name", "name"]
                .iter()
                .find_map(|key| entry.get(*key).and_then(Value::as_str))
                .filter(|name| !name.is_empty())
                .map_or_else(|| id.clone(), str::to_owned);
            Some((id, name))
        })
        .collect())
}

fn connection_error(code: &str, message: &str) -> HarnessError {
    let mut error = HarnessError::new(HarnessErrorCode::Unavailable, message);
    error.failure = HarnessFailure {
        code: code.into(),
        category: if code == "invalid_key" {
            FailureCategory::Authentication
        } else {
            FailureCategory::Transient
        },
        retryable: code != "invalid_key" && code != "no_models",
        detail: message.into(),
    };
    error
}

fn io_error(error: io::Error) -> HarnessError {
    HarnessError::new(HarnessErrorCode::Io, error.to_string())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn token_email(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims
        .get("https://api.openai.com/profile")
        .and_then(|profile| profile.get("email"))
        .or_else(|| claims.get("email"))
        .and_then(Value::as_str)
        .filter(|email| !email.is_empty())
        .map(str::to_owned)
}

fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split_once(']').map(|(host, _)| host)?
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_owned())
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode(0o700);
        builder.create(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        builder.create(path)
    }
}

/// Write a 0600 file through a temporary sibling and rename.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), HarnessError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let temporary = path.with_file_name(format!(".{name}.{}", uuid::Uuid::new_v4().simple()));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(io_error)
}

fn remove_file(path: &Path) -> Result<(), HarnessError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(error)),
    }
}
