import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { PortEntry, ProcessEntry } from '../ipc';
import {
  filterAndSortProcesses,
  filterPorts,
  formatCpuPercent,
  formatEndpoint,
  groupPortsByPid,
  uniqueListeningPorts,
} from './processes.ts';

function proc(overrides: Partial<ProcessEntry> & { pid: number; name: string }): ProcessEntry {
  return {
    ppid: 1,
    user: 'root',
    cpu_percent: 0,
    mem_percent: 0,
    rss_bytes: 0,
    threads: 1,
    state: 'S',
    elapsed: '01:00',
    cmdline: overrides.name,
    ...overrides,
  };
}

function port(overrides: Partial<PortEntry> & { local_port: number }): PortEntry {
  return {
    protocol: 'tcp',
    local_addr: '0.0.0.0',
    remote_addr: null,
    remote_port: null,
    state: 'LISTEN',
    pid: null,
    process_name: null,
    ...overrides,
  };
}

test('filterAndSortProcesses sorts by cpu, mem, pid, and name and matches bound ports', () => {
  const list = [
    proc({ pid: 200, name: 'nginx', cpu_percent: 4.5, rss_bytes: 30_000 }),
    proc({ pid: 50, name: 'postgres', cpu_percent: 12.2, rss_bytes: 200_000, user: 'postgres' }),
    proc({ pid: 100, name: 'caddy', cpu_percent: 1.0, rss_bytes: 500_000 }),
  ];
  const portsByPid = groupPortsByPid([
    port({ local_port: 8443, pid: 100, process_name: 'caddy' }),
  ]);

  assert.deepEqual(filterAndSortProcesses(list, '', 'cpu').map((p) => p.pid), [50, 200, 100]);
  assert.deepEqual(filterAndSortProcesses(list, '', 'mem').map((p) => p.pid), [100, 50, 200]);
  assert.deepEqual(filterAndSortProcesses(list, '', 'pid').map((p) => p.pid), [50, 100, 200]);
  assert.deepEqual(filterAndSortProcesses(list, '', 'name').map((p) => p.name), ['caddy', 'nginx', 'postgres']);
  assert.deepEqual(filterAndSortProcesses(list, '8443', 'cpu', portsByPid).map((p) => p.pid), [100]);
  assert.deepEqual(filterAndSortProcesses(list, 'postgres', 'cpu', portsByPid).map((p) => p.pid), [50]);
});

test('filterPorts filters by state category and query', () => {
  const ports = [
    port({ protocol: 'tcp', local_port: 22, state: 'LISTEN', pid: 400, process_name: 'sshd' }),
    port({ protocol: 'udp', local_port: 53, state: 'UNCONN', pid: 500, process_name: 'systemd-resolved' }),
    port({
      protocol: 'tcp6',
      local_addr: '::1',
      local_port: 5432,
      remote_addr: '::1',
      remote_port: 49152,
      state: 'ESTAB',
      pid: 600,
      process_name: 'postgres',
    }),
  ];

  assert.equal(filterPorts(ports, '', 'all').length, 3);
  assert.deepEqual(filterPorts(ports, '', 'listen').map((p) => p.local_port), [22, 53]);
  assert.deepEqual(filterPorts(ports, '', 'established').map((p) => p.local_port), [5432]);
  assert.deepEqual(filterPorts(ports, 'sshd', 'all').map((p) => p.pid), [400]);
  assert.deepEqual(filterPorts(ports, '49152', 'all').map((p) => p.local_port), [5432]);
});

test('formatEndpoint, formatCpuPercent, and uniqueListeningPorts normalize display values', () => {
  assert.equal(formatEndpoint('0.0.0.0', 80), '0.0.0.0:80');
  assert.equal(formatEndpoint('::', 443), '[::]:443');
  assert.equal(formatEndpoint('[::1]', 8080), '[::1]:8080');
  assert.equal(formatCpuPercent(0), '0.0%');
  assert.equal(formatCpuPercent(12.34), '12.3%');
  assert.equal(formatCpuPercent(142.6), '143%');

  const unique = uniqueListeningPorts([
    port({ protocol: 'tcp', local_port: 443, state: 'LISTEN' }),
    port({ protocol: 'tcp6', local_port: 443, state: 'LISTEN' }),
    port({ protocol: 'tcp', local_port: 80, state: 'LISTEN' }),
    port({ protocol: 'tcp', local_port: 54321, state: 'ESTAB' }),
  ]);
  assert.deepEqual(unique.map((p) => p.local_port), [80, 443]);
});
