# @wecom/cli-openharmony-arm64

## 1.3.5

### Patch Changes

- 01a4ec9: 新增鸿蒙 PC（OpenHarmony arm64）平台支持
  - `bin/wecom.js` 平台映射新增 `openharmony-arm64`，指向新平台包。
  - 新增 `packages/openharmony-arm64`（`os: ["openharmony"]`，`cpu: ["arm64"]`）。
  - OpenHarmony 终端 app 的 seccomp 屏蔽 `openat2`（命中即 SIGSYS），wecom-fs 在 ohos 上改用逐组件 `openat` 的句柄相对实现，不再发起 `openat2`。
  - OHOS 不把 `/tmp` 作为稳定 root（可写性随应用沙箱/系统版本而异），且沙箱 roots 不读取环境变量；`pinned_temp_dir` 在 OHOS 下返回 `None`（workspace 只保留 cwd）；`doctor` 会显式报告并改用 cwd 做大文件往返。
  - 新增 `wecom-cli doctor`：环境自检命令（原 `selfcheck` 更名），用于检测当前环境是否满足 wecom-cli 正常运行；新增 keyring 可用性检查。
