#[test]
fn daemon_business_scenario() {
    let executable = std::env::current_exe().expect("test executable");
    let helper = executable
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples")
        .join(format!(
            "runtime_daemon_e2e{}",
            std::env::consts::EXE_SUFFIX
        ));
    let helper = std::env::var_os("MEERKAT_E2E_HELPER_RUNTIME_DAEMON_E2E")
        .map(std::path::PathBuf::from)
        .unwrap_or(helper);
    let output = std::process::Command::new(helper)
        .output()
        .expect("start daemon scenario helper");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("runtime-daemon E2E passed; result="),
        "daemon scenario entrypoint did not run"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tailscale_remote_access_discovery_and_stopped_state_e2e() {
    use meerkat_client::{ManagementClient, RuntimeManagementClient};
    use meerkat_protocol::RemoteEndpointKind;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::time::Duration;
    use tokio::time::timeout;

    async fn run_probe(status_json: &str) -> meerkat_protocol::RemoteAccess {
        let home = tempfile::tempdir().expect("tempdir");
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let fake_tailscale = bin.join("tailscale");
        std::fs::write(
            &fake_tailscale,
            format!("#!/bin/sh\nprintf '%s' '{status_json}'\n"),
        )
        .expect("write fake tailscale");
        std::fs::set_permissions(&fake_tailscale, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake tailscale");
        std::fs::write(
            home.path().join("runtime.json"),
            r#"{"machine_link_listen":"127.0.0.1:0","remote_access_port":0}"#,
        )
        .expect("runtime.json");
        let existing_path = std::env::var_os("PATH").unwrap_or_default();
        let joined_path =
            std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&existing_path)))
                .expect("join PATH");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_meerkatd"))
            .arg("--home")
            .arg(home.path())
            .env("PATH", joined_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn meerkatd");
        let run = home.path().join("run");
        let client = timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(client) = RuntimeManagementClient::connect_local(&run).await {
                    break client;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("connect meerkatd");
        let access = client
            .enable_remote_access()
            .await
            .expect("enable_remote_access");
        let _ = child.kill().await;
        let _ = child.wait().await;
        access
    }

    let running = run_probe(
        r#"{"BackendState":"Running","Self":{"DNSName":"studio.tail1234.ts.net.","TailscaleIPs":["100.88.1.2","fd7a:115c:a1e0::1"]}}"#,
    )
    .await;
    let address = running.address.as_deref().expect("running address");
    assert!(
        address.starts_with("studio.tail1234.ts.net:"),
        "expected MagicDNS address, got {address}"
    );
    assert!(
        running.endpoints.iter().any(|endpoint| {
            endpoint.kind == RemoteEndpointKind::Tailscale && endpoint.address == address
        }),
        "expected Tailscale endpoint in {:?}",
        running.endpoints
    );

    let stopped = run_probe(
        r#"{"BackendState":"Stopped","Self":{"DNSName":"stale.tail1234.ts.net.","TailscaleIPs":["100.88.1.9"]}}"#,
    )
    .await;
    assert!(
        stopped.address.as_deref().is_none_or(
            |value| !value.contains("stale.tail1234.ts.net") && !value.contains("100.88.1.9")
        ),
        "stopped Tailscale address leaked: {:?}",
        stopped.address
    );
    assert!(
        stopped
            .endpoints
            .iter()
            .all(|endpoint| endpoint.kind != RemoteEndpointKind::Tailscale),
        "stopped Tailscale leaked into endpoints: {:?}",
        stopped.endpoints
    );
}
