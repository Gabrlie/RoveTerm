import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { validateBranchName, validateCommitMessage } from './git-workflow.mjs';

const sourceRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');

function execute(command, args, cwd, env, input) {
  const result = spawnSync(command, args, { cwd, env, input, encoding: 'utf8' });
  assert.ifError(result.error);
  return result;
}

function succeeded(result) {
  assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
  return result.stdout.trim();
}

function failed(result) {
  assert.notEqual(result.status, 0, `${result.stdout}\n${result.stderr}`);
}

function copyWorkflow(root) {
  mkdirSync(join(root, 'scripts'), { recursive: true });
  for (const name of ['git-workflow.mjs', 'install-git-hooks.mjs']) {
    copyFileSync(join(sourceRoot, 'scripts', name), join(root, 'scripts', name));
  }
  cpSync(join(sourceRoot, '.githooks'), join(root, '.githooks'), { recursive: true });
}

function fixture(t, { git = true } = {}) {
  const directory = mkdtempSync(join(tmpdir(), 'rove workflow-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const root = join(directory, 'repo with spaces');
  mkdirSync(root);
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (/^GIT_(?:DIR|WORK_TREE|INDEX_FILE|COMMON_DIR|CONFIG(?:_|$)|AUTHOR_|COMMITTER_)/.test(key)) delete env[key];
  }
  Object.assign(env, {
    GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_GLOBAL: join(directory, 'gitconfig'),
    GIT_TERMINAL_PROMPT: '0',
    GIT_AUTHOR_NAME: 'Testing',
    GIT_AUTHOR_EMAIL: 'fixture@example.invalid',
    GIT_COMMITTER_NAME: 'Testing',
    GIT_COMMITTER_EMAIL: 'fixture@example.invalid',
  });
  writeFileSync(env.GIT_CONFIG_GLOBAL, '');
  copyWorkflow(root);
  const runGit = (...args) => execute('git', args, root, env);
  const script = (name, args = [], options = {}) => execute(
    process.execPath,
    [join(root, 'scripts', name), ...args],
    options.cwd ?? root,
    env,
    options.input,
  );
  if (git) {
    succeeded(runGit('init', '-b', 'chore/fixture'));
    succeeded(runGit('config', 'commit.gpgsign', 'false'));
    succeeded(runGit('config', 'core.autocrlf', 'false'));
    writeFileSync(join(root, 'tracked.txt'), 'original\n');
    succeeded(runGit('add', '.'));
    const disabledHooks = join(directory, 'disabled-hooks');
    mkdirSync(disabledHooks);
    succeeded(runGit('-c', `core.hooksPath=${disabledHooks}`, 'commit', '-m', 'chore(test): 初始化测试仓库'));
  }
  return {
    root, directory, env, git: runGit, script,
    install: () => script('install-git-hooks.mjs'),
    workflow: (args, options) => script('git-workflow.mjs', args, options),
    change: (content = 'changed\n') => {
      writeFileSync(join(root, 'tracked.txt'), content);
      succeeded(runGit('add', 'tracked.txt'));
    },
  };
}

test('分支规范接受主干、工作分支与发布分支', () => {
  for (const name of [
    'main',
    'feat/text-editor',
    'fix/sftp-save',
    'hotfix/security-patch',
    'refactor/sync-queue',
    'docs/restructure-project-docs',
    'chore/git-workflow',
    'release/v0.3.2',
    'release/v1.0.0-rc.1',
    'feat/123-editor',
  ]) {
    assert.deepEqual(validateBranchName(name), [], name);
  }
});

test('分支规范拒绝白名单外前缀和非法字符', () => {
  for (const name of [
    '', 'master', 'develop', 'dsh-35df0831-7f60', 'feature/editor', 'bugfix/save',
    'feat/', 'feat/Editor', 'feat/text_editor', 'feat/text editor', 'feat/a--b',
    'feat/a.b', 'feat/-a', 'feat/a-', 'feat/a/b', 'release/v0.1.0.', ' main',
  ]) {
    assert.ok(validateBranchName(name).length > 0, name);
  }
});

test('提交消息接受 Conventional Commits 1.0.0 + 中文简述、可选作用域、脚注与反引号转义符', () => {
  for (const message of [
    'fix(rove-fs): 修复保存失败',
    'chore: 更新忽略规则',
    'feat(ui/files): 支持文本编辑\n',
    'refactor(rove-fs)!: 调整文件接口\n\n- 同步调用方\n- 更新接口文档\n\nBREAKING CHANGE: 移除旧签名\nRefs: #42\n',
    'fix(parser): 处理 `\\r\\n` 换行符\n\n- 解析时统一规范 `\\n` 结尾\n',
    'Revert "fix(ui): 修复保存"',
    'fixup! fix(ui): 修复保存',
  ]) {
    assert.deepEqual(validateCommitMessage(message), [], message);
  }
});

test('提交消息拒绝无中文、非法类型、末尾句号、裸转义符和非列表正文', () => {
  for (const message of [
    '',
    'fix(ui): save bug without chinese',
    'unknown(ui): 非法类型',
    'fix(): 空作用域',
    'Fix(ui): 大写类型',
    'fix(UI): 大写作用域',
    'fix(ui): 末尾不要加句号。',
    'fix(ui): 末尾不要加英文句号.',
    'fix(ui): 禁止裸转义\\n换行',
    'fix(ui): 修复保存\n- 缺少正文分隔空行',
    'fix(ui): 修复保存\n\n正文不是列表',
    'fix(ui): 修复保存\n\n- english only bullet',
    'fix(ui): 修复保存\n\n- ',
  ]) {
    assert.ok(validateCommitMessage(message).length > 0, message);
  }
});

test('CLI 读取实际工作区分支，也支持显式名称', (t) => {
  const f = fixture(t);
  succeeded(f.workflow(['branch']));
  succeeded(f.workflow(['branch', 'docs/api-contract']));
  failed(f.workflow(['branch', 'dsh-invalid']));
  succeeded(f.git('switch', '-c', 'dsh-invalid'));
  failed(f.workflow(['branch']));
  succeeded(f.workflow(['branch', 'refactor/sync-queue']));
  succeeded(f.git('checkout', '--detach'));
  failed(f.workflow(['branch']));
});

test('提交 CLI 在校验前按 Git 规则清理注释与 scissors diff', (t) => {
  const f = fixture(t);
  const message = join(f.directory, 'message.txt');
  const defaultComments = '# 头部注释\nfix(ui): 修复保存\n\n# 正文注释\n- 保留中文正文\n';
  writeFileSync(message, defaultComments);
  succeeded(f.workflow(['commit-msg', message]));
  assert.equal(readFileSync(message, 'utf8'), defaultComments);
  succeeded(f.git('config', 'core.commentChar', ';'));
  const customComments = '; 头部注释\nfix(ui): 修复保存\n\n; 正文注释\n- 使用仓库指定注释字符\n';
  writeFileSync(message, customComments);
  succeeded(f.workflow(['commit-msg', message]));
  assert.equal(readFileSync(message, 'utf8'), customComments);
  writeFileSync(message, '修复保存\n');
  failed(f.workflow(['commit-msg', message]));
});

test('真实 commit-msg 钩子校验消息、丢弃 scissors diff 且不阻断其他操作', (t) => {
  const f = fixture(t);
  succeeded(f.install());
  f.change();
  failed(f.git('commit', '-m', '修复保存'));
  failed(f.git('commit', '-m', 'fix(ui): save bug'));
  const messageFile = join(f.directory, 'message-with-comments.txt');
  const message = 'fix(ui): 修复保存\n\n- 保留合法正文';
  writeFileSync(
    messageFile,
    `${message}\n\n# 注释\n# ------------------------ >8 ------------------------\ndiff --git a/tracked.txt b/tracked.txt\n+diff line\n`,
  );
  succeeded(f.git('commit', '-F', messageFile));
  assert.equal(succeeded(f.git('log', '-1', '--format=%B')), message);
});

test('安装器可重复运行，并仅配置当前仓库 core.hooksPath', (t) => {
  const f = fixture(t);
  const originalGlobalConfig = readFileSync(f.env.GIT_CONFIG_GLOBAL, 'utf8');
  succeeded(f.install());
  succeeded(f.install());
  assert.equal(succeeded(f.git('config', '--local', '--get', 'core.hooksPath')), '.githooks');
  assert.equal(readFileSync(f.env.GIT_CONFIG_GLOBAL, 'utf8'), originalGlobalConfig);
});

test('通过符号链接目录启动时仍执行 CLI 和安装器', (t) => {
  const f = fixture(t);
  const alias = join(f.directory, 'checkout alias');
  symlinkSync(f.root, alias, process.platform === 'win32' ? 'junction' : 'dir');
  failed(execute(process.execPath, [join(alias, 'scripts', 'git-workflow.mjs'), 'branch', 'dsh-invalid'], alias, f.env));
  succeeded(execute(process.execPath, [join(alias, 'scripts', 'install-git-hooks.mjs')], alias, f.env));
  assert.equal(succeeded(f.git('config', '--local', '--get', 'core.hooksPath')), '.githooks');
});

test('安装器保留已有自定义 hooksPath 与有效默认钩子', (t) => {
  const f1 = fixture(t);
  succeeded(f1.git('config', '--local', 'core.hooksPath', '.custom-hooks'));
  failed(f1.install());
  assert.equal(succeeded(f1.git('config', '--local', '--get', 'core.hooksPath')), '.custom-hooks');

  const f2 = fixture(t);
  const hook = join(f2.root, '.git', 'hooks', 'commit-msg');
  writeFileSync(hook, '#!/bin/sh\nexit 0\n');
  chmodSync(hook, 0o755);
  failed(f2.install());
  assert.equal(f2.git('config', '--local', '--get', 'core.hooksPath').status, 1);
});

test('安装器允许没有 Git 元数据的源码归档', (t) => {
  const f = fixture(t, { git: false });
  succeeded(f.install());
});
