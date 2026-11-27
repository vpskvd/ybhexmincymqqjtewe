import { test, expect } from 'bun:test';
import { errorMessage, parseSubscriptionDays, remainingSubscriptionDays } from '../src/lib/preferences.ts';
import { withProgress } from '../src/lib/progress.ts';
import { canOpenGame, emptyChannel, friendlyFailure, usesChannelRelease } from '../src/lib/channel.ts';

test('outdated status disables installed games independently of subscription', () => {
  const channel = emptyChannel();
  expect(canOpenGame(true, channel.games.cs2)).toBe(true);
  channel.games.cs2.outdated = true;
  expect(canOpenGame(true, channel.games.cs2)).toBe(false);
  expect(canOpenGame(true, channel.games.csgo)).toBe(true);
  expect(canOpenGame(false, channel.games.csgo)).toBe(false);
});

test('the CS:GO update channel only overrides Gamesense', () => {
  const release = emptyChannel().games.csgo;
  expect(usesChannelRelease('csgo', release, 'v1')).toBe(false);
  release.download_url = 'https://example.invalid/payload.dll';
  expect(usesChannelRelease('csgo', release, 'v1')).toBe(false);
  expect(usesChannelRelease('csgo', release, 'v2')).toBe(false);
  release.software = '';
  expect(usesChannelRelease('csgo', release, 'v1')).toBe(false);
  release.software = 'v2';
  expect(usesChannelRelease('csgo', release, 'v1')).toBe(false);
  expect(usesChannelRelease('csgo', release, 'v2')).toBe(true);
});

test('launch errors have short readable messages without exposing service URLs', () => {
  expect(friendlyFailure('HTTP 403 rate limit exceeded for https://api.github.com/repos/x/y')).not.toContain('https://');
  expect(friendlyFailure('failed SHA256 verification')).toContain('verified');
  expect(friendlyFailure('request timed out')).toContain('in time');
  expect(friendlyFailure('OUTDATED')).toContain('outdated');
});

test('Rust errors retain their useful message', () => {
  expect(errorMessage({ type: 'Io', message: 'Access denied' })).toBe('Access denied');
  expect(errorMessage(new Error('Failed to save'))).toBe('Failed to save');
  expect(errorMessage('Offline')).toBe('Offline');
  expect(errorMessage(null)).not.toContain('[object Object]');
});

test('DLL replacement and native errors remain actionable', () => {
  expect(friendlyFailure('could not replace CS2 payload.dll; close CS2 completely and retry.')).toContain('Close CS2');
  expect(friendlyFailure('CS2 payload is already loaded')).toContain('Close CS2');
  expect(friendlyFailure('release v1.4.1 is missing payload.dll')).toContain('missing payload.dll');
  expect(friendlyFailure('failed to open cs2.exe: Access is denied. (os error 5)')).toContain('os error 5');
  expect(friendlyFailure('bad payload from https://example.com/binary')).not.toContain('https://');
});

test('subscription input rejects negative, decimal and mixed values', () => {
  for (const value of ['-1', '1.5', '10abc', '36501', '1e2', 'Infinity']) {
    expect(() => parseSubscriptionDays(value)).toThrow();
  }
  for (const value of ['', '0', ' lifetime ']) expect(parseSubscriptionDays(value)).toBe(0);
  expect(parseSubscriptionDays('36500')).toBe(36500);
});

test('subscription countdown survives closed launcher and preserves expired status', () => {
  const start = 1000;
  const end = start + 7 * 86400;
  expect(remainingSubscriptionDays(end, start)).toBe(7);
  expect(remainingSubscriptionDays(end, start + 86400)).toBe(6);
  expect(remainingSubscriptionDays(end, end - 1)).toBe(1);
  expect(remainingSubscriptionDays(end, end)).toBe(0);
  expect(remainingSubscriptionDays(end, end + 86400)).toBe(0);
  expect(remainingSubscriptionDays(null, end)).toBe(0);
});

test('failed operation cancels progress without scheduling more frames', async () => {
  const frames = new Map();
  let id = 0;
  const values = [];
  let reject;
  const operation = new Promise((_, fail) => { reject = fail; });
  const run = withProgress(() => operation, (value) => values.push(value), {
    now: () => 100,
    request: (fn) => { frames.set(++id, fn); return id; },
    cancel: (key) => frames.delete(key)
  });
  const staleCallback = frames.get(1);
  frames.delete(1);
  staleCallback();
  reject(new Error('download failed'));
  await expect(run).rejects.toThrow('download failed');
  expect(frames.size).toBe(0);
  const previousCount = values.length;
  staleCallback();
  expect(frames.size).toBe(0);
  expect(values.length).toBe(previousCount);
  expect(values).not.toContain(100);
});

test('successful operation reaches 100 and releases its animation frame', async () => {
  const cancelled = [];
  const values = [];
  expect(await withProgress(async () => 'ok', (value) => values.push(value), {
    now: () => 0, request: () => 42, cancel: (id) => cancelled.push(id)
  })).toBe('ok');
  expect(values.at(-1)).toBe(100);
  expect(cancelled).toEqual([42]);
});
