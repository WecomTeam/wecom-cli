# 刷新换取失败透传后台错误（e2e）

- 前置：启用 `custom-endpoint` feature；`WECOM_CLI_CONFIG_DIR` 预置 bot + token 凭据；`WECOM_CLI_BASE_URL` 指向 mock；`WECOM_CLI_AUTH_ENDPOINT` 指向 mock 引导端点；显式移除 `WECOM_CLI_ACCESS_TOKEN`。
- mock：discovery 成功；`/department/list` 返回顶层 `errcode=853004`；`/get_cli_config` 返回 `errcode=40001, errmsg="invalid bot secret"`。
- 命令：`wecom-cli hr department list --id root`。
- 断言：退出码 1；stdout 为引导端点的原始响应体 `{"errcode":40001,"errmsg":"invalid bot secret","results_json":null}`（`Api` 无 `error` 对象，上下文前缀只体现在 message/日志，body 与 `errcode` 原样透传）；业务端点与引导端点各命中一次；stdout 不暴露业务端点的 853004。
