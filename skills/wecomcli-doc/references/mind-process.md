# 思维导图（脑图）

负责企微在线思维导图（脑图）的新建、导入与导出。包括新建空白思维导图、根据 Markdown 层级创建思维导图、导入为新思维导图、导入并整图覆盖已有思维导图，以及读取思维导图并输出为 Markdown。

## 新建思维导图

新建空白思维导图，或根据 Markdown 标题层级直接创建带有层级结构的思维导图。

### 命令

```bash
wecom-cli doc create --json '<JSON 参数>'
```

### 参数

| 字段         | 类型     | 必填 | 默认值 | 语义                                        |
| ---------- | ------ | -- | --- | ----------------------------------------- |
| `doc_type` | string | 是  | —   | 固定传 `mind`（思维导图/脑图）                       |
| `doc_name` | string | 是  | —   | 思维导图名称                                    |
| `content`  | string | 否  | —   | 思维导图内容；使用 Markdown 标题层级表示节点层级。不传则创建空白思维导图 |

### 示例

新建空白思维导图：

```bash
wecom-cli doc create --json '{"doc_type":"mind","doc_name":"用例A2空白导图"}'
```

根据 Markdown 层级创建思维导图：

```bash
wecom-cli doc create --json '{"doc_type":"mind","doc_name":"用例B1季度规划","content":"# 2026 Q1 规划\n## 产品\n### 智能表增强\n### 导入提速\n## 技术\n### 链路治理\n## 运营"}'
```

Markdown 标题层级对应思维导图节点层级，例如：

```markdown
# 2026 Q1 规划
## 产品
### 智能表增强
### 导入提速
## 技术
### 链路治理
## 运营
```

### 返回

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `docid` | string | 思维导图 ID |
| `url` | string | 思维导图访问链接 |
| `doc_name` | string | 思维导图名称 |

### 使用规则

* **`doc_type` 固定为 `mind`**：新建思维导图时固定传 `mind`。
* **`doc_name` 必传**：用户未直接给名称时，从其表述中提炼；确实无法提炼时再询问用户。
* **必须返回在线入口**：创建成功后，把返回的 `url` 作为思维导图入口附在最终回复里，禁止只告知「已创建」。

---

## 导入思维导图

将 XMind 文件导入为企微在线思维导图；也支持通过 `overwrite_doc_id` 将导入内容整图覆盖到已有思维导图。

### 两类典型用途

1. 导入建档：不传 `overwrite_doc_id`，把 XMind 文件导入为新的思维导图。
2. 覆盖已有思维导图：传 `overwrite_doc_id`，用本次导入内容整图覆盖目标思维导图。

### 命令

```bash
wecom-cli doc import --json '<JSON 参数>'
```

### 参数

| 字段                 | 类型     | 必填 | 默认值 | 语义                                            |
| ------------------ | ------ | -- | --- | --------------------------------------------- |
| `doc_type`  | string | 是 | `mind` | 固定为 `mind` |
| `file_name` | string | 是 | — | 导入文件名（含后缀），用于业务判断文件类型 |
| `file_path` | string | 与 `media_id` 二选一 | — | 导入文件的本地绝对路径 |
| `media_id` | string | 与 `file_path` 二选一 | — | 已上传素材的 media_id |
| `overwrite_doc_id` | string | 否 | — | 要覆盖的思维导图 docid；传入时用本次导入内容整图覆盖目标思维导图，不传则新建思维导图 |                                   |

### 使用规则

* **导入新思维导图**：不传 `overwrite_doc_id`。
* **覆盖已有思维导图**：传 `overwrite_doc_id`，本次导入内容会完全替换目标思维导图的原有内容。
* **覆盖导入是整图覆盖**：不表示局部编辑、节点追加或局部合并。
* **覆盖语义裁定**：仅当用户明确要求「覆盖 / 重写 / 替换 / 整个换成」时才传 `overwrite_doc_id`；用户仅表达「写入 / 补充 / 加进去」等需求时，不得直接按整图覆盖处理。
* **任务状态判断**：仅 `task_status == succ` 表示导入成功；`processing` 表示任务仍在处理中，不得向用户宣告导入完成；`fail` 表示导入失败。
* **必须返回在线入口**：`task_status == succ` 后，把返回的 `url` 作为思维导图入口附在最终回复里，禁止只告知「已导入」。

### 返回

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `task_status` | string | 任务状态：`succ` / `fail` / `processing` |
| `docid` | string | 导入成功后的文档 ID |
| `url` | string | 导入成功后的文档 URL |

---

## 读取思维导图

读取企微在线思维导图内容，并返回 Markdown。

### 命令

```bash
wecom-cli doc contents get --json '<JSON 参数>'
```

### 参数

| 字段 | 类型 | 必填 | 默认值 | 语义 |
| --- | --- | --- | --- | --- |
| `docid` | string | 是 | — | 思维导图 docid |
| `sub_id` | string | 否 | - | 指定要读取的画布 ID；不传时默认读取第一个画布 |

### 返回

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `content` | string | 思维导图 Markdown 内容 |
| `url` | string | 思维导图访问链接 |
| `creator_userid` | string | 创建者 userid |
| `creator_name` | string | 创建者名称 |
| `create_time` | string | 创建时间 |

### 使用规则

* **默认读取第一个画布**：不传 `sub_id` 时，返回思维导图第一个画布的内容。
* **读取指定画布**：先调用 `wecom-cli doc minds get` 获取 `tabs[].sub_id`，再将目标画布的 `sub_id` 传入 `wecom-cli doc contents get`。
* **Markdown 层级对应脑图层级**：返回 `content` 中的 Markdown 标题层级对应思维导图节点层级。

---

## 获取思维导图画布信息

获取思维导图的画布信息，用于定位不同画布。

### 命令

```bash
wecom-cli doc minds get --json '<JSON 参数>'
```

### 参数

| 字段 | 类型 | 必填 | 默认值 | 语义 |
| --- | --- | --- | --- | --- |
| `docid` | string | 是 | — | 思维导图 docid |

### 返回

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `url` | string | 思维导图访问链接 |
| `name` | string | 思维导图名称 |
| `tabs` | array | 画布列表 |
| `tabs[].sub_id` | string | 画布 ID |
| `tabs[].name` | string | 画布名称 |
| `tabs[].type` | string | 画布类型；思维导图为 `mind` |
| `version` | int | 文档版本号 |
