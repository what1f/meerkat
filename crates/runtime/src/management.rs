use super::*;
use meerkat_protocol::{
    Agent as ProtocolAgent, AgentAttention, AgentOnboardingState, AgentRef, AttentionMode,
    CatalogRequest, ChannelAttention, CreateAgentRequest, CreateWorkspaceRequest,
    DeleteAgentRequest, DeleteAgentResponse, DesiredState, EnvironmentVariable,
    GetAgentAvatarRequest, GetAgentAvatarResponse, GetAgentOnboardingRequest, GetAgentRequest,
    GetProviderOnboardingRequest, GetWorkspaceRequest, HarnessCatalog, HarnessCatalogItem,
    ListAgentsRequest, ListAgentsResponse, ListWorkspacesRequest, ListWorkspacesResponse,
    MachineCatalog, MachineCatalogItem, ManagementEventKind, ObservedState, OnboardingStatus,
    ProviderCatalog, ProviderCatalogItem, ProviderOnboardingState, ReactionCatalog,
    SetWorkspaceStateRequest, UpdateAgentRequest, UpdateWorkspaceRequest,
    Workspace as ProtocolWorkspace, WorkspaceRef,
};
use meerkat_provider::{
    AgentSpec as ProviderAgentSpec, ChannelDefaultAttention,
    EnvironmentVariable as ProviderEnvironmentVariable, SecretValue as ProviderSecret,
    WorkspaceSpec as ProviderWorkspaceSpec,
};
use meerkat_storage::{AgentRecord, AttentionRecord, WorkspaceRecord, WorkspaceSetupStatus};
use std::collections::BTreeSet;

mod lifecycle;
use lifecycle::{
    AgentLifecycle, CreateWorkspace, UpdateWorkspace, WorkspaceDesiredState, WorkspaceLifecycle,
};

impl RuntimeApplication {
    pub async fn cancel_attempt(
        &self,
        request: meerkat_protocol::CancelAttemptRequest,
    ) -> Result<meerkat_protocol::CancelAttemptResponse, RuntimeError> {
        // Validate ownership/existence through storage before forwarding control.
        self.runtime()?
            .database()
            .execution(request.execution_id)
            .await?;
        self.machine_broker()
            .request_cancellation(request.execution_id)
            .await?;
        Ok(meerkat_protocol::CancelAttemptResponse {})
    }

    pub async fn get_execution_details(
        &self,
        request: meerkat_protocol::GetExecutionDetailsRequest,
    ) -> Result<meerkat_protocol::ExecutionDetails, RuntimeError> {
        let runtime = self.runtime()?;
        let execution = runtime.database().execution(request.execution_id).await?;
        let attempts = runtime
            .database()
            .execution_attempts(request.execution_id)
            .await?
            .into_iter()
            .map(|attempt| {
                Ok(meerkat_protocol::ExecutionAttemptDetails {
                    attempt: attempt.attempt as u32,
                    machine_id: attempt.machine_id,
                    state: attempt.state.as_str().into(),
                    failure: attempt
                        .failure
                        .map(serde_json::from_value)
                        .transpose()
                        .map_err(|error| RuntimeError::Application(error.to_string()))?,
                })
            })
            .collect::<Result<Vec<_>, RuntimeError>>()?;
        Ok(meerkat_protocol::ExecutionDetails {
            error_code: execution.error_code,
            error_message: execution.error_message,
            execution_id: execution.execution_id,
            state: execution.state.as_str().into(),
            attempts,
        })
    }

    pub async fn list_workspaces(
        &self,
        request: ListWorkspacesRequest,
    ) -> Result<ListWorkspacesResponse, RuntimeError> {
        let runtime = self.runtime()?;
        let mut workspaces = Vec::new();
        for record in runtime.database().list_workspace_records().await? {
            workspaces.push(workspace_dto(runtime.database(), record).await?);
        }
        Ok(ListWorkspacesResponse {
            request_id: request.request_id,
            workspaces,
        })
    }

    pub async fn get_workspace(
        &self,
        request: GetWorkspaceRequest,
    ) -> Result<ProtocolWorkspace, RuntimeError> {
        let id = workspace_id(request.workspace)?;
        let runtime = self.runtime()?;
        workspace_dto(
            runtime.database(),
            runtime.database().workspace_record(&id).await?,
        )
        .await
    }

    pub async fn create_workspace(
        &self,
        request: CreateWorkspaceRequest,
    ) -> Result<ProtocolWorkspace, RuntimeError> {
        let command = CreateWorkspace {
            id: WorkspaceId::new(request.workspace_id)
                .map_err(|error| RuntimeError::InvalidCore(error.to_string()))?,
            name: request.name,
            rules: request.rules,
            provider_id: ProviderId::new(request.provider_id)
                .map_err(|error| RuntimeError::InvalidCore(error.to_string()))?,
            provider_config: parse_json(&request.provider_config_json)?,
            provider_secrets: parse_secrets(&request.provider_secrets_json)?,
        };
        let record = WorkspaceLifecycle::new(self).create(command).await?;
        workspace_dto(self.runtime()?.database(), record).await
    }

    pub async fn update_workspace(
        &self,
        request: UpdateWorkspaceRequest,
    ) -> Result<ProtocolWorkspace, RuntimeError> {
        let command = UpdateWorkspace {
            id: workspace_id(request.workspace)?,
            name: request.name,
            rules: request.rules,
            provider_config: request
                .provider_config_json
                .as_deref()
                .map(parse_json)
                .transpose()?,
            provider_secrets: request
                .provider_secrets_json
                .as_deref()
                .map(parse_secrets)
                .transpose()?
                .unwrap_or_default(),
            cover_resource_id: request.cover_resource_id,
        };
        let record = WorkspaceLifecycle::new(self).update(command).await?;
        workspace_dto(self.runtime()?.database(), record).await
    }

    pub async fn set_workspace_state(
        &self,
        request: SetWorkspaceStateRequest,
    ) -> Result<ProtocolWorkspace, RuntimeError> {
        let desired = match request.desired_state {
            DesiredState::Running => WorkspaceDesiredState::Running,
            DesiredState::Paused => WorkspaceDesiredState::Paused,
            DesiredState::Unspecified => {
                return Err(RuntimeError::Application("invalid desired state".into()));
            }
        };
        let record = WorkspaceLifecycle::new(self)
            .set_state(workspace_id(request.workspace)?, desired)
            .await?;
        workspace_dto(self.runtime()?.database(), record).await
    }

    pub async fn list_human_members(
        &self,
        request: GetWorkspaceRequest,
    ) -> Result<Vec<meerkat_protocol::HumanTeamMember>, RuntimeError> {
        let workspace_id = workspace_id(request.workspace.clone())?;
        self.runtime()?.database().workspace(&workspace_id).await?;
        Ok(self
            .runtime()?
            .database()
            .list_human_team_member_views(&workspace_id)
            .await?
            .into_iter()
            .map(|p| meerkat_protocol::HumanTeamMember {
                person_id: p.person_id.to_string(),
                team_role: p.team_role.as_str().into(),
                name: p.name,
                avatar: p.avatar.map(Into::into),
                position: p.position,
                signature: p.signature,
            })
            .collect())
    }

    pub async fn sync_human_profile(
        &self,
        request: meerkat_protocol::SyncHumanProfileRequest,
    ) -> Result<meerkat_protocol::HumanTeamMember, RuntimeError> {
        let workspace = workspace_id(request.workspace.clone())?;
        let person_id = PersonId::new(request.person_id.clone())
            .map_err(|e| RuntimeError::InvalidCore(e.to_string()))?;
        let runtime = self.runtime()?;
        let person = runtime
            .database()
            .person(&workspace, &person_id)
            .await?
            .ok_or_else(|| RuntimeError::Application("unknown team member".into()))?;
        if person.team_role == meerkat_core::TeamRole::External {
            return Err(RuntimeError::Application("unknown team member".into()));
        }
        runtime
            .invoke_provider_interface(
                &workspace,
                format!("{}.human.sync", person.provider_instance_id),
                serde_json::json!({"person_id":request.person_id}),
            )
            .await?;
        self.list_human_members(GetWorkspaceRequest {
            request_id: request.request_id,
            workspace: request.workspace,
        })
        .await?
        .into_iter()
        .find(|p| p.person_id == request.person_id)
        .ok_or_else(|| RuntimeError::Application("unknown team member".into()))
    }

    pub async fn update_human_position(
        &self,
        request: meerkat_protocol::UpdateHumanPositionRequest,
    ) -> Result<Vec<meerkat_protocol::HumanTeamMember>, RuntimeError> {
        let workspace_id = workspace_id(request.workspace.clone())?;
        let person = PersonId::new(request.person_id)
            .map_err(|e| RuntimeError::InvalidCore(e.to_string()))?;
        self.runtime()?
            .database()
            .update_human_position(&workspace_id, &person, &request.position, now_millis())
            .await?;
        self.emit_management(
            ManagementEventKind::WorkspaceUpdated,
            &workspace_id,
            None,
            now_millis(),
        );
        self.list_human_members(GetWorkspaceRequest {
            request_id: request.request_id,
            workspace: request.workspace,
        })
        .await
    }

    pub async fn list_agents(
        &self,
        request: ListAgentsRequest,
    ) -> Result<ListAgentsResponse, RuntimeError> {
        let workspace = workspace_id(request.workspace)?;
        let runtime = self.runtime()?;
        let mut agents = Vec::new();
        let busy = runtime.database().busy_agents(Some(&workspace)).await?;
        for record in runtime.database().list_agent_records(&workspace).await? {
            let activity = busy.contains(&(record.workspace_id.clone(), record.agent_id.clone()));
            agents.push(agent_dto_with_activity(record, runtime.database(), activity).await?);
        }
        Ok(ListAgentsResponse {
            request_id: request.request_id,
            agents,
        })
    }

    pub async fn get_agent_first_reply(
        &self,
        request: GetAgentRequest,
    ) -> Result<meerkat_protocol::AgentFirstReply, RuntimeError> {
        let (workspace, agent) = agent_id(request.agent)?;
        let runtime = self.runtime()?;
        runtime.database().agent_record(&workspace, &agent).await?;
        Ok(meerkat_protocol::AgentFirstReply {
            state: if runtime
                .database()
                .agent_has_first_reply(&workspace, &agent)
                .await?
            {
                meerkat_protocol::AgentFirstReplyState::Replied
            } else {
                meerkat_protocol::AgentFirstReplyState::Waiting
            },
        })
    }
    pub async fn get_agent(&self, request: GetAgentRequest) -> Result<ProtocolAgent, RuntimeError> {
        let (workspace, agent) = agent_id(request.agent)?;
        let runtime = self.runtime()?;
        agent_dto(
            runtime.database().agent_record(&workspace, &agent).await?,
            runtime.database(),
        )
        .await
    }

    pub async fn get_agent_avatar(
        &self,
        request: GetAgentAvatarRequest,
    ) -> Result<GetAgentAvatarResponse, RuntimeError> {
        let (workspace_id, agent_id) = agent_id(request.agent)?;
        let runtime = self.runtime()?;
        let record = runtime
            .database()
            .agent_record(&workspace_id, &agent_id)
            .await?;
        let avatar = self.agent_profiles().read_avatar(
            &workspace_id,
            &agent_id,
            record.avatar.as_deref(),
        )?;
        Ok(GetAgentAvatarResponse {
            request_id: request.request_id,
            agent: Some(AgentRef {
                workspace_id: workspace_id.to_string(),
                agent_id: agent_id.to_string(),
            }),
            avatar: avatar.map(avatar_file),
        })
    }

    async fn validate_placement(&self, agent: &AgentRecord) -> Result<(), RuntimeError> {
        self.validate_figure(&agent.workspace_id, &agent.figure)
            .await?;
        let machine = self
            .runtime()?
            .database()
            .registered_machines()
            .await?
            .into_iter()
            .find(|c| c.machine_id == agent.machine_id)
            .ok_or(RuntimeError::MachineNotRegistered)?;
        if machine.revoked_at.is_some() {
            return Err(RuntimeError::MachineRevoked);
        }
        let inventory: Vec<meerkat_protocol::link::HarnessInfo> =
            serde_json::from_str(&machine.inventory_json)
                .map_err(|e| RuntimeError::Application(e.to_string()))?;
        validate_harness_selection(&inventory, &agent.harness_id, &agent.model, &agent.thinking)
    }

    pub async fn create_agent(
        &self,
        request: CreateAgentRequest,
    ) -> Result<ProtocolAgent, RuntimeError> {
        let (workspace_id, agent_id) = agent_id(request.agent)?;
        let now = now_millis();
        let runtime = self.runtime()?;
        let workspace = runtime.database().workspace_record(&workspace_id).await?;
        let provider_agent_secrets = parse_secrets(&request.provider_agent_secrets_json)?;
        let channels = runtime.management_channels(&workspace_id).await?;
        let attention = attention_record(&channels, request.attention)?;
        let candidate = AgentRecord {
            workspace_id: workspace_id.clone(),
            agent_id: agent_id.clone(),
            name: request.name,
            role: request.role,
            bio: request.bio,
            avatar: None,
            figure: if request.figure.is_empty() {
                "default".into()
            } else {
                request.figure
            },
            launch_arguments: request.launch_arguments,
            soul: request.soul,
            machine_id: request.machine_id,
            placement_generation: 1,
            harness_id: request.harness_id,
            model: request.model,
            thinking: request.thinking_level,
            auto_reaction: nonempty(request.auto_reaction),
            cli_path: nonempty(request.cli_path),
            env: request
                .environment_variables
                .into_iter()
                .map(|value| (value.name, value.value))
                .collect(),
            provider_agent_config: parse_json(&request.provider_agent_config_json)?,
            provider_state: serde_json::json!({}),
            session_config: serde_json::Value::Object(Default::default()),
            attention,
            created_at: now,
            updated_at: now,
        };
        let _registration = self.inner.machine_registration.lock().await;
        self.validate_placement(&candidate).await?;
        let record = AgentLifecycle::new(self)
            .create(workspace, candidate, provider_agent_secrets)
            .await?;
        agent_dto(record, runtime.database()).await
    }

    pub async fn resume_agent(
        &self,
        request: GetAgentRequest,
    ) -> Result<ProtocolAgent, RuntimeError> {
        let (w, a) = agent_id(request.agent.clone())?;
        let runtime = self.runtime()?;
        runtime
            .database()
            .resume_agent(&w, &a, now_millis())
            .await?;
        self.emit_management(
            ManagementEventKind::AgentUpdated,
            &w,
            Some(&a),
            now_millis(),
        );
        self.get_agent(request).await
    }

    pub async fn update_agent(
        &self,
        request: UpdateAgentRequest,
    ) -> Result<ProtocolAgent, RuntimeError> {
        let (workspace_id, agent_id) = agent_id(request.agent)?;
        let runtime = self.runtime()?;
        let workspace = runtime.database().workspace_record(&workspace_id).await?;
        let old_record = runtime
            .database()
            .agent_record(&workspace_id, &agent_id)
            .await?;
        let mut record = old_record.clone();
        if let Some(value) = request.figure {
            record.figure = value;
        }
        if let Some(value) = request.launch_arguments {
            record.launch_arguments = value;
        }
        if let Some(value) = request.name {
            record.name = value;
        }
        if let Some(value) = request.role {
            record.role = value;
        }
        if let Some(value) = request.bio {
            record.bio = value;
        }
        // A move carries the AI it runs on the new Machine; the record keeps
        // the current one until the Agent is placed there.
        let moving = request
            .machine_id
            .as_ref()
            .is_some_and(|machine| *machine != old_record.machine_id);
        let brain = moving.then(|| meerkat_storage::RelocationBrain {
            harness_id: request
                .harness_id
                .clone()
                .unwrap_or_else(|| old_record.harness_id.clone()),
            model: request
                .model
                .clone()
                .unwrap_or_else(|| old_record.model.clone()),
            thinking: request
                .thinking_level
                .clone()
                .unwrap_or_else(|| old_record.thinking.clone()),
        });
        if !moving {
            if let Some(value) = request.harness_id {
                record.harness_id = value;
            }
            if let Some(value) = request.model {
                record.model = value;
            }
            if let Some(value) = request.thinking_level {
                record.thinking = value;
            }
        }
        if let Some(value) = request.auto_reaction {
            record.auto_reaction = nonempty(value);
        }
        if let Some(value) = request.soul {
            record.soul = value;
        }
        if let Some(value) = request.cli_path {
            record.cli_path = nonempty(value);
        }
        // A new Machine is not written here: the move carries the Agent home
        // first and places the Agent when its files have arrived.
        let relocation = runtime
            .database()
            .agent_relocation(&workspace_id, &agent_id)
            .await?;
        let landing = relocation.as_ref().filter(|relocation| {
            matches!(
                relocation.state,
                meerkat_storage::RelocationState::Arriving
                    | meerkat_storage::RelocationState::Stalled
            )
        });
        if let Some(landing) = landing {
            // Until it has started on its new Machine, an Agent can only be
            // woken there again or taken back.
            if request.retry_arrival == Some(true) {
                self.retry_arrival(&workspace_id, &agent_id).await?;
            } else if request.machine_id.as_ref() == Some(&landing.source_machine_id) {
                let target = landing.target_machine_id.clone();
                let _registration = self.inner.machine_registration.lock().await;
                self.return_relocated(&workspace_id, &agent_id, &target)
                    .await?;
            } else if moving {
                return Err(RuntimeError::Application("agent_still_arriving".into()));
            }
            if request.retry_arrival.is_some() || moving {
                self.emit_management(
                    ManagementEventKind::AgentUpdated,
                    &workspace_id,
                    Some(&agent_id),
                    now_millis(),
                );
                let record = runtime
                    .database()
                    .agent_record(&workspace_id, &agent_id)
                    .await?;
                return agent_dto(record, runtime.database()).await;
            }
        }
        let back_to_source = request.machine_id.as_ref() == Some(&old_record.machine_id);
        let mut relocate_to = request
            .machine_id
            .filter(|machine| *machine != old_record.machine_id);
        let cancel_relocation = back_to_source && relocation.is_some() && landing.is_none();
        let without_files = request.relocate_without_files == Some(true);
        if without_files && relocate_to.is_none() && !cancel_relocation {
            relocate_to = relocation
                .as_ref()
                .map(|relocation| relocation.target_machine_id.clone());
        }
        if let Some(value) = request.provider_agent_config_json {
            record.provider_agent_config = parse_json(&value)?;
        }
        let _registration = self.inner.machine_registration.lock().await;
        if relocate_to.is_none() {
            self.validate_placement(&record).await?;
        }
        if let Some(target) = &relocate_to {
            let mut placed = record.clone();
            placed.machine_id = target.clone();
            placed.cli_path = None;
            let brain = brain.clone().or_else(|| {
                relocation
                    .as_ref()
                    .and_then(|relocation| relocation.brain.clone())
            });
            if let Some(brain) = brain {
                placed.harness_id = brain.harness_id;
                placed.model = brain.model;
                placed.thinking = brain.thinking;
            }
            self.validate_placement(&placed).await?;
        }
        let avatar_update = request
            .avatar
            .as_ref()
            .map(|upload| {
                self.agent_profiles().replace_avatar(
                    &workspace_id,
                    &agent_id,
                    old_record.avatar.as_deref(),
                    upload,
                )
            })
            .transpose()?;
        if let Some(avatar) = avatar_update.as_ref() {
            record.avatar = Some(avatar.avatar.path.clone());
        }
        if let Some(environment) = request.environment_variables {
            record.env = environment
                .entries
                .into_iter()
                .map(|v| (v.name, v.value))
                .collect();
        }
        if let Some(attention) = request.attention {
            let channels = runtime.management_channels(&workspace_id).await?;
            record.attention = attention_record(&channels, Some(attention))?;
        }
        record.updated_at = now_millis();
        let provider_agent_secrets = request
            .provider_agent_secrets_json
            .as_deref()
            .map(parse_secrets)
            .transpose()?
            .unwrap_or_default();
        let resume = old_record.harness_id != record.harness_id
            || old_record.model != record.model
            || old_record.thinking != record.thinking
            || old_record.cli_path != record.cli_path
            || old_record.launch_arguments != record.launch_arguments
            || old_record.env != record.env
            || old_record.session_config != record.session_config;
        let result = AgentLifecycle::new(self)
            .update(
                workspace,
                old_record,
                record,
                provider_agent_secrets,
                avatar_update
                    .as_ref()
                    .filter(|avatar| avatar.changed)
                    .map(|avatar| &avatar.avatar),
            )
            .await;
        if result.is_ok() && (relocate_to.is_some() || cancel_relocation) {
            let database = runtime.database();
            match &relocate_to {
                Some(target) => {
                    let relocation = database
                        .request_agent_relocation(
                            &workspace_id,
                            &agent_id,
                            target,
                            without_files,
                            brain.as_ref(),
                            now_millis(),
                        )
                        .await?;
                    if without_files {
                        // Nothing to carry, so the Agent is placed before this returns.
                        self.place_relocated(&database, &relocation).await?;
                    }
                    self.drive_relocation(workspace_id.clone(), agent_id.clone());
                }
                None => {
                    database
                        .cancel_agent_relocation(&workspace_id, &agent_id)
                        .await?;
                    self.drop_relocation_archive(&workspace_id, &agent_id);
                    database.wake();
                }
            }
            self.emit_management(
                ManagementEventKind::AgentUpdated,
                &workspace_id,
                Some(&agent_id),
                now_millis(),
            );
        }
        if result.is_ok() && resume {
            runtime
                .database()
                .resume_agent(&workspace_id, &agent_id, now_millis())
                .await?;
            self.emit_management(
                ManagementEventKind::AgentUpdated,
                &workspace_id,
                Some(&agent_id),
                now_millis(),
            );
        }
        let result = match result {
            Ok(_) if without_files => {
                runtime
                    .database()
                    .agent_record(&workspace_id, &agent_id)
                    .await
            }
            other => other,
        };
        match (result, avatar_update) {
            (Ok(record), Some(avatar)) => {
                avatar.finish();
                agent_dto(record, runtime.database()).await
            }
            (Ok(record), None) => agent_dto(record, runtime.database()).await,
            (Err(error), Some(avatar)) => {
                avatar.rollback()?;
                Err(error)
            }
            (Err(error), None) => Err(error),
        }
    }

    pub async fn delete_agent(
        &self,
        request: DeleteAgentRequest,
    ) -> Result<DeleteAgentResponse, RuntimeError> {
        let (workspace_id, agent_id) = agent_id(request.agent)?;
        AgentLifecycle::new(self)
            .delete(workspace_id.clone(), agent_id.clone())
            .await?;
        Ok(DeleteAgentResponse {
            request_id: request.request_id,
            agent: Some(AgentRef {
                workspace_id: workspace_id.to_string(),
                agent_id: agent_id.to_string(),
            }),
        })
    }

    pub async fn get_provider_onboarding(
        &self,
        request: GetProviderOnboardingRequest,
    ) -> Result<ProviderOnboardingState, RuntimeError> {
        let workspace_id = workspace_id(request.workspace)?;
        self.provider_onboarding(workspace_id, "get".into(), serde_json::Value::Null)
            .await
    }

    pub async fn advance_provider_onboarding(
        &self,
        request: meerkat_protocol::AdvanceProviderOnboardingRequest,
    ) -> Result<ProviderOnboardingState, RuntimeError> {
        let workspace_id = workspace_id(request.workspace)?;
        self.provider_onboarding(
            workspace_id,
            request.action,
            parse_json(&request.field_values_json)?,
        )
        .await
    }

    async fn provider_onboarding(
        &self,
        workspace_id: WorkspaceId,
        action: String,
        payload: serde_json::Value,
    ) -> Result<ProviderOnboardingState, RuntimeError> {
        let runtime = self.runtime()?;
        let workspace = runtime.database().workspace_record(&workspace_id).await?;
        let provider = self.factories().factory(&workspace.provider_id)?;
        let state = provider
            .workspace_onboarding(
                action,
                payload,
                workspace_services(runtime.database(), self.resource_store()?, &workspace),
            )
            .await?;
        Ok(onboarding_dto(&workspace, state))
    }

    pub async fn get_agent_onboarding(
        &self,
        request: GetAgentOnboardingRequest,
    ) -> Result<AgentOnboardingState, RuntimeError> {
        let (workspace, agent) = agent_id(request.agent)?;
        self.agent_onboarding(workspace, agent, "get".into(), serde_json::Value::Null)
            .await
    }

    pub async fn advance_agent_onboarding(
        &self,
        request: meerkat_protocol::AdvanceAgentOnboardingRequest,
    ) -> Result<AgentOnboardingState, RuntimeError> {
        let (workspace, agent) = agent_id(request.agent)?;
        self.agent_onboarding(
            workspace,
            agent,
            request.action,
            parse_json(&request.field_values_json)?,
        )
        .await
    }

    async fn agent_onboarding(
        &self,
        workspace_id: WorkspaceId,
        agent_id: AgentId,
        action: String,
        payload: serde_json::Value,
    ) -> Result<AgentOnboardingState, RuntimeError> {
        let runtime = self.runtime()?;
        let workspace = runtime.database().workspace_record(&workspace_id).await?;
        let mut agent = runtime
            .database()
            .agent_record(&workspace_id, &agent_id)
            .await?;
        let (host, temporary) = runtime.lifecycle_host(&workspace_id).await?;
        let result = async {
            let state = host
                .agent_onboarding(
                    agent.agent_id.clone(),
                    agent.name.clone(),
                    agent.provider_agent_config.clone(),
                    action,
                    payload,
                )
                .await?;
            if state.status == crate::ProviderOnboardingStatus::Ready {
                // A new app leaves onboarding only once; later reads see an existing one.
                let first_ready = awaiting_onboarding(&agent);
                agent.provider_state = runtime
                    .database()
                    .agent_provider_state(&workspace_id, &agent_id)
                    .await?;
                if let (Some(target), Some(updates)) = (
                    agent.provider_agent_config.as_object_mut(),
                    state.agent_config_updates.as_object(),
                ) {
                    for (key, value) in updates {
                        target.insert(key.clone(), value.clone());
                    }
                }
                agent.updated_at = now_millis();
                let agent = runtime
                    .database()
                    .update_agent_record_with_secrets(agent, &serde_json::json!({}))
                    .await?;
                host.create_agent(agent_id.clone(), provider_agent_spec(&agent))
                    .await?;
                if first_ready {
                    self.push_first_profile(&host, &agent).await;
                }
                runtime
                    .configure_agent(&workspace_id, agent_runtime_config(&workspace, agent)?)
                    .await?;
            }
            Ok::<_, RuntimeError>(agent_onboarding_dto(&workspace, &agent_id, state))
        }
        .await;
        if temporary {
            let _ = host.shutdown().await;
        }
        result
    }

    // The chat app is created without a profile, so the one filled in here goes
    // up as soon as the app exists. A failure leaves it for the next edit.
    async fn push_first_profile(
        &self,
        host: &Arc<dyn crate::ProviderHostInstance>,
        agent: &AgentRecord,
    ) {
        let mut spec = provider_agent_spec(agent);
        let avatar = self
            .agent_profiles()
            .read_avatar(
                &agent.workspace_id,
                &agent.agent_id,
                agent.avatar.as_deref(),
            )
            .ok()
            .flatten();
        if let (Some(avatar), Some(config)) = (avatar, spec.provider_agent_config.as_object_mut()) {
            config.insert(
                "avatar_file_name".into(),
                serde_json::json!(avatar.file_name),
            );
            config.insert("avatar_bytes".into(), serde_json::json!(avatar.bytes));
        }
        if let Err(error) = host
            .update_agent(
                agent.agent_id.clone(),
                agent.provider_agent_config.clone(),
                spec,
            )
            .await
        {
            log::warn!("first profile sync failed for {}: {error}", agent.agent_id);
        }
    }

    pub fn provider_catalog(&self, _: CatalogRequest) -> Result<ProviderCatalog, RuntimeError> {
        let factories = self.factories();
        let providers = factories
            .catalog()?
            .into_iter()
            .map(|info| {
                let capabilities = factories.factory(&info.id)?.capabilities();
                Ok(ProviderCatalogItem {
                    provider_id: info.id.to_string(),
                    display_name: info.name,
                    description: info.description,
                    available: true,
                    capabilities,
                })
            })
            .collect::<Result<Vec<_>, RuntimeError>>()?;
        Ok(ProviderCatalog { providers })
    }

    pub async fn machine_catalog(&self, _: CatalogRequest) -> Result<MachineCatalog, RuntimeError> {
        let broker = self.machine_broker();
        let online = broker.catalog()?;
        let mut machines: Vec<_> = self
            .runtime()?
            .database()
            .registered_machines()
            .await?
            .into_iter()
            .map(|record| {
                let live = online
                    .iter()
                    .find(|value| value.machine_id == record.machine_id);
                let inventory: Vec<meerkat_protocol::link::HarnessInfo> =
                    serde_json::from_str(&record.inventory_json)
                        .map_err(|e| RuntimeError::Application(e.to_string()))?;
                Ok(MachineCatalogItem {
                    is_local: record.is_local,
                    machine_id: record.machine_id,
                    display_name: record.display_name,
                    observed_state: if record.revoked_at.is_some() {
                        ObservedState::Stopped
                    } else if live.is_some() {
                        ObservedState::Running
                    } else {
                        ObservedState::Stopped
                    },
                    harnesses: inventory
                        .into_iter()
                        .map(meerkat_protocol::management::HarnessInfo::try_from)
                        .collect::<Result<_, _>>()
                        .map_err(|e| RuntimeError::Application(e.to_string()))?,
                    status_message: String::new(),
                    registered: true,
                    revoked_at: record.revoked_at,
                    last_seen_at: record.last_seen_at,
                    paired_at: record.paired_at,
                    os: record.os,
                    version: record.version,
                })
            })
            .collect::<Result<Vec<_>, RuntimeError>>()?;
        for (machine_id, reason) in broker.rejected_links()? {
            if let Some(machine) = machines
                .iter_mut()
                .find(|value| value.machine_id == machine_id)
            {
                if machine.revoked_at.is_none() {
                    machine.observed_state = ObservedState::Error;
                    machine.status_message = reason.to_string();
                }
                continue;
            }
            machines.push(MachineCatalogItem {
                display_name: machine_id.clone(),
                machine_id,
                observed_state: ObservedState::Error,
                harnesses: Vec::new(),
                status_message: reason.to_string(),
                ..Default::default()
            });
        }
        Ok(MachineCatalog { machines })
    }

    pub fn harness_catalog(&self, _: CatalogRequest) -> Result<HarnessCatalog, RuntimeError> {
        let harnesses = self
            .machine_broker()
            .catalog()?
            .into_iter()
            .flat_map(|machine| machine.harnesses)
            .map(|harness| HarnessCatalogItem {
                default_environment_variables: harness.default_environment_variables,
                default_launch_arguments: harness.default_launch_arguments,
                harness_id: harness.harness_id,
                display_name: harness.display_name,
                description: harness.reason,
                availability: meerkat_protocol::HarnessAvailability::try_from(harness.availability)
                    .unwrap_or(meerkat_protocol::HarnessAvailability::Unspecified),
                supported_thinking_levels: Vec::new(),
            })
            .collect();
        Ok(HarnessCatalog { harnesses })
    }

    pub async fn reaction_catalog(
        &self,
        request: CatalogRequest,
    ) -> Result<ReactionCatalog, RuntimeError> {
        let workspace = workspace_id(request.workspace)?;
        let runtime = self.runtime()?;
        let (host, _) = runtime.lifecycle_host(&workspace).await?;
        Ok(ReactionCatalog {
            reactions: host
                .reaction_catalog()
                .into_iter()
                .map(|reaction| meerkat_protocol::ReactionCatalogItem {
                    reaction_id: reaction.id,
                    display_name: reaction.name,
                    emoji: reaction.emoji,
                    available: true,
                })
                .collect(),
        })
    }
}

async fn workspace_dto(
    storage: Database,
    record: WorkspaceRecord,
) -> Result<ProtocolWorkspace, RuntimeError> {
    let cover = match record.cover_resource_id {
        Some(id) => Some(resource_ref(storage, &record.id, id).await?),
        None => None,
    };
    Ok(ProtocolWorkspace {
        workspace: Some(WorkspaceRef {
            workspace_id: record.id.to_string(),
        }),
        name: record.name,
        cover,
        rules: record.rules,
        provider_id: record.provider_id.to_string(),
        provider_config_json: record.provider_config.to_string(),
        desired_state: if record.active {
            DesiredState::Running
        } else {
            DesiredState::Paused
        },
        observed_state: if record.setup_status == WorkspaceSetupStatus::Error {
            ObservedState::Error
        } else if record.setup_status == WorkspaceSetupStatus::Pending {
            ObservedState::Starting
        } else if record.active {
            ObservedState::Running
        } else {
            ObservedState::Paused
        },
        status_message: if record.setup_status == WorkspaceSetupStatus::Error {
            "Setup needs attention.".into()
        } else {
            String::new()
        },
        created_at: record.created_at,
        updated_at: record.updated_at,
    })
}

fn agent_onboarding_dto(
    workspace: &WorkspaceRecord,
    agent_id: &AgentId,
    state: ProviderOnboarding,
) -> AgentOnboardingState {
    AgentOnboardingState {
        agent: Some(AgentRef {
            workspace_id: workspace.id.to_string(),
            agent_id: agent_id.to_string(),
        }),
        provider_id: workspace.provider_id.to_string(),
        step: state.step,
        status: onboarding_status(state.status),
        payload_json: state.opaque_payload.to_string(),
        verification_uri: state.verification_uri.unwrap_or_default(),
        poll_interval_seconds: state.poll_interval_seconds.unwrap_or_default(),
        error_code: state.error_code.unwrap_or_default(),
        error_message: state.error_message.unwrap_or_default(),
    }
}

fn default_attention(
    channels: &[meerkat_provider::ChannelDefinition],
) -> BTreeMap<ChannelId, AttentionRecord> {
    channels
        .iter()
        .map(|channel| {
            let policy = match channel.default_attention {
                ChannelDefaultAttention::DirectMessage | ChannelDefaultAttention::Follow => {
                    AttentionRecord::Always
                }
                ChannelDefaultAttention::Mention => AttentionRecord::Mention,
                ChannelDefaultAttention::Mute => AttentionRecord::Mute,
            };
            (channel.id.clone(), policy)
        })
        .collect()
}

fn attention_record(
    channels: &[meerkat_provider::ChannelDefinition],
    attention: Option<AgentAttention>,
) -> Result<BTreeMap<ChannelId, AttentionRecord>, RuntimeError> {
    let mut result = default_attention(channels);
    let mut seen = BTreeSet::new();
    for value in attention.unwrap_or_default().channels {
        let channel = ChannelId::new(value.channel_id)
            .map_err(|error| RuntimeError::InvalidCore(error.to_string()))?;
        if !seen.insert(channel.clone()) {
            return Err(RuntimeError::Application(
                "Choose each channel only once.".into(),
            ));
        }
        let definition = channels
            .iter()
            .find(|definition| definition.id == channel)
            .ok_or_else(|| {
                RuntimeError::Application("This attention setting is unavailable.".into())
            })?;
        let mode = value.mode;
        let record = match mode {
            AttentionMode::Mention | AttentionMode::Always | AttentionMode::Mute
                if value.interval_minutes != 0 =>
            {
                return Err(RuntimeError::Application(
                    "Choose a supported schedule interval.".into(),
                ));
            }
            AttentionMode::Mention => AttentionRecord::Mention,
            AttentionMode::Always => AttentionRecord::Always,
            AttentionMode::Mute => AttentionRecord::Mute,
            AttentionMode::Schedule => AttentionRecord::Schedule {
                interval_minutes: value.interval_minutes,
            },
            AttentionMode::Unspecified => {
                return Err(RuntimeError::Application(
                    "Choose how the agent should respond in each channel.".into(),
                ));
            }
        };
        record.validate()?;
        let configurable = match record {
            AttentionRecord::Mention => definition
                .attention_levels
                .contains(&AttentionLevel::Mention),
            AttentionRecord::Always => definition
                .attention_levels
                .contains(&AttentionLevel::Follow),
            AttentionRecord::Schedule { .. } => definition
                .attention_levels
                .contains(&AttentionLevel::Schedule),
            AttentionRecord::Mute => !definition.attention_levels.is_empty(),
        };
        if !configurable {
            return Err(RuntimeError::Application(
                "This attention setting cannot be changed.".into(),
            ));
        }
        result.insert(channel, record);
    }
    Ok(result)
}

async fn workspace_image_resource(
    storage: Database,
    workspace: &WorkspaceId,
    value: i64,
) -> Result<ResourceId, RuntimeError> {
    let id =
        ResourceId::new(value).map_err(|error| RuntimeError::InvalidCore(error.to_string()))?;
    let metadata = storage
        .resource_metadata(workspace, id)
        .await?
        .ok_or_else(|| {
            RuntimeError::Application("Profile image not found in this workspace".into())
        })?;
    if metadata.size_bytes > 3 * 1024 * 1024
        || !matches!(
            metadata.media_type.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        )
    {
        return Err(RuntimeError::Application(
            "Choose a PNG, JPEG, WebP or GIF image up to 3 MiB".into(),
        ));
    }
    Ok(id)
}

async fn resource_ref(
    storage: Database,
    workspace_id: &WorkspaceId,
    resource_id: ResourceId,
) -> Result<meerkat_protocol::ResourceRef, RuntimeError> {
    let value = storage
        .resource_metadata(workspace_id, resource_id)
        .await?
        .ok_or_else(|| RuntimeError::Application("resource metadata not found".into()))?;
    Ok(meerkat_protocol::ResourceRef {
        resource_id: value.resource_id.get(),
        file_name: value.file_name,
        media_type: value.media_type,
        size_bytes: value.size_bytes,
        sha256: value.sha256,
    })
}

async fn agent_dto(record: AgentRecord, storage: Database) -> Result<ProtocolAgent, RuntimeError> {
    let busy = storage
        .busy_agents(Some(&record.workspace_id))
        .await?
        .contains(&(record.workspace_id.clone(), record.agent_id.clone()));
    agent_dto_with_activity(record, storage, busy).await
}

async fn agent_dto_with_activity(
    record: AgentRecord,
    storage: Database,
    busy: bool,
) -> Result<ProtocolAgent, RuntimeError> {
    let pause_reason = storage
        .agent_pause_reason(&record.workspace_id, &record.agent_id)
        .await?;
    let relocation = storage
        .agent_relocation(&record.workspace_id, &record.agent_id)
        .await?
        .map(|relocation| meerkat_protocol::AgentRelocation {
            machine_id: relocation.target_machine_id,
            source_machine_id: relocation.source_machine_id,
            state: match relocation.state {
                meerkat_storage::RelocationState::Waiting
                | meerkat_storage::RelocationState::Staged => {
                    meerkat_protocol::AgentRelocationState::Moving
                }
                meerkat_storage::RelocationState::Failed => {
                    meerkat_protocol::AgentRelocationState::Failed
                }
                meerkat_storage::RelocationState::Arriving => {
                    meerkat_protocol::AgentRelocationState::Arriving
                }
                meerkat_storage::RelocationState::Stalled => {
                    meerkat_protocol::AgentRelocationState::Stalled
                }
            },
        });
    Ok(ProtocolAgent {
        pause_reason,
        relocation,
        figure: record.figure,
        launch_arguments: record.launch_arguments,
        activity: if busy {
            meerkat_protocol::AgentActivity::Busy
        } else {
            meerkat_protocol::AgentActivity::Idle
        },
        agent: Some(AgentRef {
            workspace_id: record.workspace_id.to_string(),
            agent_id: record.agent_id.to_string(),
        }),
        name: record.name,
        role: record.role,
        bio: record.bio,
        avatar_path: record.avatar.unwrap_or_default(),
        harness_id: record.harness_id,
        model: record.model,
        thinking_level: record.thinking,
        auto_reaction: record.auto_reaction.unwrap_or_default(),
        soul: record.soul,
        cli_path: record.cli_path.unwrap_or_default(),
        environment_variables: record
            .env
            .into_iter()
            .map(|(name, value)| EnvironmentVariable { name, value })
            .collect(),
        machine_id: record.machine_id,
        created_at: record.created_at,
        updated_at: record.updated_at,
        attention: Some(AgentAttention {
            channels: record
                .attention
                .into_iter()
                .map(|(channel_id, value)| {
                    let (mode, interval_minutes) = match value {
                        AttentionRecord::Mention => (AttentionMode::Mention, 0),
                        AttentionRecord::Always => (AttentionMode::Always, 0),
                        AttentionRecord::Mute => (AttentionMode::Mute, 0),
                        AttentionRecord::Schedule { interval_minutes } => {
                            (AttentionMode::Schedule, interval_minutes)
                        }
                    };
                    ChannelAttention {
                        channel_id: channel_id.to_string(),
                        mode,
                        interval_minutes,
                    }
                })
                .collect(),
        }),
        provider_agent_config_json: record.provider_agent_config.to_string(),
    })
}

fn parse_secrets(value: &str) -> Result<BTreeMap<String, ProviderSecret>, RuntimeError> {
    let value = parse_json(value)?;
    let object = value.as_object().ok_or_else(|| {
        RuntimeError::Application("Provider credentials must be a JSON object.".into())
    })?;
    object
        .iter()
        .map(|(name, value)| {
            let value = value.as_str().ok_or_else(|| {
                RuntimeError::Application("Provider credential values must be strings.".into())
            })?;
            if name.trim().is_empty() {
                return Err(RuntimeError::Application(
                    "Provider credential names cannot be empty.".into(),
                ));
            }
            Ok((name.clone(), ProviderSecret::new(value)))
        })
        .collect()
}

fn secrets_json(secrets: &BTreeMap<String, ProviderSecret>) -> serde_json::Value {
    serde_json::Value::Object(
        secrets
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    serde_json::Value::String(value.expose_secret().to_owned()),
                )
            })
            .collect(),
    )
}

fn provider_workspace_spec(record: &WorkspaceRecord) -> ProviderWorkspaceSpec {
    ProviderWorkspaceSpec {
        name: record.name.clone(),
        cover: record.cover_resource_id.map(|id| id.get().to_string()),
        rules: record.rules.clone(),
        provider_config: record.provider_config.clone(),
    }
}

/// A member whose chat app is still being created; it has no profile to update yet.
pub(crate) fn awaiting_onboarding(record: &AgentRecord) -> bool {
    record
        .provider_agent_config
        .get("mode")
        .and_then(serde_json::Value::as_str)
        == Some("new")
}

pub(crate) fn provider_agent_spec(record: &AgentRecord) -> ProviderAgentSpec {
    ProviderAgentSpec {
        name: record.name.clone(),
        role: record.role.clone(),
        bio: record.bio.clone(),
        avatar: record.avatar.clone(),
        soul: record.soul.clone(),
        machine_id: record.machine_id.clone(),
        harness_id: record.harness_id.clone(),
        model: record.model.clone(),
        thinking_level: record.thinking.clone(),
        auto_reaction: record.auto_reaction.clone(),
        cli_path: record.cli_path.clone(),
        environment_variables: record
            .env
            .iter()
            .map(|(name, value)| ProviderEnvironmentVariable {
                name: name.clone(),
                value: value.clone(),
            })
            .collect(),
        provider_agent_config: record.provider_agent_config.clone(),
    }
}

fn onboarding_dto(
    workspace: &WorkspaceRecord,
    state: ProviderOnboarding,
) -> ProviderOnboardingState {
    ProviderOnboardingState {
        workspace: Some(WorkspaceRef {
            workspace_id: workspace.id.to_string(),
        }),
        provider_id: workspace.provider_id.to_string(),
        step: state.step,
        status: onboarding_status(state.status),
        payload_json: state.opaque_payload.to_string(),
        verification_uri: state.verification_uri.unwrap_or_default(),
        poll_interval_seconds: state.poll_interval_seconds.unwrap_or_default(),
        error_code: state.error_code.unwrap_or_default(),
        error_message: state.error_message.unwrap_or_default(),
    }
}

fn onboarding_status(status: ProviderOnboardingStatus) -> OnboardingStatus {
    match status {
        ProviderOnboardingStatus::ActionRequired => OnboardingStatus::ActionRequired,
        ProviderOnboardingStatus::Verifying => OnboardingStatus::Verifying,
        ProviderOnboardingStatus::Ready => OnboardingStatus::Ready,
        ProviderOnboardingStatus::Error => OnboardingStatus::Error,
    }
}

pub(crate) fn workspace_id(value: Option<WorkspaceRef>) -> Result<WorkspaceId, RuntimeError> {
    WorkspaceId::new(
        value
            .ok_or_else(|| RuntimeError::Application("workspace ref required".into()))?
            .workspace_id,
    )
    .map_err(|error| RuntimeError::InvalidCore(error.to_string()))
}
fn agent_id(value: Option<AgentRef>) -> Result<(WorkspaceId, AgentId), RuntimeError> {
    let value = value.ok_or_else(|| RuntimeError::Application("agent ref required".into()))?;
    Ok((
        WorkspaceId::new(value.workspace_id)
            .map_err(|error| RuntimeError::InvalidCore(error.to_string()))?,
        AgentId::new(value.agent_id)
            .map_err(|error| RuntimeError::InvalidCore(error.to_string()))?,
    ))
}
fn parse_json(value: &str) -> Result<serde_json::Value, RuntimeError> {
    if value.trim().is_empty() {
        return Ok(serde_json::Value::Object(Default::default()));
    }
    serde_json::from_str(value)
        .map_err(|error| RuntimeError::Application(format!("invalid json: {error}")))
}
fn nonempty(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

pub(crate) fn validate_harness_selection(
    inventory: &[meerkat_protocol::HarnessInfo],
    harness_id: &str,
    model_id: &str,
    thinking_level: &str,
) -> Result<(), RuntimeError> {
    if let Some(model) = inventory
        .iter()
        .find(|h| h.harness_id == harness_id)
        .and_then(|h| h.model_catalog.as_ref())
        .and_then(|catalog| {
            catalog
                .models
                .iter()
                .find(|model| model.model_id == model_id)
        })
    {
        if !thinking_level.is_empty()
            && !model
                .supported_thinking_levels
                .contains(&thinking_level.to_owned())
        {
            return Err(RuntimeError::InvalidCore("thinking_level_invalid".into()));
        }
    }
    if !inventory.iter().any(|h| h.harness_id == harness_id) {
        return Err(RuntimeError::HarnessUnavailableOnMachine);
    }
    Ok(())
}
