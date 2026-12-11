# doc 文档处理（在线 doc）

本文件覆盖 4 类意图，**先定位再读对应章节**：

| 你要做的事                                        | 章节        |
|----------------------------------------------|-----------|
| 从零新建一篇在线 doc                                 | 新建 doc 文档 |
| 把本地 Word / txt 变成在线 doc；用本地文件覆盖已有在线 doc      | 导入 doc 文档 |
| 看 / 总结 / 问答一篇在线 doc 的内容                      | 读取 doc 文档内容 |
| 改一篇在线 doc                                    | 编辑在线 doc 文档内容 |

# 新建doc文档

新建企微doc文档统一走「**生成 `.docx` → 导入**」两步流程：

1. 生成 `.docx` 文件：按 [+doc-create](doc-create.md) 生成 `.docx` 文件。
2. 导入为企微doc文档：使用下方「导入doc文档」接口将生成的 `.docx` 文件导入为企微doc文档。

# 导入doc文档

把本地文件（`.doc` / `.docx` / `.txt`）导入为企微doc文档；支持导入覆盖已有的在线doc文档。

## 两类典型用途

1. 导入建档：不传 `overwrite_doc_id`，把本地 Word / txt 文件导入为一篇全新在线 doc 文档。
2. 覆盖已有在线 doc：传 `overwrite_doc_id`，用本次导入内容覆盖目标在线 doc 文档的全部内容。（下方「编辑」章节的副本回写复用本接口，靠 `overwrite_doc_id` 区分新建与覆盖。）

## 命令

```bash
wecom-cli doc import --json '<JSON 参数>'
```

## 参数

| 字段          | 类型 | 必填 | 默认值 | 语义 |
|-------------|---|---|---|---|
| `doc_type`  | string | 是 | — | 固定传 `doc` |
| `file_name` | string | 是 | — | 必须与 `file_path` 指向的真实文件**同名同后缀**（如 `report.docx`）；后端据此判断源文件类型；**必传** |
| `file_path` | string | 与 `media_id` 二选一 | — | 源文件的本地绝对路径；与 `media_id` 二选一，二者必填其一 |
| `media_id`  | string | 与 `file_path` 二选一 | — | 已上传素材的 media_id；与 `file_path` 二选一，二者必填其一 |
| `overwrite_doc_id` | string | 否 | — | 要覆盖的文档 docid；传入时将导入内容覆盖已有的在线doc文档，不传则新建文档 |
| `passwd`    | string | 否 | — | Office 文件加密密码（若有） |

## 返回

| 字段 | 类型 | 说明 |
|---|---|---|
| `docid` | string | 导入完成后的文档 ID |
| `url` | string | 导入完成后的访问链接 |
| `task_status` | string | 任务状态枚举，如 `succ` 成功 |

# 读取doc文档内容

## 命令

```bash
wecom-cli doc contents get --json '<JSON 参数>'
```

## 参数

| 字段 | 类型 | 必填 | 默认值 | 语义                                     |
|---|---|----|---|----------------------------------------|
| `docid` | string | 是  | — | doc文档 ID                               |
| `content_type` | string | 否  | `markdown` | 返回内容格式枚举：`text` / `markdown` / `ooxml` |

## 返回

| 字段 | 类型 | 说明                                |
|---|---|-----------------------------------|
| `url` | string | 文档访问链接                            |
| `name` | string | 文档名称                              |
| `file_path` | string | 文档内容的**本地文件路径**；需用 Read 工具读取路径内文本后再展示 |
| `version` | int | 文档版本号                             |
| `creator_userid` | string | 创建者id                             |
| `creator_name` | string | 创建者姓名                             |
| `create_time` | string | 创建时间                              |

# 编辑在线 doc 文档内容

| 用户诉求                          | 走哪条               | 命令                                       |
|-------------------------------|-------------------|------------------------------------------|
| 在文末新增一段 / 几句话                 | 追加               | `doc contents append`                    |
| 整篇替换（用户明确说「覆盖 / 重写 / 替换 / 清空重写」） | 覆盖               | `doc contents overwrite`                 |

## 追加文本到末尾

在 doc 文档末尾追加新文本，不影响已有内容。

### 命令

```bash
wecom-cli doc contents append --json '<JSON 参数>'
```

### 参数

| 字段 | 类型 | 必填 | 默认值 | 语义               |
|---|---|---|---|------------------|
| `docid` | string | 是 | — | doc文档 ID         |
| `content` | string | 是 | — | 要追加的文本内容，纯文本text |

## 全量覆盖doc文档内容

全量覆盖 doc 文档中的所有内容，原有内容将被完全替换。

### 命令

```bash
wecom-cli doc contents overwrite --json '<JSON 参数>'
```

### 参数

| 字段 | 类型 | 必填 | 默认值 | 语义 |
|---|---|---|---|---|
| `docid` | string | 是 | — | 在线文档 ID |
| `content_type` | string | 否 | `text` | 内容格式枚举：`text` 纯文本 / `markdown`；通常不传（默认 `text`），仅用户明确要 Markdown 或 `file_path` 为 `.md` 文件时传 `markdown` |
| `content` | string | 与 `file_path` 二选一 | — | 覆盖写入的完整文本 |
| `file_path` | string | 与 `content` 二选一 | — | 本地文件路径，支持通过文件路径覆盖 |

### 使用规则

- `content` 与 `file_path` **必须传且只传一个**：两个都传、或都不传，都会被拒。
- 清空文档不能传空值：`content` 若传 `null`、空字符串都会被拒；要清空请传 `" "`（一个空格）。
