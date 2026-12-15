#!/usr/bin/env node
import { spawnSync } from 'node:child_process';
import { readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const branchPattern = /^(?:main|(?:feat|fix|hotfix|refactor|docs|chore)\/[a-z0-9]+(?:-[a-z0-9]+)*|release\/[a-z0-9]+(?:\.[a-z0-9]+)*(?:-[a-z0-9]+(?:\.[a-z0-9]+)*)*)$/u;
const types = 'feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert';
const headerPattern = new RegExp(`^(?:${types})(?:\\([a-z0-9][a-z0-9._/-]*\\))?!?: .*?[\\u3400-\\u9fff].*$`, 'u');
const bulletPattern = /^- .*?[\u3400-\u9fff].*$/u;
const trailerPattern = /^(?:BREAKING[ -]CHANGE: .+|(?:[A-Za-z][A-Za-z0-9-]*)(?:: | #).+)$/u;
const autoSubjectPattern = /^(?:Revert "|(?:fixup|squash|amend)! )/u;
const inlineCodePattern = /(`+)(?:(?!\1)[^\n])+?\1/gu;

export function validateBranchName(name) {
  return typeof name === 'string' && name === name.trim() && branchPattern.test(name)
    ? []
    : [`分支名 ${JSON.stringify(name)} 不符合项目约定：使用 feat/、fix/、hotfix/、refactor/、docs/、chore/、release/ 加小写描述，主分支为 main。`];
}

// Input is the message body after Git removes comments and scissors diff.
export function validateCommitMessage(message) {
  const normalized = message.replace(/\r\n?/gu, '\n').replace(/\n+$/u, '');
  if (!normalized) {
    return ['提交信息为空，已取消提交'];
  }
  const rows = normalized.split('\n');
  if (autoSubjectPattern.test(rows[0])) {
    return [];
  }
  const plain = normalized.replace(inlineCodePattern, '');
  if (plain.includes('\\n') || plain.includes('\\r')) {
    return ["请使用真实换行（建议 git commit -F - <<'EOF'）；若需提及转义符请用反引号包裹，如 `\\n`"];
  }
  const errors = [];
  if (!headerPattern.test(rows[0])) {
    errors.push('标题须符合 Conventional Commits 且含中文，例如：fix(ai): 补全上下文窗口 或 chore: 更新忽略规则');
  }
  if (rows[0].endsWith('。') || rows[0].endsWith('.')) {
    errors.push('标题简述末尾不要加句号');
  }
  if (rows.length === 1) {
    return errors;
  }
  if (rows[1] !== '') {
    errors.push('标题后请空一行再写正文或脚注');
    return errors;
  }
  const blocks = rows.slice(2).join('\n').split('\n\n').map((block) => block.split('\n'));
  const lastBlock = blocks[blocks.length - 1];
  const hasTrailers = lastBlock.every((line) => trailerPattern.test(line));
  const bodyBlocks = hasTrailers ? blocks.slice(0, -1) : blocks;
  for (const block of bodyBlocks) {
    if (block.some((line) => !bulletPattern.test(line))) {
      errors.push("正文每点须以 '- ' 开头并包含中文；脚注（如 BREAKING CHANGE / Refs）放末尾并空一行");
      break;
    }
  }
  return errors;
}

function git(args, options = {}) {
  const result = spawnSync('git', args, { encoding: 'utf8', ...options });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(result.stderr.trim() || result.stdout.trim() || `git ${args[0]} 执行失败。`);
  }
  return result.stdout;
}

function hasGitRef(ref) {
  const result = spawnSync('git', ['rev-parse', '--verify', '-q', ref], { stdio: 'ignore' });
  return !result.error && result.status === 0;
}

function currentBranch(allowDetached = false) {
  const result = spawnSync('git', ['symbolic-ref', '--quiet', '--short', 'HEAD'], { encoding: 'utf8' });
  if (result.error) throw result.error;
  if (allowDetached && result.status === 1) return null;
  if (result.status !== 0) {
    throw new Error(result.stderr.trim() || '当前处于 detached HEAD；请先创建符合项目规范的任务分支。');
  }
  return result.stdout.trim();
}

function assertValid(errors) {
  if (errors.length) throw new Error(errors.join('\n'));
}

function commentPrefix() {
  for (const key of ['core.commentString', 'core.commentChar']) {
    const result = spawnSync('git', ['config', '--null', '--get', key], { encoding: 'utf8' });
    if (result.error) throw result.error;
    if (result.status === 1) continue;
    if (result.status !== 0) throw new Error(result.stderr.trim() || `无法读取 ${key}。`);
    const value = result.stdout.replace(/\0$/u, '');
    return { value, auto: key === 'core.commentChar' && value === 'auto' };
  }
  return { value: '#', auto: false };
}

function cleanCommitMessage(message) {
  const scissors = ' ------------------------ >8 ------------------------';
  const lines = message.replace(/\r\n?/gu, '\n').split('\n');
  const configured = commentPrefix();
  let prefix = configured.value;
  const args = [];
  if (configured.auto) {
    const marker = lines.find((line) => '#;@!$%^&|:'.includes(line[0]) && line.slice(1) === scissors);
    prefix = marker?.[0] ?? '#';
    args.push('-c', `core.commentChar=${prefix}`);
  }
  const cut = lines.findIndex((line) => line === prefix + scissors || /^# -+ >8 -+.*$/u.test(line));
  const input = (cut === -1 ? lines : lines.slice(0, cut)).join('\n');
  return git([...args, 'stripspace', '--strip-comments'], { input });
}

function main(args) {
  const [command, ...rest] = args;
  switch (command) {
    case 'branch':
      if (rest.length > 1) throw new Error('用法：pnpm check:branch [name]');
      assertValid(validateBranchName(rest[0] ?? currentBranch()));
      break;
    case 'commit-msg':
    case 'hook-commit-msg': {
      if (rest.length !== 1) throw new Error('用法：pnpm check:commit <message-file>');
      if (command === 'hook-commit-msg' && (hasGitRef('MERGE_HEAD') || hasGitRef('REVERT_HEAD'))) {
        break;
      }
      const message = readFileSync(rest[0], 'utf8');
      const cleaned = cleanCommitMessage(message);
      assertValid(validateCommitMessage(cleaned));
      // The committed message must match validation even with Git cleanup overrides.
      if (command === 'hook-commit-msg' && message !== cleaned) writeFileSync(rest[0], cleaned);
      break;
    }
    default:
      throw new Error('用法：git-workflow.mjs <branch [name] | commit-msg <file> | hook-commit-msg <file>>');
  }
}

if (process.argv[1] && realpathSync(resolve(process.argv[1])) === realpathSync(fileURLToPath(import.meta.url))) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
