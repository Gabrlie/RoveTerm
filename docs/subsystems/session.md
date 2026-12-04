# session

`rove-session` 定义 `TerminalSession` seam，并提供 `SessionManager`：分配 `SessionId`、合并输出、维护回放缓冲。

## TerminalSession

```rust
#[async_trait]
pub trait TerminalSession: Send + Sync {
    async fn write(&self, data: &[u8]) -> Result<(), SessionError>;
    async fn resize(&self, size: TermSize) -> Result<(), SessionError>;
    async fn close(&self) -> Result<(), SessionError>;   // 幂等
}
```

输出不经过这个 trait：Provider 通过 `OpenedTerminal::output`（`mpsc::Receiver<TerminalOutput>`）交付 `Data(Bytes)` 和最终的 `Exit(ExitStatus)`。

## 值类型

| 类型 | 说明 |
|---|---|
| `SessionId` | UUIDv7 newtype；`FromStr` 用于校验 IPC 传入的字符串 |
| `TermSize` | `cols`、`rows` 都必须在 `1..=1000` 范围内，由 `TermSize::new` 校验 |
| `SessionInfo` | `SessionKind`（`Local { shell }` 或 `Ssh { host_id, address }`）加初始标题 |
| `ExitStatus` | 可选的退出码和信号名 |

## 进程与端口

`ProcessSnapshot` 含采集时间、进程总数、最多 300 条进程记录和套接字列表。进程按 CPU、常驻内存降序，再按 PID 升序排列。套接字优先显示监听条目，再按本地端口、协议和地址排列。`ports_note` 表示工具不可用或当前权限只能看到部分所有者。进程内存以字节计。`KillSignal` 接受 `term` 和 `kill`。

## SessionManager

| 方法 | 语义 |
|---|---|
| `attach(opened, sink) -> SessionId` | 登记会话、启动输出泵、发出 `SessionOpened` |
| `write` / `resize` | 转发给对应的 `TerminalSession`；未知 ID 返回 `NotFound` |
| `close(id)` | 从表中移除、发出 `SessionClosed`、断开 sink、调用 `TerminalSession::close` |
| `reattach(id, sink) -> (Bytes, Option<ExitStatus>)` | 原子地取回放快照并替换 sink |
| `snapshot(id) -> Bytes` | 只读取回放缓冲，sink 不变 |
| `list()` | 列出会话及其退出状态 |
| `close_all()` | 清空会话表并发出所有 `SessionClosed`，再关闭各终端 |

## 输出合并

输出泵收到第一块数据后开启一个 `coalesce_ms` 的时间窗口，窗口内到达的数据合并成一块；缓存达到 `max_chunk_bytes` 时提前转发。每块数据先写入回放缓冲，再交给 sink。

## Live 事件

| 事件 | 时机 |
|---|---|
| `SessionOpened { id, info }` | `attach` 完成登记后 |
| `SessionExited { id, status }` | 输出 channel 结束后；没有收到 `Exit` 时 `status` 为默认值 |
| `SessionClosed { id }` | 从会话表移除后立即发出，监听器此时可通过 `list()` 读取更新后的列表 |

[rove-journal](journal.md) 持久化 `SessionOpened` 和 `SessionExited`。
