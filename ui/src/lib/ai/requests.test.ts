import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  alternateBusyMode,
  canSendPrompt,
  isAlternateBusySubmitKey,
  requestForSend,
  resolveComposerSubmit,
} from './requests.ts';

test('retry preserves the original text and request ID', () => {
  const original = requestForSend(null, 'inspect hosts', false, () => 'request-1');
  const retry = requestForSend(original, 'replacement text', true, () => { throw new Error('a retry must not create an ID'); });
  assert.equal(retry, original);
  assert.deepEqual(retry, { id: 'request-1', text: 'inspect hosts' });
  const next = requestForSend(original, 'apply update', false, () => 'request-2');
  assert.deepEqual(next, { id: 'request-2', text: 'apply update' });
  assert.deepEqual(original, { id: 'request-1', text: 'inspect hosts' });
});

test('only an active or starting lead prevents sending a prompt', () => {
  assert.equal(canSendPrompt(false, false), true);
  assert.equal(canSendPrompt(true, false), false);
  assert.equal(canSendPrompt(false, true), false);
  assert.equal(canSendPrompt(true, true), false);
});

test('composer submit routes idle prompts to send and busy prompts to default or overridden delivery mode', () => {
  assert.equal(alternateBusyMode('queue'), 'steer');
  assert.equal(alternateBusyMode('steer'), 'queue');

  assert.deepEqual(
    resolveComposerSubmit({
      text: 'check disk',
      hasAgent: true,
      hasSession: false,
      busy: false,
      starting: false,
      defaultBusyMode: 'queue',
    }),
    { action: 'send' },
  );

  assert.deepEqual(
    resolveComposerSubmit({
      text: 'check logs next',
      hasAgent: true,
      hasSession: true,
      busy: true,
      starting: false,
      defaultBusyMode: 'queue',
    }),
    { action: 'enqueue', mode: 'queue' },
  );

  assert.deepEqual(
    resolveComposerSubmit({
      text: 'stop checking /tmp, check /var instead',
      hasAgent: true,
      hasSession: true,
      busy: true,
      starting: false,
      defaultBusyMode: 'queue',
      overrideMode: 'steer',
    }),
    { action: 'enqueue', mode: 'steer' },
  );

  assert.deepEqual(
    resolveComposerSubmit({
      text: 'default steer mode',
      hasAgent: true,
      hasSession: true,
      busy: true,
      starting: false,
      defaultBusyMode: 'steer',
    }),
    { action: 'enqueue', mode: 'steer' },
  );

  assert.deepEqual(
    resolveComposerSubmit({
      text: 'session not started yet',
      hasAgent: true,
      hasSession: false,
      busy: true,
      starting: false,
      defaultBusyMode: 'queue',
    }),
    { action: 'none' },
  );
});

test('alternate busy submit key matches Ctrl+Enter and Cmd+Enter on desktop only', () => {
  assert.equal(isAlternateBusySubmitKey({ key: 'Enter', ctrlKey: true, metaKey: false, shiftKey: false, isComposing: false }, false), true);
  assert.equal(isAlternateBusySubmitKey({ key: 'Enter', ctrlKey: false, metaKey: true, shiftKey: false, isComposing: false }, false), true);
  assert.equal(isAlternateBusySubmitKey({ key: 'Enter', ctrlKey: false, metaKey: false, shiftKey: false, isComposing: false }, false), false);
  assert.equal(isAlternateBusySubmitKey({ key: 'Enter', ctrlKey: true, metaKey: false, shiftKey: true, isComposing: false }, false), false);
  assert.equal(isAlternateBusySubmitKey({ key: 'Enter', ctrlKey: true, metaKey: false, shiftKey: false, isComposing: true }, false), false);
  assert.equal(isAlternateBusySubmitKey({ key: 'Enter', ctrlKey: true, metaKey: false, shiftKey: false, isComposing: false }, true), false);
});
