//! Accounts for Harnesses that sign in themselves. The Runtime runs any
//! browser step; the Machine only stores the result and reports the state.

use super::connection::{publish_inventory, send_frame};
use super::*;
use meerkat_harness::{HarnessApiProtocol, HarnessCredential};
use meerkat_protocol::link::{SetHarnessCredential, SetHarnessCredentialResult};
use meerkat_protocol::machine_frame;

pub(super) async fn run(inner: Arc<Inner>, request: SetHarnessCredential) {
    let error = match inner.factories.get(&request.harness_id) {
        Some(factory) if factory.has_account() => {
            let credential = request.credential.map(|credential| match credential {
                meerkat_protocol::HarnessCredential::Chatgpt { auth_json } => {
                    HarnessCredential::Chatgpt { auth_json }
                }
                meerkat_protocol::HarnessCredential::ApiKey {
                    name,
                    preset,
                    protocol,
                    base_url,
                    api_key,
                    manual_models,
                } => HarnessCredential::ApiKey {
                    name,
                    preset,
                    protocol: match protocol {
                        meerkat_protocol::HarnessApiProtocol::OpenaiCompletions => {
                            HarnessApiProtocol::OpenaiCompletions
                        }
                        meerkat_protocol::HarnessApiProtocol::OpenaiResponses => {
                            HarnessApiProtocol::OpenaiResponses
                        }
                        meerkat_protocol::HarnessApiProtocol::AnthropicMessages => {
                            HarnessApiProtocol::AnthropicMessages
                        }
                    },
                    base_url,
                    api_key,
                    manual_models,
                },
            });
            match factory
                .set_credential(request.provider_id.as_deref(), credential)
                .await
            {
                Ok(()) => String::new(),
                Err(error) => {
                    log::warn!(
                        "machine={} harness={} account change failed: {}",
                        inner.config.machine_id,
                        request.harness_id,
                        error.failure.code
                    );
                    match error.failure.code.as_str() {
                        "invalid_key" | "unreachable" | "no_models" => error.failure.code,
                        _ => "account_not_saved".into(),
                    }
                }
            }
        }
        _ => "harness_unavailable".into(),
    };
    // Clear stale cached models and publish inventory first, so the Runtime
    // already reflects the new provider state when it receives the ack.
    if error.is_empty() {
        if let Some(config) = inner.defaults.get(&request.harness_id) {
            inner.cli_versions.clear_models(config);
        }
        publish_inventory(&inner).await;
    }
    send_frame(
        &inner,
        MachineFrame {
            protocol_version: meerkat_protocol::PROTOCOL_VERSION,
            frame: Some(machine_frame::Frame::SetHarnessCredentialResult(
                SetHarnessCredentialResult {
                    request_id: request.request_id,
                    error,
                },
            )),
        },
    )
    .await;
}
