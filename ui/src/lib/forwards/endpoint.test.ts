import assert from 'node:assert/strict';
import test from 'node:test';
import { canOpenInBrowser, copyableAddress } from './endpoint.ts';
import type { ForwardSpec, ForwardStatus } from '../ipc.ts';

function statusFor(spec: ForwardSpec, state: ForwardStatus['state'], boundPort: number): ForwardStatus {
  return {
    id: 'f1',
    host_id: 'h1',
    spec,
    state,
    bound_port: boundPort,
    active: 0,
    total: 0,
    error: null,
  };
}

test('normalizes wildcard and IPv6 local addresses for copying and browser open', () => {
  const wildcard: ForwardSpec = { kind: 'local', bind_host: '0.0.0.0', bind_port: 8080, dest_host: '127.0.0.1', dest_port: 80 };
  const running = statusFor(wildcard, 'running', 8080);
  assert.equal(copyableAddress(wildcard, running), '127.0.0.1:8080');
  assert.equal(canOpenInBrowser(wildcard, running), true);
  assert.equal(canOpenInBrowser(wildcard, statusFor(wildcard, 'stopped', 8080)), false);

  const ipv6: ForwardSpec = { kind: 'local', bind_host: '::', bind_port: 3000, dest_host: '127.0.0.1', dest_port: 3000 };
  const runningV6 = statusFor(ipv6, 'running', 3000);
  assert.equal(copyableAddress(ipv6, runningV6), '[::1]:3000');
  assert.equal(canOpenInBrowser(ipv6, runningV6), true);
});

test('formats dynamic and remote forwards without offering browser open', () => {
  const dynamic: ForwardSpec = { kind: 'dynamic', bind_host: '127.0.0.1', bind_port: 1080 };
  const runningDynamic = statusFor(dynamic, 'running', 1080);
  assert.equal(copyableAddress(dynamic, runningDynamic), 'socks5://127.0.0.1:1080');
  assert.equal(canOpenInBrowser(dynamic, runningDynamic), false);

  const remote: ForwardSpec = { kind: 'remote', bind_host: 'localhost', bind_port: 0, dest_host: '127.0.0.1', dest_port: 5173 };
  const runningRemote = statusFor(remote, 'running', 45123);
  assert.equal(copyableAddress(remote, runningRemote), 'localhost:45123');
  assert.equal(canOpenInBrowser(remote, runningRemote), false);
});
