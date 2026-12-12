use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paused_workspace_keeps_successful_agent_send() {
    let temp = tempfile::tempdir().unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        paused_send(&temp.path().join("paused-send.db")),
    )
    .await
    .unwrap()
    .unwrap();
}

async fn paused_send(db: &Path) -> Result<(), String> {
    let workspace = WorkspaceId::new("pause_workspace").map_err(err)?;
    let agent = AgentId::new("pause_agent").map_err(err)?;
    let channel = ChannelId::new("chat").map_err(err)?;
    let state = Arc::new(FakeState::default());
    let mut runtime = scenario_runtime(RuntimeConfig {
        database: DatabaseConfig::new(db),
        retry: Default::default(),
    })
    .map_err(err)?;
    runtime
        .storage()
        .create_workspace(WorkspaceSpec {
            id: workspace.clone(),
            name: "Pause Workspace".into(),
            provider_id: ProviderId::new("fixture").map_err(err)?,
            provider_config: json!({}),
            provider_secret: json!({}),
            active: true,
            now: 1,
        })
        .map_err(err)?;
    runtime
        .storage()
        .create_agent(AgentSpec {
            machine_id: "fixture-machine".into(),
            workspace_id: workspace.clone(),
            id: agent.clone(),
            name: "Pause Agent".into(),
            now: 1,
        })
        .map_err(err)?;
    register(
        &mut runtime,
        workspace.clone(),
        ProviderId::new("fixture").map_err(err)?,
        state.clone(),
    )
    .await?;
    runtime
        .configure_agent(
            &workspace,
            agent_config(&workspace, &agent, &channel, "provider_pause_agent"),
        )
        .await
        .map_err(err)?;
    runtime.start().await.map_err(err)?;
    runtime
        .coordinate_event(
            &workspace,
            message(
                &channel,
                "pause-chat",
                "pause-trigger",
                "start",
                &agent,
                "human",
            ),
            2,
        )
        .await
        .map_err(err)?;
    let runtime = Arc::new(runtime);
    let (release_tx, release_rx) = oneshot::channel();
    let machine = Arc::new(GateMachine {
        release: tokio::sync::Mutex::new(Some(release_rx)),
        started: tokio::sync::Notify::new(),
        outcome: no_reply_outcome(),
    });
    let task_runtime = runtime.clone();
    let task_machine = machine.clone();
    let task_workspace = workspace.clone();
    let task_agent = agent.clone();
    let execution = tokio::spawn(async move {
        task_runtime
            .execute_ready(&task_workspace, &task_agent, task_machine.as_ref(), 3)
            .await
    });
    machine.started.notified().await;
    runtime.pause_workspace(&workspace, 4).await.map_err(err)?;
    let send_request = meerkat_storage::SendRequest {
        workspace_id: workspace.clone(),
        channel_id: channel.clone(),
        provider_chat_id: "pause-chat".into(),
        request_key: "paused-agent-send".into(),
        sender_agent_id: agent.clone(),
        content: "Work completed.".into(),
        now: 5,
    };
    let attempt = runtime
        .storage()
        .begin_send(send_request.clone())
        .map_err(err)?;
    state.push_send(SendMode::Sent("paused-provider-message".into()));
    let result = runtime
        .send_message(
            &workspace,
            agent.clone(),
            meerkat_provider::SendMessageSpec {
                channel_id: channel,
                chat_id: "pause-chat".into(),
                message_id: MessageId::new(attempt.message_id).map_err(err)?,
                idempotency_key: send_request.request_key.clone(),
                content: send_request.content,
                reply_to: None,
                mentions: Vec::new(),
                attachments: Vec::new(),
                force: false,
                provider_agent_config: json!({"tenant":"fixture"}),
            },
        )
        .await
        .map_err(err)?;
    ensure(
        result.status == meerkat_provider::SendMessageStatus::Sent,
        "paused send returns success",
    )?;
    let stored = runtime
        .storage()
        .send_attempt(&send_request.request_key)
        .map_err(err)?;
    ensure(
        stored.state == "sent"
            && stored.provider_message_id.as_deref() == Some("paused-provider-message"),
        "confirmed send remains sent while the execution drains",
    )?;
    release_tx
        .send(())
        .map_err(|_| "release execution".to_owned())?;
    ensure(
        matches!(
            execution.await.map_err(err)?.map_err(err)?,
            ExecutionProgress::Committed {
                committed: true,
                ..
            }
        ),
        "execution finishes after the paused send",
    )?;
    runtime
        .finish_paused_workspace(&workspace)
        .await
        .map_err(err)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paused_workspace_allows_management_without_messaging() {
    use meerkat_protocol::RuntimePeer;

    let (_temp, app, state) = profile_application().await;
    let peer = RuntimePeerAdapter::new(app.clone());
    let workspace = WorkspaceRef {
        workspace_id: "profile_workspace".into(),
    };
    let paused = app
        .set_workspace_state(meerkat_protocol::SetWorkspaceStateRequest {
            request_id: "pause-ws".into(),
            workspace: Some(workspace.clone()),
            desired_state: meerkat_protocol::DesiredState::Paused,
        })
        .await
        .unwrap();
    assert_eq!(
        paused.observed_state,
        meerkat_protocol::ObservedState::Paused
    );

    let inits_before = state.inits.load(Ordering::SeqCst);
    let created = app
        .create_agent(CreateAgentRequest {
            request_id: "paused-create".into(),
            agent: Some(AgentRef {
                workspace_id: "profile_workspace".into(),
                agent_id: "paused_new_agent".into(),
            }),
            name: "Paused New".into(),
            machine_id: "profile-machine".into(),
            harness_id: "fixture".into(),
            model: "fixture".into(),
            provider_agent_config_json: json!({"mode": "new"}).to_string(),
            provider_agent_secrets_json: "{}".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let created_channels = created
        .attention
        .as_ref()
        .map(|a| a.channels.len())
        .unwrap_or(0);
    assert!(
        created_channels > 0,
        "paused create_agent must populate default channel attention"
    );

    let onboarding = app
        .get_agent_onboarding(meerkat_protocol::GetAgentOnboardingRequest {
            request_id: "paused-onboarding".into(),
            agent: created.agent.clone(),
        })
        .await
        .unwrap();
    assert_eq!(onboarding.status, meerkat_protocol::OnboardingStatus::Ready);
    assert_eq!(
        state.inits.load(Ordering::SeqCst),
        inits_before,
        "paused create_agent and onboarding must not start provider reception"
    );

    let updated = app
        .update_agent(UpdateAgentRequest {
            request_id: "paused-update".into(),
            agent: created.agent.clone(),
            name: Some("Paused Renamed".into()),
            attention: created.attention.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(updated.name, "Paused Renamed");

    let interfaces = peer
        .list_provider_interfaces(meerkat_protocol::ListProviderInterfacesRequest {
            request_id: "paused-interfaces".into(),
            workspace: Some(workspace.clone()),
        })
        .await
        .unwrap();
    assert!(
        interfaces
            .interfaces
            .iter()
            .any(|item| item.interface_id == "fixture.echo")
    );
    let echoed = peer
        .invoke_provider_interface(meerkat_protocol::InvokeProviderInterfaceRequest {
            request_id: "paused-echo".into(),
            workspace: Some(workspace.clone()),
            interface_id: "fixture.echo".into(),
            input_json: json!({"value": "paused-ok"}).to_string(),
        })
        .await
        .unwrap();
    assert_eq!(
        echoed.output_json,
        json!({"value": "paused-ok"}).to_string()
    );

    let after = app
        .get_workspace(meerkat_protocol::GetWorkspaceRequest {
            request_id: "paused-check".into(),
            workspace: Some(workspace),
        })
        .await
        .unwrap();
    assert_eq!(
        after.observed_state,
        meerkat_protocol::ObservedState::Paused
    );
    assert!(
        state.shutdowns.load(Ordering::SeqCst) >= state.inits.load(Ordering::SeqCst),
        "temporary lifecycle hosts must be shut down after paused management calls"
    );

    app.shutdown().await.unwrap();
}
