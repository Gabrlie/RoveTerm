# Changelog / 更新日志

本文件以中英双语记录 RoveTerm 的版本变更，版本号遵循 [SemVer 2.0](https://semver.org/) 规范。
This file documents notable changes to RoveTerm in both Simplified Chinese and English, following [SemVer 2.0](https://semver.org/).

## [Unreleased]

## [0.3.3] - 2026-12-28

### 中文更新日志

- **AI 智能体运行中步间引导（Steer）与排队消息（Queue）**：新增双队列输入机制与可配置的「运行中默认发送方式」（默认排队，可在「设置 → AI」或输入框胶囊处切换为默认引导；按 `Ctrl/⌘+Enter` 临时使用另一种方式）。内置助手在流式输出与安全步间即时响应引导，跳过批次内未启动工具并保持 `tool_call`/`tool_result` 成对，绝不强杀已执行中的远端操作；外部 ACP 智能体支持回合后队列并在引导时先取消当前回合再立即续发；输入卡片上方提供待发队列条（提升为引导、放回编辑、移除、空闲立即发送与 `Esc` 撤回编辑），硬停止仅中止当前回合而保留待发队列，所有注入消息完整写入审计日志。
- **AI 智能体跨会话操作历史检索与独立记忆**：修复长对话恢复时忽略 `ai/compacted` 压缩摘要的问题；新增基于审计日志的按主机只读历史检索工具（`recent_history`）与系统提示词最近会话索引（自动跳过已删除对话并遮蔽敏感读取正文）；凭据库升级至 schema v12 新增与手工「主机备注」解耦的 `agent_memory`（支持主机/本机/全局作用域、随主机删除级联清理、内置密钥与密码模式拦截），配套 `read_memory`/`save_memory` 工具与 AI 面板「AI 记忆」查看/编辑/清空弹窗。
- **SFTP 文件夹传输稳定性修复、流式压缩传输与可选 SHA-256 校验**：重做 SFTP 底层读通道以消除小文件并发越界读风暴与目录句柄泄漏，传输队列新增扫描/传输/校验/解压阶段状态、4 路目录并发扫描与防环保护、目录内 4 路并发文件拷贝及独立 SFTP 传输通道，彻底解决文件夹下载卡在 `0 B / 0 B` 与阻塞文件浏览的问题；新增双向 `.tar.gz` 流式压缩传输（零远端额外磁盘占用、内置 tar-slip 与软链接逃逸防护、无 `tar` 自动回退普通 SFTP）及可选 SHA-256 自动校验（均在「设置 → 文件」中默认关闭）。
- **文件目录删除竞态修复与可选 SSH 快速删除**：为文件浏览器删除确认增加防重入锁与进行中状态，优化目录内有界并发递归删除并对并发 `NotFound` 幂等，消除重复点击导致的目录删除无响应与报错；新增基于共享 SSH 连接的 `rm -rf` 快速删除选项（严格校验绝对路径并拒绝对 `/` 与 `..` 的操作，远端禁 `exec` 时自动回退 SFTP），在删除含目录项的确认框及「设置 → 文件」中按需开启。
- **OpenWrt / Kwrt 服务器状态、进程与端口监控适配**：状态与进程采集兼容缺少 `nproc`/`hostname`/`tail +N` 与 GNU `sort` 参数的 BusyBox 环境，保留挂载于根目录的 `overlay` 存储，支持 `df -k` 折行合并、`MemAvailable` 估算、带空格 `STAT` 状态列、`netstat -tunl` 监听端口回退及 `/etc/openwrt_release` 识别与 Kwrt 图标映射。
- **端口转发说明重构、快捷复制与浏览器打开，及发布流水线完整性校验**：以场景导向重构 `-L`/`-R`/`-D` 转发类型与字段说明文案消除方向歧义；为运行中的转发规则新增一键复制地址（含动态转发 `socks5://` 与远程转发实际端口）及本地转发浏览器快捷打开；发布流水线在上传前逐平台校验构建成功与签名产物完整性。

### English Changelog

- **AI Agent Mid-Turn Steering & Queued Follow-Up Messages**: Added a dual-queue prompt inbox with a configurable default busy submit mode (**Queue** by default, switchable to **Steer** in **Settings → AI** or the composer pill, with `Ctrl/⌘+Enter` triggering the alternate mode). The built-in assistant reacts to steering during streaming or at safe step boundaries—skipping remaining unstarted tools in a batch while keeping `tool_call`/`tool_result` paired and never killing in-flight remote mutations—and drains queued follow-ups in FIFO order after `end_turn`. External ACP agents support post-turn queues and degrade steering to `session/cancel` followed immediately by the steering prompt. Added a composer queue bar (promote to steer, edit back to draft, remove, send when idle, `Esc` recall), preserved queued prompts on hard stop, and logged all injected prompts to the audit journal.
- **Cross-Session AI Operation History & Dedicated Agent Memory**: Fixed resumed long-conversation transcripts dropping `ai/compacted` summaries; added read-only per-host `recent_history` journal search and a compact recent-session index in the system prompt (skipping deleted sessions and redacting protected secret-read entries); upgraded the vault to schema v12 with an `agent_memory` store separate from manual host notes (host/local/global scopes, cascade delete with hosts, built-in secret-pattern blocking), paired with `read_memory`/`save_memory` tools and an **AI Memory** viewer/editor dialog in the AI panel.
- **SFTP Folder Download Fix, Streaming `.tar.gz` Transfer & Optional SHA-256 Verification**: Reworked `SftpFs` on `RawSftpSession` to eliminate small-file concurrent EOF read storms and directory-handle leaks, added `TransferPhase` (`scanning`/`transferring`/`verifying`/`extracting`), bounded 4-way concurrent directory scanning with symlink cycle protection, 4-way per-folder file concurrency, and dedicated transfer SFTP channels so folder downloads no longer stall at `0 B / 0 B` or block browsing. Added opt-in streaming `.tar.gz` folder upload/download (zero extra remote disk space, strict tar-slip and escaping-symlink guards, automatic SFTP fallback when `tar`/exec is unavailable) and opt-in automatic SHA-256 verification in **Settings → Files**.
- **Directory Delete Race Fix & Optional SSH Fast Delete**: Added re-entrancy locking and in-progress state to file delete confirmation dialogs, bounded concurrent recursive deletion with idempotent `NotFound` handling, and an opt-in SSH `rm -rf` fast-delete path (validating absolute paths, blocking `/` and `..`, and falling back to SFTP when remote exec is disabled) available in directory delete dialogs and **Settings → Files**.
- **OpenWrt / Kwrt Server Status, Process & Port Monitoring**: Adapted remote monitoring and process collection for BusyBox environments lacking `nproc`, `hostname`, `tail +N`, or GNU `sort` flags, preserving root-mounted `overlay` storage, merging wrapped `df -k` lines, estimating `MemAvailable`, parsing spaced `STAT` columns, falling back to `netstat -tunl` for listening sockets, and recognizing `/etc/openwrt_release` and Kwrt OS icons.
- **Clearer Port-Forwarding Copy, One-Click Copy/Open & Release Completeness Gate**: Rewrote `-L`/`-R`/`-D` port-forwarding descriptions and field labels around real-world direction, added one-click endpoint copy (`socks5://` for dynamic and live remote ports) plus backend-validated browser open for running local forwards, and enforced per-platform artifact completeness checks before publishing releases.

## [0.3.2] - 2026-12-15

### 中文更新日志

- **三合一 AI 用量弹窗、内置模型上下文窗口与自动压缩加固**：将 AI 输入卡片的用量弹窗改版为「上下文 / Token 用量 / 会话统计」三合一视图，展示百分比、已用/最大上下文、三色分段条与系统提示词/工具定义/对话消息明细，累计总 Token、缓存命中率、未缓存输入、缓存读取与输出，以及轮数/步数、模型用时、工具调用用时、平均首字时间（TTFT）与输出速度（TPS）（ACP 智能体保留底部套餐额度），并修复非零小占比圆环显示为 `0%` 的问题；新增内置模型上下文窗口回退表（覆盖 DeepSeek、OpenAI、Anthropic、Gemini、Qwen、GLM、Kimi、MiniMax 等），并补全长对话恢复预压缩、单轮多步工具循环压缩（保持严格角色交替与工具配对）、按窗口比例裁剪及 HTTP 400/413 超限单次应急重试。
- **命令运行中实时条目与可展开详情**：为 AI 会话十类主机操作新增获准执行前的 `Executing` 实时事件与 `operation_id` 配对及中断兜底；命令、文件读写与编辑在执行期间立即显示为带动态状态的运行条目，可随时点击展开查看完整命令或差异，输入框上方状态行同步提示当前正在执行的操作。
- **AI 历史弹窗实时刷新**：在审计记录写入、重命名、删除及同步落盘时发出实时变更事件，并为历史查询支持 `seq` 增量游标；打开 AI 历史弹窗后，会话列表与当前对话/审计视图自动防抖实时刷新，同时保留已展开详情、改名输入与向上翻阅时的滚动位置。
- **同步重试失败提示与 AI 面板标题栏修复**：修复底部状态栏点击同步图标重试失败时静默吞错的问题，重试失败弹出明确错误提示、从失败恢复弹出成功提示，并在短时间内重复触发相同通知时于原卡片脉冲高亮并递增 `×N` 计数；修复窄面板下 AI 顶栏服务商名称与对话标题重叠的问题。
- **分层文档与协作工程规范重构**：按产品、架构、设计、工程、子系统与决策重构项目文档目录，精简本地 Git 钩子为 `commit-msg` 中文 Conventional Commits 校验，并调整 `0.x` 统一发版线版本脚本与 CI 流程。

### English Changelog

- **3-in-1 AI Usage Popover, Built-in Context Windows & Hardened Auto-Compaction**: Redesigned `UsageMeter` into a unified **Context / Token Usage / Session Stats** popover showing percentage, used/max tokens, a 3-color segmented bar with System Prompt / Tool Definitions / Messages breakdown, cumulative token totals (cache hit rate, uncached input, cache read, output), and turns/steps, model time, tool time, average TTFT, and output TPS (keeping ACP plan limits for Codex/Claude Code), while fixing the progress ring appearing empty on small non-zero percentages; added a built-in model context window fallback table (DeepSeek, OpenAI, Anthropic, Gemini, Qwen, GLM, Kimi, MiniMax, etc.) and hardened auto-compaction with resumed-session estimation, intra-turn tool-loop compaction preserving strict role alternation and tool pairing, window-scaled history trimming, and single reactive retry on HTTP 400/413 context overflow.
- **Live Running Command Rows & Inspectable Details**: Added `AiEvent::Executing` paired via `operation_id` (with drop-based interruption safety) across all host operations so commands, edits, and file actions appear immediately while running, can be expanded mid-flight to inspect full commands or diffs, and surface the active operation in the status bar above the composer.
- **Real-Time AI History Updates**: Emits live `ai-audit-changed` notifications on journal persistence, rename, delete, and sync with `seq`-based incremental `ai_records` queries; `AuditDialog` refreshes session lists and appends records live with debouncing while preserving selection, expanded details, inline rename, and scroll position.
- **Sync Retry Feedback & AI Header Overlap Fix**: Fixed clicking the status bar sync button silently swallowing retry failures, adding explicit error/recovery toasts plus visual pulse and `×N` repeat count on duplicate active notifications; fixed the provider selector overlapping the conversation title in narrow AI panels.
- **Layered Documentation & Streamlined Git/Release Workflow**: Reorganized documentation into layered product/architecture/design/engineering/subsystem/decision directories, simplified local Git hooks to `commit-msg` validation, and aligned release scripts and CI with the unified `0.x` release line.

## [0.3.1] - 2026-12-07

### 中文更新日志

- **实时进程与端口监控面板**：右侧状态面板新增「概览 / 进程 / 端口」分段视图，覆盖远端 SSH 与桌面本机终端并按可见标签页按需轮询；支持实时进程排行、按名称/命令行/PID/占用端口搜索、排序、暂停与刷新、展开查看完整命令行/元信息/关联套接字、受确认弹窗保护的 `SIGTERM` / `SIGKILL` 进程终止，以及按监听/已建立筛选与一键定位对应进程的端口视图。
- **主机连接级 Shell 启动、编码与 `tmux` 选项，及主机分组修复**：主机编辑器新增「终端与 Shell」设置（随凭据库加密同步），支持登录后启动命令、自定义环境变量、多字符编码流式双向转码（UTF-8 / GB18030 / GBK / Big5 / Shift_JIS / EUC-KR / ISO-8859-1 / Windows-1252）与自动附加/创建 `tmux` 会话；修复桌面主页与移动端主机页已分组主机未归类展示的问题并提供既有分组快捷选择。
- **自动模式 AI 审阅器重构与 Shell 静态风险修复**：借鉴并适配 DeepSeek Harness（MIT）自动审阅策略、信源权限模型与严格 JSON 风险裁决协议，在审批卡片与审计记录中展示真实拒绝/失败原因并移除非校准模型审阅器的虚假「置信度 100%」提示（置信度阈值仅对 Jev 生效）；修复 `for`/`while`/`until` 循环、Bash 虚拟套接字（`/dev/tcp/*`、`/dev/udp/*`）及 `getfacl`/`lsattr`/`getfattr`/`findmnt`/`mountpoint` 与 `zpool`/`zfs`/`sysctl`/`resolvectl` 只读子命令误报，并修正 AI 工具输出块左缩进对齐。
- **双模式联网搜索（默认 `auto`，内置 DeepSeek 官方搜索接口）**：支持服务商原生联网搜索（OpenAI Responses `web_search`、Anthropic `web_search_20250305`、OpenAI Chat `web_search_options` 含 400 自动回退）与外部搜索工具 `web_search`（DeepSeek 官方搜索接口、Tavily、Brave、Exa、博查与自建 SearXNG）；默认 `auto` 模式自动优先外部搜索并支持复用已保存的官方 DeepSeek Provider Key，全量记录 `ai/web_search` 审计日志。
- **运维总管单子代理即时唤醒、补充任务即时续跑与可点击卡片**：任一子代理进入终态后立即唤醒总管决定继续派发、追加补充要求或调用 `wait_for_subtasks` 保持静默等待其余主机；修复向已完成子代理发补充要求（`task_input`）被慢主机阻塞在排队状态的问题，并在总管时间线为补充要求展示带「补充」标识的可点击卡片。
- **更新通道切换稳健性修复与云端多平台构建流水线**：为更新检查增加请求代次防护，避免切换更新通道时旧通道的在途检查结果覆盖新通道状态，同时跳过重复点击当前通道与保存失败后的误检查并扩大 GitHub Releases 拉取窗口；新增轻量级静态检查 CI 与覆盖 macOS、Windows、Linux 和 Android 的 6 平台自动化签名构建流水线。

### English Changelog

- **Live Process & Port Inspector in Status Panel**: Added **Overview / Processes / Ports** segmented views to `StatusPanel` with lazy visible-tab polling across remote SSH hosts and local desktop terminals, featuring live process ranking, search (including bound ports), sorting, pause/refresh controls, expandable details/sockets, confirmation-guarded `SIGTERM`/`SIGKILL` signals, and a filterable port inspector with jump-to-process navigation.
- **Per-Host Shell Startup, Encoding & `tmux` Options + Host Grouping Fix**: Added per-host **Terminal & Shell** settings in the host editor (synced via encrypted vault) supporting startup commands, custom environment variables, streaming legacy encoding transcoding (UTF-8 / GB18030 / GBK / Big5 / Shift_JIS / EUC-KR / ISO-8859-1 / Windows-1252), and automatic `tmux` attach/create; fixed grouped hosts on Desktop Home and Mobile Hosts pages and added a quick-select group combobox.
- **Overhauled Auto-Mode AI Reviewer & Static Shell Risk Fixes**: Adapted DeepSeek Harness's (MIT) auto-review authorization policy, source-role authority model, and strict JSON risk/decision protocol, surfacing real decline/failure reasons while eliminating bogus "100% confidence" prompts on non-calibrated model reviewers (confidence threshold now applies only to Jev); fixed false positives for `for`/`while`/`until` loops, Bash virtual sockets (`/dev/tcp/*`, `/dev/udp/*`), and read-only commands (`getfacl`, `lsattr`, `getfattr`, `findmnt`, `mountpoint`, and read-only `zpool`/`zfs`/`sysctl`/`resolvectl`), and aligned AI tool output blocks flush with command rows.
- **Dual-Mode Web Search (Default `auto`, Including DeepSeek Official Search API)**: Added unified web search combining provider-native search (OpenAI Responses `web_search`, Anthropic `web_search_20250305`, and OpenAI Chat `web_search_options` with sticky 400 fallback) and external `web_search` tool providers (DeepSeek Official Search API, Tavily, Brave, Exa, Bocha, and self-hosted SearXNG), with `auto` mode reusing a saved official DeepSeek provider key and recording `ai/web_search` journal entries.
- **Reactive Per-Subtask Fleet Lead Wakeup, Immediate Follow-Up Dispatch & Clickable Cards**: Wakes the Fleet Lead immediately as each individual sub-agent settles so it can dispatch follow-ups/new tasks right away or wait silently via `wait_for_subtasks`, fixed follow-up instructions (`task_input`) getting stuck queued behind slower siblings, and added clickable "Follow-up" dispatch cards to the Lead timeline.
- **Update Channel-Switch Race Fix & Cloud Multi-Platform Build Pipeline**: Added monotonic check sequencing to prevent stale in-flight update checks from overwriting results after switching channels, guarded no-op and failed channel saves, expanded GitHub Releases pagination to 30, and added lightweight CI plus a 6-platform signed cloud release workflow (macOS, Windows, Linux, Android).

## [0.3.1-beta.2] - 2026-12-05

### 中文更新日志

- **自动模式 AI 审阅器重构与 Shell 静态风险修复**：借鉴并适配 DeepSeek Harness（MIT）自动审阅策略、信源权限模型与严格 JSON 风险裁决协议，在审批卡片与审计记录中直接呈现真实拒绝/失败原因并移除非校准模型审阅器的虚假「置信度 100%」提示（置信度阈值设置仅对 Jev 生效）；修复 `for`/`while`/`until` 循环结构、Bash 虚拟套接字（`/dev/tcp/*`、`/dev/udp/*`）及 `getfacl`/`lsattr`/`getfattr`/`findmnt`/`mountpoint` 与 `zpool`/`zfs`/`sysctl`/`resolvectl` 只读子命令误报，并修正 AI 工具输出块左缩进使其与命令栏对齐。
- **双模式联网搜索（默认 `auto`，支持 DeepSeek 官方搜索接口）**：新增统一联网搜索能力，支持服务商原生联网搜索（OpenAI Responses `web_search`、Anthropic `web_search_20250305`、OpenAI Chat `web_search_options` 含 400 自动回退）以及外部搜索工具 `web_search`（覆盖 DeepSeek 官方搜索接口、Tavily、Brave、Exa、博查与自建 SearXNG）；默认 `auto` 模式自动优先外部搜索并支持直接复用已保存的官方 DeepSeek Provider Key，所有搜索均以 `ai/web_search` 记入审计日志。
- **运维总管单子代理即时唤醒、补充任务即时续跑与可点击卡片**：任一子代理进入终态后立即唤醒运维总管，由总管决定立即派发后续任务、追加补充要求或调用 `wait_for_subtasks` 保持静默等待其余运行中子代理；修复向已完成子代理发送补充要求（`task_input`）被其他慢主机阻塞在排队状态的问题；总管时间线现为补充要求展示带「补充」标识的可点击卡片，保留历史派发快照且点击均可进入对应子代理视图。

### English Changelog

- **Overhauled Auto-Mode AI Reviewer & Static Shell Risk Fixes**: Adapted DeepSeek Harness's (MIT) auto-review authorization policy, source-role authority model, and strict JSON risk/decision protocol, surfacing real decline/failure reasons in approval cards and audit logs while eliminating bogus "100% confidence" prompts on non-calibrated model reviewers (confidence threshold now applies only to Jev). Fixed false positives for POSIX `for`/`while`/`until` loops, Bash virtual sockets (`/dev/tcp/*`, `/dev/udp/*`), and read-only commands (`getfacl`, `lsattr`, `getfattr`, `findmnt`, `mountpoint`, and read-only `zpool`/`zfs`/`sysctl`/`resolvectl` subcommands), and aligned AI tool output blocks flush with command rows.
- **Dual-Mode Web Search (Default `auto`, Including DeepSeek Official Search API)**: Added unified web search combining provider-native search (OpenAI Responses `web_search`, Anthropic `web_search_20250305`, and OpenAI Chat `web_search_options` with sticky 400 fallback) and external `web_search` tool providers (DeepSeek Official Search API, Tavily, Brave, Exa, Bocha, and self-hosted SearXNG). Default `auto` mode automatically prefers external search and can reuse a saved official DeepSeek provider API key, recording all searches in the journal as `ai/web_search`.
- **Reactive Per-Subtask Fleet Lead Wakeup, Immediate Follow-Up Dispatch & Clickable Cards**: Wakes the Fleet Lead immediately whenever an individual sub-agent settles so the Lead can dispatch dependent tasks/follow-ups right away or stay silent via `wait_for_subtasks` while remaining hosts finish. Fixed follow-up instructions (`task_input`) sent to already-completed sub-agents getting queued behind slower siblings, and added clickable "Follow-up" dispatch cards to the Lead timeline alongside preserved snapshot cards.

## [0.3.1-beta.1] - 2026-12-04

### 中文更新日志

- **实时进程与端口监控面板**：右侧状态面板新增「概览 / 进程 / 端口」分段视图，覆盖远端 SSH 与桌面本机终端，并按可见标签页按需轮询；支持实时进程排行、按名称/命令行/PID/占用端口搜索、排序、暂停与刷新、展开查看完整命令行/元信息/关联套接字，以及受确认弹窗保护的 `SIGTERM` / `SIGKILL` 进程终止；端口视图支持按监听/已建立筛选、权限与工具提示以及一键定位至对应进程。
- **主机连接级 Shell 启动、编码与 `tmux` 选项**：在主机编辑器中新增「终端与 Shell」设置（随凭据库持久化并支持多设备同步），可按主机配置登录后自动执行的启动命令、自定义环境变量、多字符编码流式双向转码（UTF-8 / GB18030 / GBK / Big5 / Shift_JIS / EUC-KR / ISO-8859-1 / Windows-1252）以及连接后自动附加或创建指定 `tmux` 会话/窗口。
- **首页与移动端主机分组显示修复及快捷选组**：修复已设置分组的主机在桌面主页与移动端主机页未按分组归类展示的问题，保持未分组区域与自定义分组折叠/排序一致，并在主机编辑器提供既有分组快捷下拉选择。
- **GitHub Actions 云端自动构建与草稿发布**：新增轻量级静态检查工作流与覆盖 macOS（Universal / ARM64 / x64）、Windows（x64 / ARM64）、Linux（x64 / ARM64）及 Android（ARM64）的 6 平台自动化签名打包与草稿发布流水线。

### English Changelog

- **Live Process & Port Inspector in Status Panel**: Added **Overview / Processes / Ports** segmented views to `StatusPanel` with lazy visible-tab polling across both remote SSH hosts and local desktop terminals. Includes live process ranking, search (including bound ports), sorting, pause/refresh controls, expandable command/metadata/socket details, confirmation-guarded `SIGTERM`/`SIGKILL` signals, and a socket/port inspector with state filtering, permission/tool notices, and jump-to-process navigation.
- **Per-Host Shell Startup, Encoding & `tmux` Options**: Added per-host **Terminal & Shell** settings in the host editor (persisted in the encrypted vault and synced across devices), supporting custom startup commands, custom environment variables, streaming legacy character encoding transcoding (UTF-8 / GB18030 / GBK / Big5 / Shift_JIS / EUC-KR / ISO-8859-1 / Windows-1252), and automatic `tmux` session/window attach or creation on connect.
- **Host Grouping Fix on Home & Mobile Pages + Group Quick-Select**: Fixed grouped hosts not rendering under their respective group sections on Desktop Home and Mobile Hosts pages, and added a quick-select combobox for existing groups in the host editor.
- **GitHub Actions Automated Cloud Build & Draft Release Pipeline**: Added a fast static-check CI workflow and a 6-platform signed release workflow covering macOS (Universal / ARM64 / x64), Windows (x64 / ARM64), Linux (x64 / ARM64), and Android (ARM64) with automatic Draft Release assembly.

## [0.3.0] - 2026-11-30

### 中文更新日志

- **Android 与 iOS 移动端完整适配**：新增 `tauri-plugin-rove-mobile` 原生桥接，提供 Android Keystore / iOS Keychain 主密钥托管、生物识别与屏幕锁保护切换、原生安全区域与软键盘遮挡高度适配，以及 Android 前台保活服务（支持活动会话与待审批任务计数、一键断开全部）和 iOS 后台任务保活；同步更新 RoveTerm 专属自适应应用图标，Android 正式版自动派生单调递增 `versionCode`。
- **移动端原生三标签外壳与沉浸式触控终端**：小于 768px 屏幕采用「主机 / 工具 / 设置」三标签底部导航、独立设置页、全屏表单页与返回手势栈（平板及以上保留自由分屏）；单会话终端配备固定 2×7 Termux 风格圆角快捷键网格（支持 `CTRL`/`ALT` 单次触发与自定义布局）、长按菜单、单指滑动滚动与双指捏合调字号。
- **移动端内置用户态 Tailscale（零 VPN 权限）**：移动 profile 启用 `rove-tailscale`，运行于进程内用户态网络栈，Android 无需 `VpnService`、iOS 无需 Network Extension 权限（免费 Apple ID 自签名可用且可与系统 VPN 共存）；接入 Android `ConnectivityManager` 与 iOS `NWPathMonitor + getifaddrs` 原生网络监听驱动 `ExternalNetmon`，覆盖 Wi-Fi ↔ 5G 切网与同局域网直连，切回前台自动探测控制面并唤醒浏览器 OAuth 授权轮询；完整支持尾网 SSH 拨号、全屏设备列表、Ping 测速、`server_stats` 路径徽标与解锁自动重连。
- **移动端 SFTP、代码编辑器、AI 助手与运维总管**：`FileBrowser` 与 `TextEditor` 适配窄屏列表、长按多选、默认自动换行、符号输入栏、系统选择器暂存上传及原生分享/保存到设备，支持从系统文件选择器导入 SSH 配置；`SettingsDialog`、`KeysDialog` 与 `AuditDialog` 支持列表/详情两级推入导航，AI 对话与总管输入适配触控换行并自动隐藏桌面专用本地能力。
- **双通道更新、Android 应用内安装器与跨平台按资产过滤**：新增「稳定版 / 测试版」更新通道切换，客户端按 Release 实际包含的平台资产筛选更新并净化更新说明格式；Android 新增流式下载已签名 APK、增量 SHA-256 校验与 `FileProvider` 系统安装器自动拉起（支持未知来源权限引导与断点缓存复用）。

### English Changelog

- **Full Android & iOS Mobile Support**: Added `tauri-plugin-rove-mobile` native bridges for Android Keystore and iOS Keychain master-key storage, biometric/device-credential vault protection, native safe-area and IME keyboard insets, Android foreground keep-alive service (tracking active sessions and pending approvals with one-tap disconnect), and iOS background task keep-alive, alongside RoveTerm adaptive icons and automatic monotonic Android `versionCode` derivation.
- **Native 3-Tab Mobile Shell & Immersive Touch Terminal**: Compact viewports (`< 768px`) adopt a 3-tab bottom navigation shell (**Hosts / Tools / Settings**), standalone Settings page, full-screen forms, and unified back-stack navigation (while tablets retain full split panes). Single-session terminals feature a customizable 2×7 Termux-style touch key grid with one-shot `CTRL`/`ALT` indicators, long-press context menus, touch scrolling, and pinch-to-zoom font sizing.
- **Built-In Userspace Tailscale on Mobile (Zero VPN Permissions)**: Enabled in-process userspace `rove-tailscale` on mobile without requiring Android `VpnService` or iOS Network Extension entitlements (compatible with free Apple ID self-signing and system VPNs). Bridged native Android (`ConnectivityManager`) and iOS (`NWPathMonitor` + `getifaddrs`) network snapshots into `ts_runtime` via `ExternalNetmon` for seamless Wi-Fi ↔ cellular switches and LAN direct paths, with foreground control probes and 400ms-grace OAuth poll wakeup, full-screen peer management, latency probes, path badges, and auto-reconnect on vault unlock.
- **Mobile SFTP, Code Editor, AI Assistant & Fleet Ops**: Adapted `FileBrowser` and `TextEditor` for compact touch workflows with long-press multi-select, default word wrap, symbol toolbar, system-picker staged uploads, native share/export sheets, and SSH config import; converted Settings, Keys, and Audit views to Master-Detail navigation with touch-friendly AI/Ops composers while gating desktop-only local tooling.
- **Dual Release Channels, In-App Android APK Installer & Per-Platform Filtering**: Added Stable/Beta release channel selection, per-platform asset filtering so unchanged platforms are not prompted unnecessarily, sanitized release notes, and in-app Android APK streaming download with incremental SHA-256 verification, `FileProvider` package installation, unknown-sources permission guidance, and verified cache reuse.

## [0.3.0-beta.4] - 2026-11-27

### 中文更新日志

- **移动端内置用户态 Tailscale（零 VPN 权限）**：在移动 profile 启用 `rove-tailscale`，完全运行于应用进程内用户态网络栈，Android 无需 `VpnService`、iOS 无需 Network Extension 权限（免费 Apple ID 自签名即可使用，且可与系统 VPN 共存）；完整开放移动端 `tailscale_*` 命令、`HostRoute::Tailscale` SSH 拨号、节点延迟探测、`server_stats` 路径徽标，以及解锁凭据库后自动重连。
- **移动端原生网络监听与前台授权加速**：`tauri-plugin-rove-mobile` 新增 Android `ConnectivityManager` 与 iOS `NWPathMonitor + getifaddrs` 原生网络状态桥接，并通过 `ExternalNetmon` 驱动 `ts_runtime` 事件流，覆盖 Wi-Fi ↔ 5G 切网、同局域网直连、同 IP 换路由接口 ID 与断网清理（设备重建后持续同步）；切回前台自动触发节流控制面探测，并为挂起的 90 秒浏览器 OAuth 长轮询提供 400ms 宽限期唤醒与原链接复用，授权返回即可快速进入运行态。
- **移动端 Tailscale 三 Tab 入口、全屏页面与细节修复**：在「设置 → 连接与同步」「工具 → Tailscale 设备」「主机 → 直连主机转换横幅」无缝接入移动端三 Tab 壳层，`TailscaleDialog` 升级为全屏页面并对齐移动端控件比例与返回栈；修复移动端日志筛选分段按钮高度被桌面默认样式覆盖的问题，补充上下内边距以提升触控可读性。

### English Changelog

- **Built-In Userspace Tailscale on Mobile (Zero VPN Permissions)**: Enabled `rove-tailscale` in the mobile profile using the in-process userspace networking stack—requiring neither Android `VpnService` nor iOS Network Extension entitlements (compatible with free Apple ID self-signing and system VPNs). Unlocked all Tailscale commands, `HostRoute::Tailscale` SSH dialing, peer ping probes, `server_stats` connection path badges, and automatic reconnect after vault unlock on mobile.
- **Native Mobile Network Monitor & Foreground Auth Wakeup**: Added native Android (`ConnectivityManager`) and iOS (`NWPathMonitor` + `getifaddrs`) network snapshots in `tauri-plugin-rove-mobile` bridged into `ts_runtime` via `ExternalNetmon` across device rebuilds, handling Wi-Fi ↔ cellular switches, LAN direct paths, router interface swaps, and offline cleanup. Returning to the foreground triggers throttled control probes and wakes stalled 90s browser OAuth polls after a 400ms grace period while reusing the active login URL.
- **Mobile Tailscale Navigation, Full-Screen Sheet & Filter Polish**: Integrated Tailscale across the 3-tab mobile shell (**Settings → Connections**, **Tools → Tailscale Devices**, and **Hosts** conversion banner), promoted `TailscaleDialog` to a full-screen mobile page aligned with mobile control proportions and back navigation, and fixed the CSS cascade override on mobile segmented log filter pills with comfortable vertical padding.

## [0.3.0-beta.3] - 2026-11-27

### 中文更新日志

- **Android 应用内更新下载与自动安装**：支持在应用内流式下载已签名发布 APK（实时显示进度与已下载大小）、完成 SHA-256 校验后通过 `FileProvider` 直接唤起系统安装器；Android 8+ 首次缺少「安装未知应用」权限时自动引导开启并在返回后继续安装，失败或重试直接复用本地已校验缓存包；保留真实指向 GitHub Release 页面的「前往 GitHub 下载」手动兜底按钮并移除不可点击的假按钮标签。
- **跨平台按资产更新过滤与纯净更新日志**：桌面端与移动端检查更新时按 Release 实际包含的平台安装包筛选，未改动平台不再收到无意义的更新推送；服务端与客户端统一剥离自动生成的测试版横幅、下载表格 HTML 与尾部校验区，杜绝首次打开更新弹窗出现原始 HTML 源码的问题；移动端启动检查发现未跳过的新版本时自动弹出更新窗口，并精简冗余提示文案。
- **移动端控件比例、页面排版与返回栈精修**：重塑移动端按钮、分段控件、下拉选择框、开关与分组标题比例（区分 36px 常规操作、30px 行内/工具栏与 28px 分组标题轻质感胶囊按钮），消除高按钮撑高标题栏与顶部异常留白；日志查看窗口自动撑满屏幕剩余高度；移除终端工具栏与 2×7 快捷键栏之间不对称的分割线并统一 4px 间距；服务器状态面板网卡行保持单行显示并提升移动端卡片边距、字号与核心图可读性；从运维总管或终端侧栏进入设置后，返回手势现直接回到来源页面。

### English Changelog

- **In-App Android APK Updates & Auto-Install**: Stream-download signed release APKs directly inside RoveTerm with live progress and incremental SHA-256 verification, then launch Android's package installer via `FileProvider`. On Android 8+, guide users through granting the "Install unknown apps" permission and automatically resume installation on return, reusing the verified cached APK on retries. Replaced the non-interactive mode pill with a working **Download on GitHub** fallback pointing to the GitHub Release page.
- **Per-Platform Update Filtering & Clean Release Notes**: Update checks now filter GitHub Releases by platform-specific assets so platforms without changes are no longer prompted unnecessarily. Sanitized generated beta banners, download badge HTML tables, and checksum footers across both manifest and API fallback paths so raw HTML never leaks into release notes. Mobile startup checks now automatically open the update dialog once per unskipped version.
- **Mobile Control Proportions, Layout & Back-Stack Polish**: Harmonized mobile button tiers (36px primary/dialog, 30px inline/toolbar, 28px soft-accent section-heading pills), 32px segmented tracks, 38px Select options, and 40×24px switches without altering desktop sizing. Expanded the mobile Logs viewer to fill remaining viewport height, removed the uneven terminal dock/keybar divider for uniform 4px spacing, kept Status panel network rows single-line with improved mobile padding/typography, and restored the caller pane (such as Fleet Lead) when navigating back from compact Settings.

## [0.3.0-beta.2] - 2026-11-26

### 中文更新日志

- **移动端原生界面与统一比例体系**：手机端采用「主机 / 工具 / 设置」三标签底部导航、独立设置页与全屏表单页面，统一顶栏、列表行高、图标盒、控件与字号令牌（`--m-*`）；冷启动不再恢复桌面侧栏或旧分屏布局，打开终端工具面板或状态页前自动收起软键盘。
- **沉浸式单会话终端与 2×7 快捷键栏**：重做手机端单会话终端底栏与工具面板；默认提供 Termux 风格的固定 2×7 圆角等宽快捷键网格（取消横向滚动及多余右侧按钮），`CTRL` / `ALT` 改为单次触发并以底部细横条指示，支持自定义页行容量提示与旧布局自动迁移；彻底隐藏终端横向滚动条并收窄触屏纵向滚动条。
- **弹窗防穿透、同步与图标修复**：修复主机更多菜单点击遮罩时穿透触发底层主机连接的问题并移除冗余取消按钮，拦截对话框遮罩穿透事件；修复 WebDAV 同步页密码显示为明文的问题；替换 Android 自适应图标与 iOS 启动图标为 RoveTerm 专属终端图标。
- **Android 后台保活同步与真实版本号**：会话从表中移除时立即发出 `SessionClosed` 事件并取消 SSH 读循环，通知栏保活服务随即清除前台通知与唤醒锁，不再滞留残留会话计数；Android 构建现自动从根目录 `Cargo.toml` 同步真实 `versionName` 与单调递增 `versionCode`。

### English Changelog

- **Native Mobile Shell & Unified Visual Scale**: Adopted 3-tab bottom navigation (**Hosts / Tools / Settings**), a standalone Settings page, full-screen mobile forms, and unified phone typography, row height, icon tile, and control tokens (`--m-*`). Compact cold starts skip restoring desktop panels/multi-tab layouts and dismiss the soft keyboard before opening terminal overlays.
- **Immersive Single-Session Terminal & 2×7 Key Bar**: Redesigned the compact terminal dock and tools sheet; switched the virtual key bar to a fixed non-scrolling 2×7 Termux-style rounded grid (removing right-side chrome) with one-shot `CTRL` / `ALT` bottom-bar indicators, row-capacity hints in customization, and automatic migration from prior layouts. Hid terminal horizontal scrollbars and slimmed vertical touch scrollbars.
- **Overlay Click-Through, Sync & App Icon Fixes**: Kept compact context-menu backdrops mounted through taps so dismissing never clicks through to rows underneath, removed the redundant bottom Cancel button, and blocked dialog backdrop pass-through; masked WebDAV password inputs properly; replaced default launcher icons with RoveTerm adaptive Android and opaque iOS icons.
- **Android Keep-Alive Sync & Real APK Versioning**: Added an immediate `SessionClosed` live event and SSH reader cancellation so closing a terminal removes the Android foreground keep-alive notification and wake lock right away; Android Gradle builds now derive `versionName` and a monotonic `versionCode` directly from workspace `Cargo.toml`.

## [0.3.0-beta.1] - 2026-11-25

### 中文更新日志

- **稳定版与测试版双通道发布与更新**：新增「稳定版 / 测试版」更新通道，可在「设置 → 关于 → 更新通道」按需切换；测试版安装包默认订阅测试通道，支持直接接收带签名校验的应用内预发布更新并在正式版发布后平滑升级。
- **移动端安全基础与系统桥接**：接入 `tauri-plugin-rove-mobile` 原生桥接，支持 Android Keystore 与 iOS Keychain 主密钥托管、应用内生物识别 / 屏幕锁保护切换，以及原生安全区域与输入法遮挡高度适配。
- **移动端工作区、后台保活与终端触控**：小于 768px 屏幕自动平铺标签栏并提供底部导航与侧栏抽屉，平板及以上保留自由分屏；新增 Android 前台保活服务（支持通知展示待审批任务与一键断开）与 iOS 后台任务保活；新增可自定义主行与附加行的 `TerminalKeyBar`、长按菜单、单指滑动滚动与双指捏合调整字号。
- **移动端 SFTP 文件、代码编辑器与系统分享导出**：`FileBrowser` 适配窄屏双行列表、轻点编辑/操作、长按菜单与多选模式，支持通过系统选择器暂存上传；`TextEditor` 默认在窄屏开启自动换行并新增符号输入栏；传输面板与日志页支持原生分享与保存到设备，顶部菜单支持从系统文件选择器导入 SSH 配置。
- **移动端 AI 助手、运维任务与设置重构**：`SettingsDialog`、`KeysDialog` 与 `AuditDialog` 在窄屏采用列表/详情两级推入导航并联动 Android 返回键；AI 对话与总管输入框在触控模式下支持 Enter 换行与按钮/快捷键发送，移动端自动隐藏桌面专用本地能力（本地 PTY、本地 ACP、定时任务与外部 MCP 桥接）。

### English Changelog

- **Dual Stable & Beta Release Channels**: Added separate Stable and Beta update channels selectable under **Settings → About → Release channel**. Beta builds follow the Beta channel by default, receive signed in-app pre-release updates via per-tag manifests, and transition smoothly to Stable once the final release ships.
- **Mobile Security Foundation & Native Bridge**: Added `tauri-plugin-rove-mobile` providing Android Keystore and iOS Keychain master-key storage, biometric/device-credential vault protection, and native safe-area plus IME keyboard inset tracking.
- **Mobile Workspace, Background Keep-Alive & Touch Terminal**: Compact viewports (`< 768px`) flatten workspace tabs with bottom navigation and a slide-in host drawer while tablets keep full split panes. Added Android foreground service keep-alive (including pending approval counts and quick disconnect) and iOS background task keep-alive, plus a customizable `TerminalKeyBar`, long-press context menus, touch scrolling, and pinch-to-zoom font sizing.
- **Mobile SFTP, Code Editor & Native Share/Export**: Adapted `FileBrowser` with compact two-line rows, touch actions, 450 ms long-press menus, multi-select mode, and staged system file uploads; added narrow-screen default word wrap and a symbol bar to `TextEditor`; enabled native share sheets and export-to-device for downloads and logs, plus system-picker SSH config import.
- **Mobile AI Assistant, Fleet Ops & Settings Overhaul**: Converted `SettingsDialog`, `KeysDialog`, and `AuditDialog` to Master-Detail navigation with Android Back support on compact screens; updated touch composers so Enter inserts newlines; gated desktop-only capabilities (local PTY, local CLI ACP agents, schedules, and external MCP bridge) cleanly on mobile.

## [0.2.1] - 2026-11-24

### 中文更新日志

- 修复内置 Tailscale 节点在系统休眠唤醒、网络切换或直连探测失败后的断连与卡死问题：自动重连控制面并回退至可用的 DERP 中继，重连超过短宽限期后在侧栏显示状态提示。
- 服务器状态面板与底部状态条不再在连接中或断开后残留旧数据；本地终端现可直接读取并展示本机 CPU、内存、网卡与磁盘实时状态。
- 运维总管标签页现在与主页一样自动收起右侧和底部面板，同时保留下载中心入口。
- 修复应用内日志查看器中偶现的 ANSI 转义字符乱码，并更新飞牛 OS（fnOS）为官方品牌图标。

### English Changelog

- Fixed embedded Tailscale recovery after system sleep/wake, network changes, and failed direct probes: control sessions and DERP relays automatically re-establish, failed direct paths fall back to DERP immediately, and prolonged reconnects surface an amber indicator in the sidebar.
- The Status panel and terminal status bar now clear stale remote metrics while connecting or after disconnecting, and local terminals now display live CPU, memory, network, and disk telemetry for the local host.
- The Fleet Lead tab now suspends right and bottom panels just like Home while keeping the Downloads Center accessible.
- Stripped stray ANSI escape codes from log files and the in-app log viewer, and updated fnOS hosts to use the official brand icon.

## [0.2.0] - 2026-11-23

### 中文更新日志

- 运维总管按主机显示任务进度、报告和审批。可停止或重试单台主机的任务，也可在独立子代理面板查看对话和执行记录。
- 主机任务完成后，运维总管会读取报告并汇总结果。任务运行期间仍可向总管发送消息。
- AI 历史支持搜索、角色筛选和日期分组，可在 Markdown 对话与审计时间线之间切换。展开操作即可查看命令输出、文件内容或彩色差异。
- 对话更名会同步到已打开的面板和运维总管主页的最近列表。开发构建使用独立的数据目录和钥匙串服务。

### English Changelog

- Fleet Lead shows progress, reports, and approvals per host. Stop or retry work on an individual host, or open the sub-agent panel to inspect its conversation and actions.
- Fleet Lead summarizes host reports as tasks complete. You can keep sending messages while tasks run.
- Search AI history, filter by role, and browse by date. Switch between the rendered conversation and the audit timeline, and expand actions to see command output, file contents, or color-coded diffs.
- Renames update open AI panels and Fleet Home's recent list. Development builds use a separate data directory and keychain service.

## [0.1.0] - 2026-11-22

### 中文更新日志

#### 核心能力
- **跨平台智能终端基础**：基于 Tauri 2 + Rust 静态插件内核 + Svelte 5 + xterm.js 6（桌面端支持 WebGL 加速），支持本地 PTY / ConPTY、多标签与任意方向分屏、标签拖拽跨组不断连、重启自动恢复会话布局，以及返回主页自动收起边栏并在切回会话时自动恢复。
- **SSH 多路复用与端口转发**：同一主机多面板复用单条 SSH 连接；支持密码、私钥、密钥库、SSH Agent 认证，严格 host key 指纹校验，多级跳板机（支持 `ProxyJump` 导入）、HTTP / SOCKS5 代理，以及按主机保存的本地（`-L`）/ 远程（`-R`）/ 动态 SOCKS5（`-D`）端口转发。
- **内置 Tailscale 尾网引擎**：桌面端内置 `tailscale-rs`，支持浏览器授权 / Auth Key 连接、独立设备窗口、批量延迟测速、**直连 / DERP 中继区域**标识，以及已有直连主机一键转换为尾网路由。
- **SFTP 文件面板与工作区代码编辑器**：支持目录加载态提示、拖拽上传/下载传输队列与同名冲突处理；双击文本 / 配置文件直接以工作区标签页打开内置 CodeMirror 6 编辑器（行号、语法高亮、查找替换、远端冲突检测）；外部编辑直接调用操作系统原生默认打开方式并在保存后自动回传。
- **服务器实时监控与终端底栏微监控**：右侧状态面板展示系统信息、每核 CPU 曲线、内存 / Swap、网卡速率、磁盘占用与 Tailscale 路径标识；远端终端底部支持可定制迷你状态条；原生识别 **飞牛 OS（fnOS）** 与 **Proxmox VE（PVE）** 并显示专属品牌图标。
- **AI 助手、本机 ACP 智能体与运维总管**：支持 OpenAI / Anthropic / DeepSeek / OpenRouter / Ollama 等内置模型服务商与 Codex / Claude Code 等本机 ACP 智能体（含交互式登录弹窗），并可经 MCP 桥接开放给外部 Agent；支持多主机并发编排的运维总管、加密审计证据与定时巡检任务，全部操作遵循本地风险分级审批策略。
- **密钥库、端到端加密与同步**：设备主密钥托管于系统钥匙串，凭据以 XChaCha20-Poly1305 按字段加密；密钥库支持生成 / 导入与过滤式一键安装公钥到主机；支持本地文件夹与 WebDAV（兼容 OpenList / 阿里云盘 302 策略）端到端加密多设备同步。
- **应用内日志查看器与签名自动更新**：在设置中提供结构化、可按级别筛选并自由拖选复制的日志查看器；桌面端接入 `tauri-plugin-updater`（minisign 公钥验签 + 实时下载进度 + 草稿保护重启），并提供 GitHub Releases API 兜底检测与 Android `latest-android.json` 清单支持。

### English Changelog

#### Highlights
- **Cross-Platform Smart Terminal**: Built on Tauri 2, a Rust static-plugin kernel, Svelte 5, and xterm.js 6 (with WebGL acceleration on desktop). Includes local PTY / ConPTY, multi-tab and arbitrary split layouts, drag-and-drop tab transfers without dropping sessions, workspace restore, and auto-collapsing side/bottom panels on Home.
- **Multiplexed SSH & Port Forwarding**: Shares one SSH connection per host across terminals, SFTP, and telemetry; supports password, private key, Key Library, and SSH Agent auth, strict host-key verification, multi-hop jump hosts (`ProxyJump` import), HTTP/SOCKS5 proxies, and per-host local (`-L`), remote (`-R`), and dynamic SOCKS5 (`-D`) port forwards.
- **Embedded Tailscale Engine**: Built-in `tailscale-rs` on desktop with browser / auth-key login, dedicated peer dialog, batch latency probes, **Direct vs. DERP relay region** indicators, and one-click conversion of existing hosts to tailnet routing.
- **SFTP Browser & Workspace Code Editor**: Directory loading indicators, drag-and-drop transfer queue, and conflict prompts; double-click supported text/config files to open built-in CodeMirror 6 tabs alongside terminals, or edit externally via the OS native opener with conflict-checked auto-upload.
- **Live Server Telemetry & Terminal Mini Bar**: Per-core CPU charts, memory/swap, interface throughput, disk usage, and Tailscale path badges in the Status panel; customizable bottom status bar on remote terminals; native OS detection and brand icons for **fnOS** and **Proxmox VE**.
- **AI Assistant, Local ACP Agents & Fleet Ops**: Supports built-in model providers (OpenAI, Anthropic, DeepSeek, OpenRouter, Ollama, etc.) and local ACP agents (Codex, Claude Code, custom commands with interactive sign-in dialogs), plus an opt-in MCP server bridge. Fleet Lead orchestrates concurrent multi-host tasks with encrypted audit evidence, scheduled checks, and local risk-gated approvals.
- **Key Library, Per-Field Encryption & E2EE Sync**: OS Keychain master keys with XChaCha20-Poly1305 per-field encryption, redesigned Key Library with filtered one-click public-key installation, and encrypted multi-device sync via local folder or WebDAV (including OpenList / Aliyun Drive 302 compatibility).
- **In-App Log Viewer & Signed Updater**: Structured, filterable, freely selectable log viewer in Settings; desktop `tauri-plugin-updater` with minisign verification, live progress bars, and draft-safe restarts, backed by a GitHub Releases API fallback and `latest-android.json` manifest support.
