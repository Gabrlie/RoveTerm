# RoveTerm · 架构

## 一次操作怎样完成

```text
ui/            Svelte 5 + xterm.js（WebView，只持有 SessionId / HostId / FsId）
  │ invoke（控制面）                  │ ipc::Channel（终端字节，数据面）
src-tauri/     应用外壳：按 profile 组装插件，将 Tauri 命令翻译为服务调用
  │
rove-kernel    Context：服务注册表 + 事件总线 + Disposer + Profile
  │
插件 crate     rove-session / rove-pty / rove-ssh / rove-fs / rove-vault / rove-journal …
```

以一次远程终端连接与输入为例：前端通过 `ui/src/lib/ipc.ts` 调用 `session_open_ssh` → `src-tauri/src/commands/session.rs` 校验参数并经 `SshConnector`（`rove-ssh`）按 `(主机, 端口, 用户)` 复用连接池、校验 host key 并打开 PTY channel → 交给 `SessionManager::attach`（`rove-session`）分配 `SessionId`、发出 Live 事件 `SessionOpened`（由 `rove-journal` 持久化）并启动输出合并泵与回放环形缓冲 → 经 `ipc::Channel` 流式推给 `TermView`；用户输入经 `session_write` 回到 `SessionManager` 写入 `TerminalSession`。WebView 重载或移动标签页时不重建会话，由回放缓冲恢复画面。

Rust 核心 crate 均不依赖 Tauri 与 UI，可独立编译测试；`headless` profile（`rove` CLI）复用同一套插件。

## 改动归属

新行为优先挂到既有扩展点，不改内核语义；改动 `rove-kernel` 语义时同步更新本页。

| 想改变的行为 | 模块与入口 | 调用方 | 关键约束 |
| --- | --- | --- | --- |
| 新增终端来源（如 serial） | 实现 `TerminalSession`（`crates/rove-session`）并在插件中提供打开服务 | `SessionManager::attach` | 注册返回 `Disposer`，产出标准 `OpenedTerminal` |
| 新增文件来源 | 实现 `FileSystem`（`crates/rove-fs`）并放入 `FsSessions` | 传输队列、SFTP 面板、ACP/MCP 文件工具 | 复用统一路径/大小校验与冲突语义 |
| 新增 UI 可调用命令 | `src-tauri/src/commands/`（[指南](../engineering/cookbook/adding-a-tauri-command.md)） | `ui/src/lib/ipc.ts` | 只做入口参数校验与服务调用，业务逻辑放 crate |
| 新增快捷键或菜单项 | `ui/src/lib/actions.ts`（[ui](../subsystems/ui.md)） | 键盘监听、命令面板、macOS 原生菜单 | 不在组件内私自绑定全局快捷键 |
| 新增持久事实 | 定义 Journal 事件写入 `JournalStore`（`crates/rove-journal`） | 会话恢复、AI 审计、同步 | 不写明文凭据；用户删除对话遵守擦除契约 |
| 观察进行中的状态 | 发出 Live 事件或 Tauri 事件（如 `ai-update`、`transfer-update`） | 对应前端 store | 通道有界或可合并，不阻塞核心 I/O |
| 限制或审计能力 | 在 `exec/pre`、`fs/pre`、`tool/pre` 注册 waterfall 拦截器 | 能力执行链 | 放行须调用 `next`，不调用即短路拒绝 |
| 新增凭据缓存后端 | 实现 `KeyCache`（`crates/rove-vault`）并在 profile 中替换 | `Vault` 解锁 | 生产环境无内存/明文后备 |
| 新增插件 | 实现 `Plugin` 并在 `src-tauri/profiles/*.toml` 启用（[指南](../engineering/cookbook/adding-a-plugin.md)） | `src-tauri/src/profile.rs` | 编译期静态链接（[决策 0004](../decisions/0004-static-plugin-kernel.md)）；配置错误启动即失败 |
| 持续多主机运维任务 | `crates/rove-ops` + `src-tauri/src/ops_runtime.rs` | 运维总管与定时任务 | 先落本机加密审计再派发；执行仍走主机 `Policy` |

## 依赖与数据

按用户功能组织实现：界面传递操作意图，业务规则决定结果，外部实现负责读写。优先沿用现有实现路径；新增抽象应解决已经出现的重复、明确的职责冲突或实际存在的实现差异。单一实现、单一调用且无独立职责的代码保持直接调用，不为未来可能出现的需求预建扩展层。

- **依赖方向**：严格自上而下 `src-tauri` → 插件 crate → `rove-kernel`；插件 crate 之间只依赖对方的 Definition（trait 与公共类型），不依赖内部实现。
- **Profile 与配置合并**：内置 `desktop` / `mobile` / `headless` 三种 profile；配置按「内置 `src-tauri/profiles/*.toml` → 用户 `roveterm.toml` → 运行时层」深度合并，各插件在 `apply` 时校验自己的配置段，错误立即失败。移动端由 `src-tauri/src/keepalive.rs` 经 `tauri-plugin-rove-mobile` 驱动 Android 前台保活与 iOS 后台任务，桥接宿主网络监听到 `TailnetService`，并省略本地 ACP 与外部 MCP 桥接（构建配置见[跨平台构建](../engineering/build.md#android)）。
- **核心能力 seam**（由 Definition / Provider / Consumer 三角色组成）：
  - `TerminalSession`（`rove-session` ← `rove-pty`、`rove-ssh` → `SessionManager`、AI 终端工具）
  - `FileSystem`（`rove-fs` ← `LocalFs`、`SftpFs` → `TransferQueue`、SFTP 面板、ACP/MCP）
  - `KeyCache`（`rove-vault` ← 系统钥匙串、Android Keystore、iOS Keychain → `Vault`）
  - `JournalStore`（`rove-journal` ← SQLite → `SessionManager`、会话恢复、审计）
  - `SyncBackend`（`rove-sync` ← 本地目录、WebDAV、S3、Gist → 同步引擎）
  - `Policy`（`rove-ai` ← 规则策略、模型/Jev 审阅 → 拦截器与审批链）
  - `TailnetService`（`rove-tailscale` ← 内置 `tailscale-rs` → 设备窗口、SSH 尾网路由）
  - `TaskStore`（`rove-ops` ← 本机 Journal 任务事件 → `OpsSupervisor`、运维总管）
- **核心 crate 清单**：`rove-kernel`、`rove-session`、`rove-pty`、`rove-ssh`、`rove-fs`、`rove-vault`、`rove-journal`、`rove-sync`、`rove-http`、`rove-ai`、`rove-tailscale`、`rove-ops`；各模块契约见[子系统目录](../subsystems/README.md)。
- **跨边界与安全不变量**：跨边界 ID 使用 newtype（`SessionId`、`HostId` 等）；错误用 `thiserror` 类型化枚举，库 crate 不对外部输入 `unwrap`；凭据仅密文存库，AI 活动全量记入 Journal（除用户主动删除），外部 Agent 权限选项不参与本地决策。详见[安全模型](security.md)。

## 导航

| 要查什么 | 入口 |
| --- | --- |
| 资产、信任边界、密钥层级、AI 与更新安全约束 | [安全模型](security.md) |
| `seam`、`Plugin`、`Disposer`、事件分类、主机上下文等术语 | [术语表](glossary.md) |
