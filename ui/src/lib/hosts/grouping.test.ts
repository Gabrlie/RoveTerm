import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { HostEntry } from '../ipc';
import { existingHostGroups, filterHostGroups, groupHosts, hasNamedGroups } from './grouping.ts';

function makeHost(overrides: Partial<HostEntry> & { id: string; name: string }): HostEntry {
  return {
    group: null,
    hostname: `${overrides.name}.example.com`,
    port: 22,
    username: 'root',
    auth: { method: 'agent' },
    route: { kind: 'direct' },
    tags: [],
    created_at: 0,
    updated_at: 0,
    last_connected_at: null,
    os: null,
    has_secret: false,
    ...overrides,
  };
}

test('existingHostGroups deduplicates, trims, counts, and sorts alphabetically', () => {
  const groups = existingHostGroups([
    { group: 'Staging' },
    { group: null },
    { group: '  ' },
    { group: 'production' },
    { group: 'Staging ' },
    { group: 'Alpha' },
  ]);
  assert.deepEqual(groups, [
    { name: 'Alpha', count: 1 },
    { name: 'production', count: 1 },
    { name: 'Staging', count: 2 },
  ]);
});

test('filterHostGroups returns all groups for empty input and matches case-insensitively', () => {
  const groups = [
    { name: 'HomeLab', count: 2 },
    { name: 'Production', count: 5 },
    { name: 'Staging', count: 1 },
  ];
  assert.deepEqual(filterHostGroups(groups, ''), groups);
  assert.deepEqual(filterHostGroups(groups, '  pro '), [{ name: 'Production', count: 5 }]);
  assert.deepEqual(filterHostGroups(groups, 'lab'), [{ name: 'HomeLab', count: 2 }]);
});

test('groupHosts groups named groups alphabetically with ungrouped last and recent-first inside each group', () => {
  const hosts = [
    makeHost({ id: '1', name: 'loose-b', group: null, last_connected_at: 100 }),
    makeHost({ id: '2', name: 'prod-old', group: 'Prod', last_connected_at: 200 }),
    makeHost({ id: '3', name: 'prod-new', group: 'Prod', last_connected_at: 500 }),
    makeHost({ id: '4', name: 'dev-b', group: 'Dev', last_connected_at: null }),
    makeHost({ id: '5', name: 'dev-a', group: 'Dev', last_connected_at: null }),
    makeHost({ id: '6', name: 'loose-a', group: '  ', last_connected_at: 300 }),
  ];

  const sections = groupHosts(hosts, '');
  assert.equal(hasNamedGroups(sections), true);
  assert.deepEqual(sections.map((section) => section.group), ['Dev', 'Prod', null]);
  assert.deepEqual(sections[0]?.hosts.map((host) => host.id), ['5', '4']);
  assert.deepEqual(sections[1]?.hosts.map((host) => host.id), ['3', '2']);
  assert.deepEqual(sections[2]?.hosts.map((host) => host.id), ['6', '1']);
});

test('groupHosts reports no named groups when every host is ungrouped', () => {
  const hosts = [
    makeHost({ id: '1', name: 'beta' }),
    makeHost({ id: '2', name: 'alpha' }),
  ];
  const sections = groupHosts(hosts, '');
  assert.equal(hasNamedGroups(sections), false);
  assert.equal(sections.length, 1);
  assert.equal(sections[0]?.group, null);
  assert.deepEqual(sections[0]?.hosts.map((host) => host.name), ['alpha', 'beta']);
});

test('groupHosts matches search queries against group names, hostnames, and tags', () => {
  const hosts = [
    makeHost({ id: '1', name: 'web-1', group: 'Tokyo', tags: ['edge'] }),
    makeHost({ id: '2', name: 'db-1', group: 'Frankfurt', tags: ['postgres'] }),
  ];
  assert.deepEqual(groupHosts(hosts, 'tokyo').map((section) => section.group), ['Tokyo']);
  assert.deepEqual(groupHosts(hosts, 'postgres')[0]?.hosts.map((host) => host.id), ['2']);
  assert.deepEqual(groupHosts(hosts, 'nomatch'), []);
});
