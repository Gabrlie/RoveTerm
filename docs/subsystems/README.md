# 子系统参考

每个子系统一页，描述类型、语义和不变量。整体分层与数据流见 [架构](../architecture/README.md)。

## 导航

| 模块与范围 | 页面 |
| --- | --- |
| `rove-kernel`：`Context`、服务注册、事件总线、`Disposer`、`Plugin`、Profile | [kernel](kernel.md) |
| `rove-session`：`TerminalSession` seam、`SessionManager`、输出合并与回放 | [session](session.md) |
| `rove-pty`：本地 PTY 会话与桌面本机监控 | [pty](pty.md) |
| `rove-ssh`：SSH 认证、host key、连接池、`ssh_config`、SFTP、端口转发 | [ssh](ssh.md) |
| `rove-fs`：`FileSystem` seam、本地文件系统、传输队列与文本编辑快照 | [fs](fs.md) |
| 外部编辑与本地副本同步、冲突恢复 | [files](files.md) |
| `rove-vault`：主机与凭据存储、设备主密钥、解锁与同步记录 | [vault](vault.md) |
| `rove-journal`：持久事件日志与工作区快照 | [journal](journal.md) |
| `rove-sync`：端到端加密多设备同步、空间、分段、HLC 合并 | [sync](sync.md) |
| `rove-ai`：内置助手、ACP 智能体、风险分级、审批与审阅策略、联网搜索 | [ai](ai.md) |
| `rove-tailscale`：内置用户态尾网连接、节点快照与 SSH 尾网路由 | [tailscale](tailscale.md) |
| `rove-ops`：持久运维任务、主机授权范围、共享调度与恢复 | [ops](ops.md) |
| `ui/`：前端结构、编辑组、工作区面板、AI 面板、移动端适配、actions 表、i18n | [ui](ui.md) |
