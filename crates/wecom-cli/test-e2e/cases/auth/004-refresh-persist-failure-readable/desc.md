# 刷新落盘失败可读提示（e2e）

- 前置：启用 `custom-endpoint` feature；`WECOM_CLI_CONFIG_DIR` 预置 bot + token 凭据；`WECOM_CLI_BASE_URL` 指向 mock；`WECOM_CLI_AUTH_ENDPOINT` 指向 mock 引导端点；显式移除 `WECOM_CLI_ACCESS_TOKEN`。
- mock：discovery 成功；`/department/list` 返回顶层 `errcode=853004`；`/get_cli_config` 阻塞到测试完成文件替换后返回 `errcode=0, token="tok-new"`。
- 文件替换：引导请求到达后，把 `credentials.enc` 从文件换成目录，使 `atomic_write` 发布失败。
- 命令：`wecom-cli hr department list --id root`。
- 断言：退出码 1；stdout 的 `type` 为 `IOError`、`code` 为 `893003`、`message` 以「本地授权凭证已过期，自动刷新失败：」开头并含 `Failed to publish file`，且含 `kind` 字段；业务端点与引导端点各命中一次；stdout 不暴露 853004。
