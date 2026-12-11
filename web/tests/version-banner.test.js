// dayName, identityOf and distinctBuilds (web/results/common.js): the version banner's text under
// every results page's title. The rendered banner on every page is checked in results-pages.py.
import test from 'node:test';
import assert from 'node:assert/strict';
import { dayName, distinctBuilds, identityOf } from '../results/common.js';

test('a recorded date reads as a day; other text is kept', () => {
  assert.equal(dayName('2026-11-26 14:08 UTC'), '26 Nov 2026');
  assert.equal(dayName('2026-12-04'), '4 Dec 2026');
  assert.equal(dayName('last week'), 'last week');
  assert.equal(dayName(null), null);
});

test('a binary identity line gives its release and commit, and nothing it does not name', () => {
  assert.deepEqual(identityOf('nanocodec 0.7.0 ce89975ea47060eb5cb63f432e53411545c90e09'), { version: '0.7.0', commit: 'ce89975ea' });
  assert.deepEqual(identityOf('nanocodec ce89975ea4706'), { version: null, commit: null });
  assert.deepEqual(identityOf(undefined), { version: null, commit: null });
});

const build = { version: 'nanocodec 0.6.0', commit: '23c962d8b', date: '2026-11-26 14:08 UTC' };

test('one build on every machine and dataset is one entry, covering whole machines', () => {
  const groups = distinctBuilds([
    { ...build, machine: 'x86', part: 'ours' }, { ...build, machine: 'x86', part: 'VC-1K' }, { ...build, machine: 'Arm', part: 'ours' }]);
  assert.deepEqual(groups, [{ version: '0.6.0', commit: '23c962d8b', date: '2026-11-26 14:08 UTC', scopes: ['x86', 'Arm'] }]);
});

test('two datasets on one machine with different builds each name their dataset', () => {
  const groups = distinctBuilds([
    { ...build, machine: 'x86', part: 'ours' }, { ...build, version: '9.8.7', machine: 'x86', part: 'VC-1K' },
    { ...build, machine: 'Arm', part: 'ours' }, { ...build, machine: 'Arm', part: 'VC-1K' }]);
  assert.deepEqual(groups.map((g) => [g.version, g.scopes]), [['0.6.0', ['x86: ours', 'Arm']], ['9.8.7', ['x86: VC-1K']]]);
});

test('two machines with different builds each name their machine', () => {
  const groups = distinctBuilds([{ ...build, machine: 'x86' }, { ...build, commit: 'abcdef012', machine: 'Arm' }]);
  assert.deepEqual(groups.map((g) => [g.commit, g.scopes]), [['23c962d8b', ['x86']], ['abcdef012', ['Arm']]]);
});

test('a missing version stays missing: nothing is filled in', () => {
  assert.deepEqual(distinctBuilds([{ commit: 'ce89975ea', date: '2026-11-27' }]),
    [{ version: null, commit: 'ce89975ea', date: '2026-11-27', scopes: [] }]);
  assert.deepEqual(distinctBuilds([]), [{ version: null, commit: null, date: null, scopes: [] }]);
});
