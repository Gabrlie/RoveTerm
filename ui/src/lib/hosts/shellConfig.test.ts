import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildHostShellConfig, hasCustomShell, shellFormFromConfig } from './shellConfig.ts';

test('default shell form omits shell payload and reports no custom shell', () => {
  const form = shellFormFromConfig(undefined);
  assert.equal(hasCustomShell(form), false);
  const built = buildHostShellConfig(form);
  assert.deepEqual(built, { ok: true, config: undefined });
});

test('buildHostShellConfig drops blank env rows and normalizes defaults', () => {
  const form = shellFormFromConfig(undefined);
  form.startupCommand = '  cd /srv/app  ';
  form.env = [
    { name: '', value: '' },
    { name: ' APP_ENV ', value: 'prod' },
  ];
  form.envShellExport = true;
  form.encoding = 'GB18030';
  form.tmuxEnabled = true;
  form.tmuxSession = '  ';
  form.tmuxWindow = ' logs ';

  assert.equal(hasCustomShell(form), true);
  assert.deepEqual(buildHostShellConfig(form), {
    ok: true,
    config: {
      startup_command: 'cd /srv/app',
      env: [{ name: 'APP_ENV', value: 'prod' }],
      env_shell_export: true,
      encoding: 'gb18030',
      tmux: { enabled: true, session: 'main', window: 'logs' },
    },
  });
});

test('buildHostShellConfig rejects invalid or duplicate env names and invalid tmux names', () => {
  const emptyName = shellFormFromConfig(undefined);
  emptyName.env = [{ name: '', value: 'x' }];
  assert.deepEqual(buildHostShellConfig(emptyName), { ok: false, error: { kind: 'env_name_empty' } });

  const badName = shellFormFromConfig(undefined);
  badName.env = [{ name: '1BAD', value: 'x' }];
  assert.deepEqual(buildHostShellConfig(badName), { ok: false, error: { kind: 'env_name_invalid', name: '1BAD' } });

  const dup = shellFormFromConfig(undefined);
  dup.env = [
    { name: 'FOO', value: '1' },
    { name: ' FOO ', value: '2' },
  ];
  assert.deepEqual(buildHostShellConfig(dup), { ok: false, error: { kind: 'env_name_duplicate', name: 'FOO' } });

  const badTmux = shellFormFromConfig(undefined);
  badTmux.tmuxEnabled = true;
  badTmux.tmuxSession = 'work:1';
  assert.deepEqual(buildHostShellConfig(badTmux), { ok: false, error: { kind: 'tmux_name_invalid', value: 'work:1' } });
});
