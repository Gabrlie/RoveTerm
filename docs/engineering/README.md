# RoveTerm · 工程入口

## 本地工作

- **前置环境**：Rust stable（见 [rust-toolchain.toml](../../rust-toolchain.toml)）、Node.js 24+ 与 pnpm；Linux 桌面另需 `webkit2gtk-4.1`、`libsoup-3.0`、`javascriptcoregtk-4.1` 开发包与 Secret Service。首次运行步骤见仓库根目录 [README.md](../../README.md#桌面开发模式)。
- **默认分支与日常工作**：`main` 为集成基线，独立需求或修复按 [Git 约定](git.md) 切工作分支。本地联调 SSH 可启动内置测试服务器：`cargo run -p devsshd -- --addr 127.0.0.1:2222`（账号 `demo` / 密码 `demo`）。
- **数据目录隔离**：开发构建默认使用独立 `.dev` 数据目录（Linux `~/.local/share/dev.roveterm.app.dev`，macOS `~/Library/Application Support/dev.roveterm.app.dev`）和独立钥匙串服务名 `dev.roveterm.app.dev`，不与正式版冲突；可通过 `ROVETERM_DATA_DIR` 指定隔离目录。无系统钥匙串的开发/无头环境可设 `ROVETERM_DEV_MEMORY_KEYCACHE=1`（release 构建忽略）。用户配置文件位于应用配置目录的 `roveterm.toml`。
- **TODO 标记**：按紧迫程度使用 `FIXME`（缺陷需尽快修复）、`TODO`（计划内工作）、`XXX`（脆弱实现待复查）。

## 导航

| 要做的事 | 查阅 |
| --- | --- |
| 判断静态检查与免测边界、选择最短验证路径 | [验证取舍](testing.md) |
| 分支命名、开工拆项、Conventional Commits 与交付 | [Git](git.md) |
| 判断下个版本、准备发布、预发布与热修复 | [版本约定](versioning.md) |
| 写文档、移动页面、处理篇幅提醒 | [文档维护](documentation.md) |
| 跨平台打包、Android/iOS 构建与云端/手动发版操作 | [构建与发版](build.md) |
| 并发关闭、密钥处理与 IPC 命令评审红线 | [防御性规则](defensive-patterns.md) |
| 新增插件、新增 Tauri 命令的分步指南 | [实施指南](cookbook/README.md) |
