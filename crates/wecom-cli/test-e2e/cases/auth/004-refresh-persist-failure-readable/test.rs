// Process-level: 853004 刷新成功但凭据落盘失败时，输出带认证上下文的 IOError。
//
// 预置带 bot + token 的凭据；业务端点返回 853004；引导端点阻塞到测试把
// credentials.enc 换成目录后再返回新 token，使后续落盘 rename 失败。

#[cfg(feature = "custom-endpoint")]
#[allow(clippy::disallowed_methods)] // 测试夹具：在临时目录替换凭据文件。
#[test]
fn run() {
    use std::sync::mpsc;
    use std::time::Duration;

    let cwd = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    seed_credentials_with_bot(cfg_dir.path());

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (server_url, auth_url, method, auth_mock, _keep, arrived_rx, release_tx) =
        rt.block_on(async {
            let mut server = Server::new_async().await;
            let (catalog, hr) = setup_discovery_mocks(&mut server).await;

            let method = server
                .mock("POST", "/department/list")
                .with_status(200)
                .with_header("content-type", "application/json")
                .with_body(
                    json!({
                        "errcode": 853004,
                        "errmsg": "token expired",
                        "results_json": "{}"
                    })
                    .to_string(),
                )
                .expect(1)
                .create_async()
                .await;

            let (arrived_tx, arrived_rx) = mpsc::channel::<()>();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let arrived_tx = std::sync::Arc::new(std::sync::Mutex::new(arrived_tx));
            let release_rx = std::sync::Arc::new(std::sync::Mutex::new(release_rx));

            let auth_mock = server
                .mock("POST", "/get_cli_config")
                .with_status(200)
                .with_header("content-type", "application/json")
                // mockito 的 chunked body 回调在独立线程执行；这里阻塞到文件替换完成。
                .with_chunked_body(move |w| {
                    arrived_tx.lock().unwrap().send(()).unwrap();
                    release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10))
                        .expect("test did not release bootstrap response");
                    std::io::Write::write_all(
                        w,
                        json!({"errcode": 0, "token": "tok-new"})
                            .to_string()
                            .as_bytes(),
                    )
                })
                .expect(1)
                .create_async()
                .await;

            let server_url = server.url();
            let auth_url = format!("{server_url}/get_cli_config");
            (
                server_url,
                auth_url,
                method,
                auth_mock,
                (server, catalog, hr),
                arrived_rx,
                release_tx,
            )
        });

    let mut cmd = assert_cmd::Command::cargo_bin("wecom-cli").unwrap();
    cmd.timeout(Duration::from_secs(30))
        .current_dir(cwd.path())
        .env("WECOM_CLI_BASE_URL", &server_url)
        .env("WECOM_CLI_CONFIG_DIR", cfg_dir.path())
        .env("WECOM_CLI_AUTH_ENDPOINT", &auth_url)
        .env_remove("WECOM_CLI_ACCESS_TOKEN")
        .args(["hr", "department", "list", "--id", "root"]);

    let waiter = std::thread::spawn(move || cmd.output().unwrap());

    arrived_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("bootstrap request did not arrive");
    let creds = cfg_dir.path().join("credentials.enc");
    std::fs::remove_file(&creds).unwrap();
    std::fs::create_dir(&creds).unwrap();
    release_tx.send(()).unwrap();

    let output = waiter.join().unwrap();

    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!(
            "stdout is not JSON: {e}\nstdout: {stdout}\nstderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });

    let expected = "本地授权凭证已过期，自动刷新失败：";
    let message = value["error"]["message"].as_str().unwrap_or_default();
    assert_eq!(value["error"]["type"], json!("IOError"));
    assert_eq!(value["error"]["code"], json!(893003));
    assert!(message.starts_with(expected), "message: {message}");
    assert!(
        message.contains("Failed to publish file"),
        "message: {message}"
    );
    assert!(value["error"]["kind"].is_string(), "stdout: {stdout}");
    assert!(!stdout.contains("853004"), "stdout: {stdout}");

    method.assert();
    auth_mock.assert();
}
