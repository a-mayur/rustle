import assert from 'node:assert/strict';
import { test } from 'node:test';
import { duration, eta, fileType, isHttpUrl, nameFromUrl, percent, size } from './format.js';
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

test('url helpers', () => {
  assert.equal(nameFromUrl('https://x.org/a/my%20file.iso?x=1'), 'my file.iso');
  assert.equal(nameFromUrl('https://x.org/%E0%A4%A'), '%E0%A4%A');
  assert.equal(nameFromUrl('nope'), '');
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
