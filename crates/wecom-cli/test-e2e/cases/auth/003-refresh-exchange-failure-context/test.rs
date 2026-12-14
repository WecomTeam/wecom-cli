// Process-level: 853004 后静默刷新换取失败、且原因是后台业务错误时，透传该错误。
//
// 预置带 bot + token 的凭据，业务端点返回 853004，引导端点返回 40001；
// 断言真实 CLI 的 stdout 为引导端点的原始响应体（errcode 透传），退出码 1。

use assert_json_diff::assert_json_eq;

#[cfg(feature = "custom-endpoint")]
#[test]
fn run() {
    let cwd = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    seed_credentials_with_bot(cfg_dir.path());

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (server_url, auth_url, method, auth_mock, _keep) = rt.block_on(async {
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

        let auth_mock = server
            .mock("POST", "/get_cli_config")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(json!({"errcode": 40001, "errmsg": "invalid bot secret"}).to_string())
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
        )
    });

    let output = assert_cmd::Command::cargo_bin("wecom-cli")
        .unwrap()
        .current_dir(cwd.path())
        .env("WECOM_CLI_BASE_URL", &server_url)
        .env("WECOM_CLI_CONFIG_DIR", cfg_dir.path())
        .env("WECOM_CLI_AUTH_ENDPOINT", &auth_url)
        .env_remove("WECOM_CLI_ACCESS_TOKEN")
        .args(["hr", "department", "list", "--id", "root"])
        .output()
        .unwrap();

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

    // 后台业务错误原样返回：errcode 与原始 body 透传，不叠加授权上下文。
    assert_json_eq!(
        value,
        json!({"errcode": 40001, "errmsg": "invalid bot secret", "results_json": null})
    );
    assert!(!stdout.contains("853004"), "stdout: {stdout}");

    method.assert();
    auth_mock.assert();
}
