---
'@wecom/cli': patch
'@wecom/cli-darwin-arm64': patch
'@wecom/cli-darwin-x64': patch
'@wecom/cli-linux-arm64': patch
'@wecom/cli-linux-x64': patch
'@wecom/cli-openharmony-arm64': patch
'@wecom/cli-win32-x64': patch
---

刷新失败时返回原因自身的错误并补充授权上下文

- token 失效（853004）后静默刷新失败：对外仍报原因自身的错误类型与错误码，只在 `message` 补充 `本地授权凭证已过期，自动刷新失败：<原因>`。
- 后台业务错误同样补前缀，其 `errcode` 与响应体仍原样透传；原始 853004 继续通过日志保留。
