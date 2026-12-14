# CLI 命令参考

本文档描述 `wecom-cli` 的命令模型、参数约定、运行时路径、环境变量与错误格式。

## 命令模型

`wecom-cli` 的命令分为四类：

| 形态 | 说明 |
| --- | --- |
| `wecom-cli <service> [resource...] <method> [flags]` | 调用远程服务方法。`service` 由服务端 discovery 动态下发，方法可能带嵌套资源路径（如 `message aibot sessions list`） |
| `wecom-cli <service> +<helper> [flags]` | 本地 helper（`+` 前缀），由产品层注册 |
| `wecom-cli auth <init\|show>` | 授权管理（内建扩展命令） |
| `wecom-cli doctor` | 环境自检：检测当前环境是否满足 wecom-cli 正常运行（内建扩展命令，不触网读写业务数据） |
| `wecom-cli schema ...` / `wecom-cli cache ...` | 内建命令（隐藏在 `--help` 之外，见下文） |

说明：

- 服务目录与工具 schema 均在线获取，因此查看帮助与调用工具需要凭证与网络。
- 可用的 `service` 列表以 `wecom-cli --help` 实际输出为准。常见品类：`message`（消息）、`mail`（邮件）、`doc`（在线文档/文档管理）、`sheet`（在线表格）、`smartsheet`（智能表格）、`smartpage`（智能文档）、`calendar`（日程）、`meeting`（会议）、`todo`（待办）、`disk`（微盘）、`contact`（通讯录）、`media`（媒体文件）、`identity`（身份）。

## 配置凭证 `auth`

交互式配置企业微信机器人凭证，加密存储到本地（见「运行时路径」）。仅需执行一次：

```bash
# 配置凭证（交互式选择接入方式；非交互环境自动使用扫码接入）
wecom-cli auth init

# 查看授权状态
wecom-cli auth show
```

支持两种接入方式：

- **扫码接入（推荐）**：终端展示二维码，使用企业微信扫码创建绑定；扫码等待超时为 5 分钟
- **手动接入**：输入 Bot ID 和 Secret，获取方式[参考](https://open.work.weixin.qq.com/help2/pc/cat?doc_id=21677)

### `auth init` 参数

| 参数 | 说明 |
| --- | --- |
| `--noninteractive` | 跳过交互选择，直接使用扫码接入（CI/脚本/管道等非交互环境适用） |
| `--no-browser` | 扫码时不自动打开浏览器 |
| `--output-qrcode <PATH>` | 将二维码输出为 PNG 文件（相对路径基于当前目录解析） |
| `--manual` | 跳过交互选择，手动输入 Bot ID 和 Secret（需要终端） |

### `auth show` 参数

默认输出人类可读的 `Status` 与 `Bot ID`。

| 参数 | 说明 |
| --- | --- |
| `--status` | 仅输出 `authorized` / `unauthorized` 单行，便于脚本判断 |

## 环境自检 `doctor`

检测当前环境是否满足 `wecom-cli` 的正常运行，不依赖授权、不读写远端业务数据：

```bash
wecom-cli doctor
wecom-cli doctor --phase env,fs --max-mb 10 --out /tmp/doctor.json
```

检查分六组：`env`（运行环境）、`fs`（配置目录往返、固定临时目录/cwd 大文件读写、沙箱写读删与越界拒绝）、`crypto`（AES-256-GCM 往返、keyring 可用性、凭据文件）、`net`（DNS 与 TLS）、`output`（JSON 序列化、TTY）、`edge`（并发写、Unicode 文件名）。报告为固定 schema 的 JSON，退出码 `0` 表示无 FAIL、`1` 表示存在 FAIL（SKIP 不计为失败）。

| 参数 | 说明 |
| --- | --- |
| `--out <PATH>` | 报告输出路径（默认 `./doctor.json`） |
| `--phase <GROUPS>` | 只跑指定组，逗号分隔，或 `all`（默认） |
| `--max-mb <MB>` | 大文件读写校验的大小（默认 10） |

## 查看帮助 `--help`

支持获取各级命令的使用方式：

```bash
# 列出所有支持的命令和品类
wecom-cli --help

# 列出指定品类下的所有工具
wecom-cli <service> --help

# 列出指定工具所需的输入
wecom-cli <service> [resource...] <method> --help
```

此外，每个服务与方法都支持文档 flag：

- `wecom-cli <service> --schema` / `--doc`：输出服务 schema / 文档
- `wecom-cli <service> <method> --schema` / `--doc`：输出方法 schema / 文档（含 TS 类型声明）

`--version` 输出格式：`wecom-cli <version> (<distribution> <RFC 3339 构建时间> <git_commit_id>)`。

## 调用工具

通用格式：

```bash
wecom-cli <service> [resource...] <method> [--param value ...] [--json '<JSON>'] [flags]
```

请求体有三种给出方式，可组合：

| 方式 | 说明 |
| --- | --- |
| 命名参数 | 由方法 schema 生成的 clap 参数（如 `--id root`），类型与必填性以 `--help` 为准 |
| `--json '<JSON>'` | 直接给定完整请求体 JSON 字符串 |
| `--set path=value` | 深层路径覆盖，可重复（如 `--set extra.flag=true`）；非法 JSON 片段会自动修复 |

示例：

```bash
# 无参方法（含嵌套资源路径）
wecom-cli message aibot sessions list

# --json 给定请求体
wecom-cli doc search --json '{"keywords":["周报"],"limit":10}'
```

执行相关 flag（所有方法通用）：

| Flag | 说明 |
| --- | --- |
| `--dry-run` | 仅在本地校验并打印将发送的请求，不实际调用 |
| `--page-count <n>` | 启用游标式自动分页，最多拉取 n 页；输出为 NDJSON（每行一页） |
| `--page-delay <ms>` | 分页请求间隔毫秒数，默认 100 |
| `--output` / `-o <file>` | 将响应体写入文件 |
| `--output-dir <dir>` | 指定下载文件的落盘目录（默认当前目录） |

输出形态：

- 默认：compact JSON 输出到 stdout
- 下载：下载类方法把文件落盘到当前目录（`--output-dir` 可改目录、`--output` 可指定完整路径），stdout 输出 `DownloadResult` JSON（含 `content_type`、`file_path`、`size`）；创建时按 `0600` 请求权限，部分平台（如 OpenHarmony 的用户存储）最终权限由文件系统策略决定，实测可能为 `0660`
- 写文件：任意方法可用 `--output` 把响应体写入指定文件；JSON 响应的落盘只能走 `--output` 或 shell 重定向，`--output-dir` 不产生 JSON 文件
- 分页：NDJSON 多行输出（`--output` 时写入文件）

## 内建命令

以下命令隐藏在 `--help` 之外，面向调试与集成场景：

```bash
wecom-cli schema list                        # 列出所有服务及方法 schema
wecom-cli schema get <service.resource.method>  # 获取指定方法 schema（点分隔路径）
wecom-cli cache status                       # 查看 discovery 缓存状态
wecom-cli cache clear                        # 清除所有 discovery 缓存
```

## 运行时路径

| 项目 | 默认位置 | 备注 |
| --- | --- | --- |
| 配置目录 | `~/.config/wecom` | 可由 `WECOM_CLI_CONFIG_DIR` 覆盖 |
| 凭据文件 | `<config_dir>/credentials.enc` | `auth init` 时创建；AES-256-GCM 加密（创建时请求 `0600`，最终权限受平台文件系统策略影响），bot 信息与 token 共存于同一文件 |
| 加密密钥 | 系统 keyring 或 `<config_dir>/.encryption_key` | 无系统 keyring 时的文件回退（创建时请求 `0600`，最终权限受平台文件系统策略影响） |
| discovery 缓存 | `<config_dir>/cache` | 服务目录与 schema 缓存，TTL 60 秒 |
| 下载目录 | 当前工作目录 | 下载类方法的文件默认落盘位置；单次调用可用 `--output-dir` 覆盖 |

## 环境变量

| 变量 | 作用 |
| --- | --- |
| `WECOM_CLI_CONFIG_DIR` | 覆盖默认配置目录 |
| `WECOM_CLI_ACCESS_TOKEN` | 直接指定 Bearer access token，优先于 `credentials.enc` 文件来源（空串视为未设置）。无配套 bot 凭据：token 失效（853004）时不参与静默刷新，直接返回错误，需自行更新该环境变量 |
| `WECOM_CLI_ADDITIONAL_HEADERS` | 额外请求头，值为 JSON object（`Record<string, string>`）；同时支持 `WECOM_CLI_ADDITIONAL_HEADERS_*` 后缀形式的多个变量，取值同为 JSON object |
| `WECOM_CLI_LOG_LEVEL` | 打开 stderr 文本日志并设置过滤级别（如 `debug`、`wecom=trace`；非法值回退 `warn`） |
| `WECOM_CLI_LOG_DIR` | 打开 JSON Lines 日志输出，按天写入 `<dir>/ww.log.<日期>`（UTC+8） |

## 配置文件 `config.json`

存放于 `<config_dir>/config.json`，全部字段可选：

```json
{
    "headers": { "X-Custom": "value" }
}
```

| 字段 | 作用 |
| --- | --- |
| `headers` | 额外请求头（别名 `additional_headers`） |

说明：

- 环境变量优先级高于配置文件。
- access token 不允许经 `config.json` 配置，来自 `WECOM_CLI_ACCESS_TOKEN` 环境变量（优先）或 `credentials.enc`。

## 退出码与错误格式

| 退出码 | 含义 |
| --- | --- |
| `0` | 成功（含 `--help` / `--version`） |
| `1` | 运行时错误（网络、鉴权、IO、后台业务错误等） |
| `2` | 用法错误（参数缺失、未知命令等；后台返回用法类错误码时也会渲染当前命令 help） |

错误以结构化 JSON 输出到 stdout：

```json
{
    "error": {
        "type": "AuthError",
        "code": 893201,
        "message": "..."
    }
}
```

- CLI 自身错误的 `code` 段：`893000–893099`（lib）、`893100–893199`（transport）、`893200–893299`（bin），`893999` 为共享兜底码。
- token 失效（853004）后的静默刷新失败：对外返回**原因自身的错误类型与错误码**，仅在 `message` 补充 `本地授权凭证已过期，自动刷新失败：<原因>`（如落盘 IO 失败仍为 `IOError` / 893003）；后台业务错误同样补前缀，其 `errcode` 与响应体仍原样透传。
- 后台业务错误（`errcode != 0`）直接透传后台响应体与原 `errcode`。
- 日志与提示信息一律走 stderr，不污染 stdout 的 JSON 输出。
