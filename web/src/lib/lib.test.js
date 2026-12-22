import assert from 'node:assert/strict';
import { test } from 'node:test';
import { duration, eta, fileType, info, isHttpUrl, linkNote, nameFromUrl, percent, size } from './format.js';
import { SegmentTracker } from './tracker.js';

test('formats', () => {
  assert.equal(size(999), '999 B');
  assert.equal(size(1_500_000), '1.5 MB');
  assert.equal(duration(Infinity), '—');
  assert.equal(duration(59.2), '1 min 0 s');
  assert.equal(duration(7500), '2 h 5 min');
  assert.equal(eta({ total: 100, downloaded: 50, speed: 10 }), 5);
  assert.equal(eta({ total: null, downloaded: 50, speed: 10 }), Infinity);
  assert.equal(percent({ status: 'running', total: 200, downloaded: 50 }), 25);
  assert.equal(percent({ status: 'running', total: null, downloaded: 50 }), null);
});

test('a download says what it waits for', () => {
  const job = { status: 'running', total: 100, downloaded: 50, speed: 10, active_connections: 1, error: null };
  assert.equal(info(job), '50 B of 100 B · 10 B/s · 5 s left');
  assert.equal(info({ ...job, speed: 0 }), '50 B of 100 B · 0 B/s');
  assert.equal(info({ ...job, speed: 0, active_connections: 0 }), '50 B of 100 B · Waiting for a connection');
  assert.equal(info({ ...job, speed: 0, error: 'refused' }), '50 B of 100 B · Waiting for the server');
  assert.equal(info({ ...job, status: 'paused' }), 'Paused · 50 B of 100 B');
  assert.equal(info({ ...job, status: 'failed', error: 'HTTP 404' }), 'Failed · HTTP 404');
  assert.equal(info({ ...job, status: 'done' }), '100 B');
});

test('the link check promises only what the server can do', () => {
  assert.equal(linkNote({ ranges: true, resumable: true }), 'Parallel connections and resume work');
  assert.equal(linkNote({ ranges: true, resumable: false }), 'Parallel connections, cannot resume');
  assert.equal(linkNote({ ranges: false, resumable: false }), 'One connection, cannot resume');
});

test('url helpers', () => {
  assert.equal(nameFromUrl('https://x.org/a/my%20file.iso?x=1'), 'my file.iso');
  // The same cases as file_name_from_url in rustle-core: the server decides the name.
  assert.equal(nameFromUrl('https://x.org/a/file.iso/'), 'file.iso');
  for (const bad of ['https://x.org/', 'https://x.org/%2e%2e%2fx', 'https://x.org/a%5Cb', 'https://x.org/%E0%A4%A', 'nope']) {
    assert.equal(nameFromUrl(bad), '', bad);
  }
  assert.ok(isHttpUrl('http://x/f') && !isHttpUrl('ftp://x/f') && !isHttpUrl('x'));
  assert.equal(fileType('a.tar.gz'), 'GZ');
  assert.equal(fileType('README'), 'FILE');
  assert.equal(fileType('.hidden'), 'FILE');
});

test('segment speed and color survive a split', () => {
  const t = new SegmentTracker();
  const job = (segments) => [{ id: 1, segments }];
  t.update(job([{ start: 0, end: 100, pos: 0 }, { start: 100, end: 200, pos: 100 }]), 0);
  const s = t
    .update(
      job([
        { start: 0, end: 50, pos: 20 },
        { start: 50, end: 100, pos: 50 },
        { start: 100, end: 200, pos: 140 },
      ]),
      2000,
    )
    .get(1);
  assert.deepEqual(s.map((x) => x.speed), [10, 0, 20]);
  assert.deepEqual(s.map((x) => x.color), [1, 3, 2]);
});
