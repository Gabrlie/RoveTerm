# Git 与交付

## 分支命名

`main` 为默认集成基线；多人协作或并行任务各自切独立工作分支，单分支聚焦单一目标。工作分支按 `<type>/<short-kebab-slug>` 命名（关联工单可用 `<type>/<issue-id>-<short-slug>`），全小写英文、数字与连字符 `-`，不含空格或中文；发布分支按目标版本命名并保留点号，如 `release/v1.2.0`。

| 前缀 | 用途与示例 |
| --- | --- |
| `feat/` | 新功能，如 `feat/process-inspector` |
| `fix/` | 常规缺陷修复，如 `fix/ai-ux-and-sync-retry` |
| `hotfix/` | 基于待修复线上版本的紧急修复，如 `hotfix/ssh-reconnect` |
| `refactor/` | 不改外部行为的重构，如 `refactor/sync-queue` |
| `docs/` | 纯文档整理，如 `docs/restructure-project-docs` |
| `chore/` | 依赖与工具维护，如 `chore/upgrade-vite` |
| `release/` | 发布准备分支（按需），如 `release/v0.4.0` |

合并回主干前确认已清理本分支的 `docs/plans/current.md`；合并或将修复带回主干后，按需清理已完成的工作分支。

## 每项成果单独提交

动手前在回复或计划中一行一个标题列出已确认的成果。每项能单独留下、验收和撤回。实现、相关配置和确实改变的说明一起提交。开工与提交前同时检查暂存区与工作树，确认不含 `.env`、密钥、本地数据或无关临时文件。

- 暂存区无他人改动时：暂存本项文件，审阅 `git diff --cached` 后提交。
- 已有他人暂存且路径与本项完全独立时：执行 `git add <本项路径>`，审阅 `git diff --cached -- <本项路径>`，并用 `git commit --only -- <本项路径>` 提交，完整保留他人暂存状态。
- 存在路径重叠且无法安全分离时：暂停提交并说明，不自行重置暂存区或覆盖他人改动。

每项完成后立即本地提交，用 `git log -1 --format=%h%n%B` 核对哈希与正文，再开始下一项。多行消息优先通过标准输入 `git commit -F - <<'EOF'` 或 UTF-8 消息文件配合 `git commit -F` 传入，避免在仓库内残留临时文件。提交次数与测试次数无关。受阻时先处理原因，保留已有改动。收尾对照约定逐项核对哈希和剩余差异，交付时简述结果，仅在影响使用时说明阻塞。

## 消息格式

遵循 Conventional Commits 1.0.0 规范，并配合中文简述：

```text
<type>(<scope>)[!]: <中文简述>

- <原因、关键取舍或影响，每点一行>

BREAKING CHANGE: <破坏性变更与迁移说明（可选）>
Refs: #123（可选标准 trailer）
```

- `type` 使用小写英文，限于下表标准类型；`scope` 为小写模块或范围标识（允许数字、`.`、`_`、`/`、`-`），优先填写，跨全仓或无单一归属时可省略。
- 中文简述说明本次结果，允许穿插技术名词，不以句号结尾；若需提及字面转义符请用反引号包裹（如 `` `\r\n` ``）。
- 破坏性变更在 `:` 前加 `!`（如 `feat(rove-sync)!: 升级同步分段格式`），和/或在脚注写 `BREAKING CHANGE: <说明>`。
- 正文可省；有正文时标题后空一行，每点以 `- ` 开头并包含中文。脚注（`BREAKING CHANGE:`、`Refs:` 等标准 trailer）放在末尾并空一行隔开；自动化协作不主动添加 `Co-Authored-By` 等署名行。

| type | 含义 |
| --- | --- |
| `feat` | 新增面向用户或调用方的功能 |
| `fix` | 修复缺陷 |
| `docs` | 仅文档与注释变更 |
| `style` | 不影响运行逻辑的格式与排版调整 |
| `refactor` | 既非新功能也非修缺陷的代码重构 |
| `perf` | 性能优化 |
| `test` | 新增或调整测试代码 |
| `build` | 构建系统或外部依赖变更 |
| `ci` | CI/CD 流水线配置变更 |
| `chore` | 工具配置、仓库维护等其他杂项 |
| `revert` | 回退历史提交 |

提交类型说明单项成果。整批改动如何定号，见[版本约定](versioning.md)。

## 消息钩子

本仓库通过 `.githooks/commit-msg` 调用 `scripts/git-workflow.mjs` 校验提交消息，已启用并在 `pnpm install` 时自动运行 `scripts/install-git-hooks.mjs` 配置 `git config --local core.hooksPath .githooks`（也可手动运行 `pnpm hooks:install`）。换机或重新克隆仓库后按上述方式重新启用。提交钩子只校验提交消息，不触发构建、测试或文档扫描。
