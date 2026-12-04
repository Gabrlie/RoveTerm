# rove-ssh

SSH Provider：认证、host key 校验，打开 PTY shell channel，`FileSystem` seam 的 SFTP 实现，以及端口转发。参考见 [docs/subsystems/ssh.md](../../docs/subsystems/ssh.md)。

## 契约

- `exec_controlled` 接受命令级取消令牌与超时，等待服务器退出回报，保留同一连接上的其他 channel。

- `SshConnector::connect` 依次完成：TCP 连接（受 `connect_timeout_secs` 限制）→ host key 校验 → 认证。host key 等待用户确认的时间不计入连接超时。
- host key 由 `HostKeyVerifier` 决定是否接受。默认的 `VaultVerifier`：已记录且一致的密钥直接通过；已记录但不一致的密钥直接拒绝，不询问用户；未知密钥发出 `HostKeyPrompt` Live 事件等待用户回答，用户选择信任后写入 vault。
- `SshConnector::open_terminal` 复用同一 `user@host:port`（主机名不区分大小写）的连接，每个终端是一个独立的 channel；并发打开同一目标时只建立一条连接。复用时忽略传入的 `AuthSpec`。
- `SshConnection::open_shell_with` 接受每个 channel 的 `ShellOptions`。已保存主机从校验过的配置构建选项，`open_shell` 使用 UTF-8 和默认登录流程。初始化时序见 [PTY shell](../../docs/subsystems/ssh.md#pty-shell)。
- 连接上最后一个终端关闭后，连接再空闲 `idle_disconnect_secs` 秒才断开；期间有新终端打开则取消断开。
- 复用的连接打开 channel 失败时，丢弃这条连接并重连一次。调用方可以用 `evict` 主动丢弃一条坏掉的共享连接。
- `live` 从不等待正在进行的连接（此时返回 `None`）；`open_live` 只在已有存活连接时打开 channel，不需要凭据；没有存活连接时返回 `None`。应用在解析凭据之前先调用它，因此在已连接的主机上分屏不会再次索取密码。
- `SshConnector::connect` 建立不进入连接池的独立连接；`live` 返回存活的共享连接，不会新建。
- `SshConnection::open_sftp` 打开 SFTP 会话 `SftpFs`（实现 `rove_fs::FileSystem`）。会话和终端一样持有 channel 租约；服务器不提供 `sftp` 子系统时返回 `SshError::Sftp`。
- `SftpFs::create_new_private` 独占创建暂存文件，创建时要求 `0600`，返回写入流前再次设置权限；权限设置失败则关闭并清理新文件，向调用方返回错误。
- `Forwards` 在共享连接上运行 local、remote、dynamic（SOCKS5）转发；运行中的转发持有 channel 租约，连接关闭时状态变为 `failed`。状态变化通过 Live 事件 `ForwardStatus` 广播。
- `AuthSpec` 中的秘密材料在 drop 时清零。密码认证失败后，会用同一个密码尝试 keyboard-interactive。
- `AuthSpec::resolve` 根据主机的认证方式、已存凭据和用户输入的密码或 passphrase 确定凭据；需要先向用户索取密码时返回 `CredentialsRequired`，私钥已加密而缺少正确 passphrase 时连接返回 `PassphraseRequired`。
- `Agent` 方式在 agent 之后回退到 `~/.ssh` 下的默认密钥文件，与 OpenSSH 一致。

- 连接池按 `user@host:port` 加 `SshTarget::route` 区分；路线标识由跳板链上每一跳实际的地址组成（`route_key`），修改跳板机配置后不会复用旧连接。
- `SshConnector::shared_via` 按 `Via` 建立传输：直连、HTTP / SOCKS5 代理（无认证），或经跳板连接的 `direct-tcpip` channel；跳板连接在派生连接存在期间保持打开。
- `Via::Custom` 允许应用提供异步读写流，用同一流程完成 SSH 握手、认证和 host key 校验。尾网路由的连接池标识为 `tailscale`。
- 连接时可传入 `Progress` 回调，按顺序收到 `ConnectStep`（连接、握手、host key、逐个凭据的尝试与拒绝、认证成功）。
- `SshConnection::exec` 运行命令并收集有上限的输出；`generate_key`、`describe_key`、`authorize_command` 用于密钥库与公钥安装；`sample_server` 采样 Linux 服务器状态（只读）；`hop_latency` 测量经跳板机时每一段的延迟。`probe_os` 读取 os-release（或 uname）识别服务器系统。
- `parse_quick_connect` 解析快速连接字符串；`parse_ssh_config` 解析 OpenSSH 客户端配置；`import_ssh_config` 把配置中的主机写入 vault，跳过用户名、主机名、端口都相同的已有主机。

- `sample_processes` 和 `kill_process` 通过已有连接查询远端进程与端口、发送进程信号。远端工具和权限见 [进程与端口检查](../../docs/subsystems/ssh.md#进程与端口检查)。

## 配置（`[plugin.ssh]`）

| 键 | 默认值 | 范围 | 含义 |
|---|---|---|---|
| `connect_timeout_secs` | 15 | 1–120 | TCP 连接超时 |
| `keepalive_secs` | 30 | 5–600 | keepalive 间隔 |
| `keepalive_max` | 3 | 1–10 | 连续多少次无应答后视为断开 |
| `hostkey_prompt_secs` | 120 | 10–600 | 等待用户确认 host key 的时间 |
| `idle_disconnect_secs` | 60 | 0–3600 | 最后一个终端关闭后连接保留的时间 |

## 局限

- 暂不支持 OpenSSH 证书认证、GSSAPI。
- 私钥支持 OpenSSH 和 PEM 格式，暂不支持 PuTTY 的 `.ppk` 格式。
- 动态转发只支持 SOCKS5 的无认证 `CONNECT`，不支持 SOCKS4、UDP 和 BIND；连接断开后转发不会自动重连。
- ssh_config 解析忽略 `Match` 块和 `Include` 指令；`ProxyJump` 会被解析出来，但还没有接入连接流程。
- `SshConnector::set_timing` 运行时修改之后新建连接的连接超时与保活（越界值被限制到合法范围），`timing` 读回当前值。
