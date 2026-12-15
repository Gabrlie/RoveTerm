# 跨平台构建与发版流水线

版本定号与兼容性规则见[版本约定](versioning.md)，本页记录各平台构建步骤与云端/离线发版操作。

## macOS

1. 安装 Xcode 命令行工具（`xcode-select --install`）、Rust、Node.js 24+ 与 pnpm。
2. 运行 `pnpm install`，使用 `APPLE_SIGNING_IDENTITY="-" pnpm tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'` 为本机架构构建临时签名（ad hoc）安装包，产物位于 `target/release/bundle/`。
3. 运行 `rustup target add aarch64-apple-darwin x86_64-apple-darwin`，通过 `--target` 选择 `aarch64-apple-darwin`、`x86_64-apple-darwin` 或 `universal-apple-darwin`。

临时签名的开源安装包未经 Apple 公证。移入「应用程序」后若系统提示「已损坏，无法打开」，执行 `xattr -cr /Applications/RoveTerm.app` 后重新打开。钥匙串首次授权选“始终允许”后，后续启动可静默解锁。

## Linux 交叉构建 Windows 安装包

1. 安装工具：`sudo apt install nsis lld llvm clang`、`rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc`、`cargo install --locked cargo-xwin`。
2. 构建：`pnpm build:windows`（x64）或 `pnpm build:windows:arm64`（ARM64），产物位于 `target/<target>/release/bundle/nsis/RoveTerm_<版本>_<arch>-setup.exe`（未签名，仅产 NSIS；MSI 与代码签名须在 Windows 构建）。链接期 `LNK4099` 警告可忽略。

## Android

1. 确认已设置 `ANDROID_HOME`、`NDK_HOME` 与 JDK 17+，并安装 `aarch64-linux-android` Rust target。
2. 调试包：`pnpm tauri android build --debug --apk --target aarch64`；设备调试：`pnpm tauri android dev`。
3. 签名发布包：通过环境变量 `ROVETERM_ANDROID_KEYSTORE_PATH`、`ROVETERM_ANDROID_KEYSTORE_PASSWORD`、`ROVETERM_ANDROID_KEY_ALIAS`、`ROVETERM_ANDROID_KEY_PASSWORD` 或本地未入库的 `src-tauri/gen/android/keystore.properties` 提供密钥库，执行 `pnpm tauri android build --apk --target aarch64`。`scripts/release.mjs` 仅收录已签名发布 APK。

`src-tauri/gen/android/app/build.gradle.kts` 默认读取 `Cargo.toml` 版本作为 `versionName` 并派生单调递增 `versionCode`（`tauri.properties` 中显式配置优先）。`AndroidManifest.xml` 注册 `SessionKeepAliveService`（`specialUse` 前台服务）及通知、网络状态、唤醒锁与应用内 APK 更新安装（`REQUEST_INSTALL_PACKAGES`）权限；内置 Tailscale 在用户态运行，不申请 `VpnService`。`file_paths.xml` 通过 `FileProvider` 为应用内 APK 安装与系统分享提供沙盒文件访问。

## iOS / iPadOS（用户自签名）

iOS / iPadOS 仅由用户自签名安装，官方 Release 不分发安装包。在装有 Xcode 的 macOS 上运行 `pnpm tauri ios init` 生成工程；工作区插件 [`tauri-plugin-rove-mobile`](../../src-tauri/plugins/tauri-plugin-rove-mobile/README.md) 接入 Keychain、安全区、网络监听、后台任务保活（`KeepAliveController`）及系统分享/导出，内置 Tailscale 无需 Network Extension 权限。

## GitHub Actions 云端流水线

- **`.github/workflows/ci.yml`**：在 `main`、`release/**` 推送及 PR 时执行快速静态检查（`svelte-check`、前端构建、工作流与发版脚本单测、`cargo clippy --workspace --lib --bins`）。
- **`.github/workflows/release.yml`**：监听 `v*` 标签推送与手动 `workflow_dispatch`，并行构建 macOS（Universal / ARM64 / x64）、Windows（x64 / ARM64 NSIS）、Linux（x64 / ARM64 AppImage / deb / rpm）与 Android（ARM64 签名 APK），最终经 `scripts/release.mjs prepare --publish --upsert` 生成 `latest.json`、`latest-android.json`、`SHA256SUMS.txt` 与双语 `RELEASE_NOTES.md`。

云端签名构建需配置仓库 Secrets：桌面端 `TAURI_SIGNING_PRIVATE_KEY`（私钥无密码时勿创建 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`），Android 端 `ANDROID_KEYSTORE_BASE64`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS`、`ANDROID_KEY_PASSWORD`。

标准云端发版步骤（须经用户明确授权后推送与打标签）：

1. 运行 `pnpm release:bump <version>` 同步更新 `Cargo.toml`、`package.json` 及 `Cargo.lock`，在 [CHANGELOG.md](../../CHANGELOG.md) 补充对应版本说明后本地提交（如 `chore(release): 准备发布 v0.3.2`）。
2. 先推送分支，再单独推送注解标签，避免同一推送合并导致跳过标签触发器：`git push origin <branch>` → `git tag -a v0.3.2 -m "RoveTerm v0.3.2"` → `git push origin v0.3.2`。

## 本地手动构建与发布（离线兜底）

1. 同步版本并更新 [CHANGELOG.md](../../CHANGELOG.md)：`pnpm release:bump <version>`。
2. 携带本机 minisign 私钥（绝不入库）构建：`TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/roveterm.key)" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="" pnpm tauri build`（macOS 加 `APPLE_SIGNING_IDENTITY="-"`）。
3. 汇总产物与清单：`pnpm release:prepare --tag v<version>`（多机分批补建可传 `--merge-latest` / `--merge-android`），审阅生成的 `RELEASE_NOTES.md` 后按脚本输出的 `gh release` 命令发布。
