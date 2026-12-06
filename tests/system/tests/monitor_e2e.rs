use meerkat_system_e2e::{Result, RigConfig, Script, SystemRig};
use std::time::Duration;

fn config() -> RigConfig {
    RigConfig {
        harness_executable: env!("CARGO_BIN_EXE_system-harness").into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn monitor_cross_turn_lines_exit_and_busy_steer() -> Result<()> {
    let mut settings = config();
    settings.harness_capabilities.push("steer".into());
    let rig = SystemRig::start(settings).await?;
    let team = rig.workspace("team").await?;

    let gates = tempfile::tempdir()?;
    let emit_gate = gates.path().join("emit.gate");
    let busy_gate = gates.path().join("busy.gate");
    let exit_gate = gates.path().join("exit.gate");
    let command = format!(
        "while [ ! -f '{}' ]; do sleep 0.02; done; echo 'event-alpha'; while [ ! -f '{}' ]; do sleep 0.02; done; echo 'busy-line'; while [ ! -f '{}' ]; do sleep 0.02; done; exit 0",
        emit_gate.display(),
        busy_gate.display(),
        exit_gate.display(),
    );

    let agent = team
        .agent("watcher")
        .harness(Script::MonitorDriver {
            name: "spindle-watch".into(),
            command,
            notify: "lines".into(),
            stall_seconds: None,
            stop_on_stalled: false,
            hold_second_mention: true,
        })
        .create()
        .await?;

    // Turn 1: Agent starts the monitor and finishes the turn without blocking.
    team.mention(&agent, "team-chat", "alice", "start watching")
        .await?;
    rig.settle().await?;
    assert_eq!(
        team.outbound(&agent, "team-chat")
            .iter()
            .map(|msg| msg.content.as_str())
            .collect::<Vec<_>>(),
        ["monitor-started"]
    );
    assert_eq!(agent.executions().await?.len(), 1);

    // Trigger first background line while Agent is idle -> wakes Turn 2 automatically,
    // which verifies `monitor_list` and `monitor_read` and replies.
    std::fs::write(&emit_gate, "go")?;
    agent
        .wait_for(|executions, _| executions.len() >= 2 && executions[1].state == "succeeded")
        .await?;
    rig.settle().await?;
    assert_eq!(
        team.outbound(&agent, "team-chat")
            .iter()
            .map(|msg| msg.content.as_str())
            .collect::<Vec<_>>(),
        ["monitor-started", "monitor-lines-ok"]
    );

    // Put the Agent into an active (held) turn, then emit another background line:
    // the monitor event steers the running turn directly without dropping or spawning a duplicate.
    team.mention(&agent, "team-chat", "alice", "hold while busy")
        .await?;
    agent.wait_until_running().await?;
    std::fs::write(&busy_gate, "go")?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let steers = agent.received_steers()?;
            if steers.iter().any(|item| {
                item["input"]
                    .as_str()
                    .is_some_and(|text| text.contains("busy-line"))
            }) {
                break Ok::<_, Box<dyn std::error::Error + Send + Sync>>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    agent.release_run().await?;
    rig.settle().await?;
    assert_eq!(agent.executions().await?.len(), 3);

    // Trigger process exit while idle -> wakes Turn 4 automatically with exit status.
    std::fs::write(&exit_gate, "go")?;
    agent
        .wait_for(|executions, _| executions.len() >= 4 && executions[3].state == "succeeded")
        .await?;
    rig.settle().await?;
    assert_eq!(
        team.outbound(&agent, "team-chat")
            .iter()
            .map(|msg| msg.content.as_str())
            .collect::<Vec<_>>(),
        [
            "monitor-started",
            "monitor-lines-ok",
            "busy-turn-done",
            "monitor-exited-ok"
        ]
    );
    rig.close().await
}

#[tokio::test]
async fn monitor_stalled_stop_and_machine_restart_reconcile() -> Result<()> {
    let mut rig = SystemRig::start(config()).await?;
    {
        let team = rig.workspace("team").await?;

        // 1. Stalled detection on a silent exit-mode monitor wakes the Agent,
        //    which stops it cleanly with `monitor_stop`.
        let stalled_agent = team
            .agent("stalled")
            .harness(Script::MonitorDriver {
                name: "silent-build".into(),
                command: "sleep 60".into(),
                notify: "exit".into(),
                stall_seconds: Some(1),
                stop_on_stalled: true,
                hold_second_mention: false,
            })
            .create()
            .await?;
        team.mention(&stalled_agent, "team-chat", "alice", "run build")
            .await?;
        stalled_agent
            .wait_for(|executions, _| executions.len() >= 2 && executions[1].state == "succeeded")
            .await?;
        rig.settle().await?;
        assert_eq!(
            team.outbound(&stalled_agent, "team-chat")
                .iter()
                .map(|msg| msg.content.as_str())
                .collect::<Vec<_>>(),
            ["monitor-started", "monitor-stalled-stopped"]
        );

        // 2. A running monitor interrupted by a Machine restart is reconciled on startup
        //    and wakes the Agent with a `restarted` notice.
        let restart_agent = team
            .agent("restarter")
            .harness(Script::MonitorDriver {
                name: "long-daemon".into(),
                command: "sleep 60".into(),
                notify: "exit".into(),
                stall_seconds: Some(0),
                stop_on_stalled: false,
                hold_second_mention: false,
            })
            .create()
            .await?;
        team.mention(&restart_agent, "team-chat", "alice", "watch long job")
            .await?;
        rig.settle().await?;
        assert_eq!(restart_agent.executions().await?.len(), 1);
    }

    rig.restart_machine().await?;
    let team = rig.existing_workspace("team");
    let restart_agent = team.existing_agent("restarter");
    restart_agent
        .wait_for(|executions, _| executions.len() >= 2 && executions[1].state == "succeeded")
        .await?;
    rig.settle().await?;
    assert_eq!(
        team.outbound(&restart_agent, "team-chat")
            .iter()
            .map(|msg| msg.content.as_str())
            .collect::<Vec<_>>(),
        ["monitor-started", "monitor-restarted"]
    );
    rig.close().await
}
