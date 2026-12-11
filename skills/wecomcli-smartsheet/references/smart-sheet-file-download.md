# 下载文件列附件（smartsheet files download）

将智能表格 `attachment` 类型字段中的附件下载到本地，返回本地文件路径。调用前完整阅读 `references/smart-sheet-read.md`，读取目标记录并取得附件的 `fileUrl`。

## 命令

```bash
wecom-cli smartsheet files download --json '{"url": "<fileUrl>"}'
```

`<fileUrl>` 仅表示占位符。实际调用时，按照 `references/smart-sheet-record-values.md` 的「命令拼接安全规范」将包含真实 URL 的 JSON 参数作为纯数据传入。

## 请求参数

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `url` | string | 是 | 从文件列记录值的 `fileUrl` 获取，原样传入 |

## 返回值

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `file_path` | string | 下载后的本地文件路径 |
| `size` | number | 文件大小，单位字节 |

## 使用规则

1. 先按 `references/smart-sheet-read.md` 读取目标记录。`records query` 可用于定位记录，但其 `attachment` 查询值通常只有文件名；需使用 `records list` 取得包含 `fileUrl` 的原始文件列值。若当前返回值只有文件名，继续读取记录，不要把文件名作为 URL。
2. 仅从实际返回的 `attachment` 字段 `CellAttachmentValue.fileUrl` 取值，逐个附件下载；不要猜测或自行构造 URL。
3. `fileUrl` 可能是微盘链接，也可能是 `*ss*` 前缀标识；两种都原样传入 `url`，无需区分存储来源。
4. 此命令只下载文件列附件。读取智能表格内容仍用 `records query` / `records list`；导出智能表格本身不属于此命令。
5. 下载成功后核对返回的 `file_path` 对应本地文件存在，并以 `size`（字节）核对文件大小；向用户交付本地路径。
