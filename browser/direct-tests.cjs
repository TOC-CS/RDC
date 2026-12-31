'use strict';

// Run offline with node direct-tests.cjs [path/to/direct-browser.js].
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const vm = require('node:vm');

const file = process.argv[2] || join(__dirname, 'direct-browser.js');
const connect = vm.runInNewContext(readFileSync(file, 'utf8'), { URL }, { filename: file });
const page = 'https://example.org/thread/42?view=all';
const reel = 'https://www.facebook.com/reel/12345';
const busy = 'Tab 2 is already part of browser session 7';
const inspect = { readOnly: true, allowInspectionCopy: true };

// Each operation is recorded before any failure. A swallowed error cannot hide a retry.
function fixture(urls, failures = {}) {
  const rows = urls.map((url, i) => Object.freeze({ url, title: 'Example', id: String(i + 1) }));
  const events = [];
  function record(op, value) {
    events.push([op, value]);
    if (failures[op]) throw new Error(failures[op]);
  }
  function tab(id, initial) {
    let current = initial;
    return {
      id,
      async url() { return failures.redirect || current; },
      async goto(url) { record('goto', url); current = url; },
      async close() { record('close', id); },
      playwright: { async domSnapshot() { record('read', id); return 'heading "Example"'; } }
    };
  }
  const browser = {
    user: {
      async openTabs() { record('list'); return rows; },
      async claimTab(row) { record('claim', row); return tab(row.id, row.url); }
    },
    tabs: { async new() { record('new'); return tab('created', 'about:blank'); } }
  };
  const calls = op => events.filter(([name]) => name === op).map(([, value]) => value);
  return { browser, rows, calls };
}

function noCreation(f) {
  assert.equal(f.calls('new').length, 0);
  assert.deepEqual(f.calls('goto'), []);
  assert.deepEqual(f.calls('close'), []);
}

test('existing mode retains the original row and never changes a user tab', async () => {
  const f = fixture([page + '&more=1', page]);
  const result = await connect(f.browser, { url: page });
  assert.equal(result.status, 'ready');
  assert.equal(result.tab.id, f.rows[1].id);
  assert.equal(result.owned, false);
  assert.equal(f.calls('claim').length, 1);
  assert.equal(f.calls('claim')[0], f.rows[1]);
  noCreation(f);
});

test('a matching numeric Facebook reel ignores tracking tags and trailing slash', async () => {
  const f = fixture([reel + '0', reel + '/?utm_source=feed']);
  const result = await connect(f.browser, { url: reel + '?ref=watch', mode: 'existing' });
  assert.equal(result.status, 'ready');
  assert.equal(f.calls('claim')[0], f.rows[1]);
  noCreation(f);
});

for (const [label, wanted, candidate] of [
  ['generic query', page, page + '&more=1'],
  ['generic path', 'https://example.org/thread', 'https://example.org/thread/'],
  ['unrelated domain', reel, reel.replace('facebook.com', 'facebook.com.example.org')],
  ['untrusted subdomain', reel, reel.replace('www.', 'other.')],
  ['non-numeric reel', reel + 'a', reel + 'a?src=test'],
  ['different reel', reel, reel + '0'],
  ['other path', reel, reel + '/comments'],
  ['other origin', reel, reel.replace('.com/', '.com:8443/')],
  ['lookalike pattern', 'https://example.org/reel/1', 'https://example.org/reel/1?view=all']
]) {
  test('does not bind a different target for ' + label, async () => {
    const f = fixture([candidate]);
    assert.equal((await connect(f.browser, { url: wanted, ...inspect })).status, 'missing');
    assert.equal(f.calls('claim').length, 0);
    noCreation(f);
  });
}

test('a missing tab never implies consent to create one', async () => {
  const f = fixture([]);
  assert.equal((await connect(f.browser, { url: reel, ...inspect })).status, 'missing');
  noCreation(f);
});

test('duplicate reel identities are ambiguous even with inspection enabled', async () => {
  const f = fixture([reel, reel + '/?ref=example']);
  assert.equal((await connect(f.browser, { url: reel, ...inspect })).status, 'ambiguous');
  assert.equal(f.calls('claim').length, 0);
  noCreation(f);
});

for (const [label, url] of [
  ['plain HTTP', 'http://example.org/'],
  ['relative path', '/thread/42'],
  ['empty target', ''],
  ['embedded username', 'https://example@example.org/'],
  ['embedded password', 'https://example:sample@example.org/'],
  ['script scheme', 'javascript:void(0)']
]) {
  test('new tab refuses ' + label, async () => {
    const f = fixture([]);
    assert.equal((await connect(f.browser, { url, mode: 'new' })).status, 'invalid_target');
    assert.equal(f.calls('claim').length, 0);
    noCreation(f);
  });
}

for (const [label, url, flags] of [
  ['no flags', reel, {}],
  ['no copy permission', reel, { readOnly: true }],
  ['no read-only limit', reel, { allowInspectionCopy: true }],
  ['mutation', reel, { ...inspect, readOnly: false }],
  ['normal page', page, inspect],
  ['comment target', reel + '?comment_id=200', inspect],
  ['reply target', reel + '?ref=feed&reply_comment_id=400', inspect],
  ['alternate story', reel + '?story_fbid=100', inspect],
  ['anchor link', reel + '#comment', inspect]
]) {
  test('busy tab stays untouched with ' + label, async () => {
    const f = fixture([url], { claim: busy });
    const result = await connect(f.browser, { url, ...flags });
    assert.equal(result.status, 'busy');
    assert.equal(f.calls('claim').length, 1);
    noCreation(f);
  });
}

test('explicit inspection of a busy reel creates one clean read-only copy', async () => {
  const f = fixture([reel + '/?ref=feed'], { claim: busy });
  const result = await connect(f.browser, { url: reel + '?ref=example', ...inspect });
  assert.equal(result.status, 'ready');
  assert.equal(result.owned, true);
  assert.equal(result.inspectionOnly, true);
  assert.equal(f.calls('claim').length, 1);
  assert.equal(f.calls('new').length, 1);
  assert.deepEqual(f.calls('goto'), [reel]);
  assert.deepEqual(f.calls('close'), []);
});

test('a permission failure never triggers an alternate path', async () => {
  const f = fixture([reel], { claim: 'Permission denied' });
  assert.equal((await connect(f.browser, { url: reel, ...inspect })).status, 'permission_denied');
  assert.equal(f.calls('claim').length, 1);
  noCreation(f);
});

test('a disconnected browser does not launch another browser', async () => {
  const f = fixture([reel], { list: 'Browser disconnected' });
  assert.equal((await connect(f.browser, { url: reel, ...inspect })).status, 'unavailable');
  assert.equal(f.calls('claim').length, 0);
  noCreation(f);
});

test('recheck the tab after claiming it and leave any changed target untouched', async () => {
  const f = fixture([reel], { redirect: reel + '0' });
  assert.equal((await connect(f.browser, { url: reel, ...inspect })).status, 'target_changed');
  noCreation(f);
});

test('explicit new tab navigates once without reusing the existing one', async () => {
  const f = fixture([page]);
  const result = await connect(f.browser, { url: page, mode: 'new' });
  assert.equal(result.status, 'ready');
  assert.equal(result.owned, true);
  assert.equal(f.calls('claim').length, 0);
  assert.equal(f.calls('new').length, 1);
  assert.deepEqual(f.calls('goto'), [page]);
  assert.deepEqual(f.calls('close'), []);
});

for (const op of ['new', 'goto']) {
  test('no replay after lost ' + op + ' result', async () => {
    const f = fixture([page], { [op]: 'Timed out awaiting result' });
    const result = await connect(f.browser, { url: page, mode: 'new' });
    assert.equal(result.status, 'outcome_unknown');
    assert.equal(f.calls('new').length, 1);
    assert.equal(f.calls('goto').length, op === 'goto' ? 1 : 0);
    assert.equal(f.calls('claim').length, 0);
    assert.equal(f.calls('close').includes(f.rows[0].id), false);
  });
}

for (const request of [
  { readOnly: 'true' }, { allowInspectionCopy: 1 }, { mode: 'replace' }
]) {
  test('invalid ' + Object.keys(request)[0] + ' is rejected before claim', async () => {
    const f = fixture([reel], { claim: busy });
    const result = await connect(f.browser, { url: reel, ...inspect, ...request });
    assert.equal(result.status, 'invalid_target');
    assert.equal(f.calls('claim').length, 0);
    noCreation(f);
  });
}

test('an explicit refusal takes priority over a busy error', async () => {
  const f = fixture([reel], { claim: 'Access denied. ' + busy });
  assert.equal((await connect(f.browser, { url: reel, ...inspect })).status, 'permission_denied');
  noCreation(f);
});

test('a redirect of a new tab is never accepted as the original target', async () => {
  const f = fixture([], { redirect: 'https://example.org/sign-in' });
  const result = await connect(f.browser, { url: reel, mode: 'new' });
  assert.equal(result.status, 'target_changed');
  assert.equal(result.inspectionOnly, true);
  assert.equal(result.retrySafe, false);
  assert.equal(f.calls('new').length, 1);
  assert.deepEqual(f.calls('goto'), [reel]);
});

test('absent browser yields unavailable without a desktop dependency', async () => {
  assert.equal((await connect(undefined, { url: reel })).status, 'unavailable');
});

for (const [label, suffix] of [
  ['comment', '?comment_id=100'],
  ['reply', '?reply_comment_id=300'],
  ['encoded comment key', '?%63omment%5Fid=100'],
  ['unrecognized query', '?ref=feed&custom=2'],
  ['fragment', '#thread']
]) {
  test('generic reel does not claim a specific ' + label, async () => {
    const f = fixture([reel + suffix]);
    assert.equal((await connect(f.browser, { url: reel, ...inspect })).status, 'missing');
    assert.equal(f.calls('claim').length, 0);
    noCreation(f);
  });

  test('specific ' + label + ' does not claim a generic reel', async () => {
    const f = fixture([reel]);
    assert.equal((await connect(f.browser, { url: reel + suffix, ...inspect })).status, 'missing');
    assert.equal(f.calls('claim').length, 0);
    noCreation(f);
  });
}

test('an exact comment link selects the intended thread among sibling comments', async () => {
  const specific = reel + '?comment_id=100&reply_comment_id=300';
  const f = fixture([reel, reel + '?comment_id=100&reply_comment_id=301', specific]);
  const result = await connect(f.browser, { url: specific, readOnly: true });
  assert.equal(result.status, 'ready');
  assert.equal(result.inspectionOnly, true);
  assert.equal(f.calls('claim')[0], f.rows[2]);
  noCreation(f);
});

for (const [label, from, to] of [
  ['another comment', '?comment_id=100', '?comment_id=101'],
  ['a single comment', '', '?comment_id=101'],
  ['a different reply', '?reply_comment_id=300', '?reply_comment_id=301'],
  ['a generic reel', '?comment_id=100', '']
]) {
  test('recheck rejects redirection to ' + label + ' after a successful claim', async () => {
    const f = fixture([reel + from], { redirect: reel + to });
    const result = await connect(f.browser, { url: reel + from });
    assert.equal(result.status, 'target_changed');
    assert.equal(result.inspectionOnly, true);
    assert.equal(result.retrySafe, false);
    assert.equal(f.calls('claim').length, 1);
    noCreation(f);
  });
}

test('a busy encoded reply link cannot be stripped to create a copy', async () => {
  const url = reel + '?ref=feed&%72eply%5Fcomment_id=300';
  const f = fixture([url], { claim: busy });
  assert.equal((await connect(f.browser, { url, ...inspect })).status, 'busy');
  noCreation(f);
});

test('only recognized tracking keys may differ on a generic reel', async () => {
  const query = '?ref=feed&refsrc=watch&fbclid=sample&mibextid=sample&utm_source=link&utm_medium=video&utm_campaign=example';
  const f = fixture([reel + query]);
  assert.equal((await connect(f.browser, { url: reel })).status, 'ready');
  assert.equal(f.calls('claim')[0], f.rows[0]);
  noCreation(f);
});

test('inspection tab exposes no fill, navigate, click, reload, or user tab close', async () => {
  const f = fixture([page]);
  const result = await connect(f.browser, { url: page, readOnly:true });
  assert.deepEqual(Object.keys(result.tab).sort(), ['id','playwright','url']);
  assert.deepEqual(Object.keys(result.tab.playwright), ['domSnapshot']);
  assert.match(await result.tab.playwright.domSnapshot(), /Example/);
});

test('inspect only copy can close itself and never the original', async () => {
  const f = fixture([reel], {claim:busy});
  const result = await connect(f.browser, {url:reel,...inspect});
  assert.equal(result.tab.goto, undefined);
  assert.equal(result.tab.playwright.getByRole, undefined);
  await result.tab.close();
  assert.deepEqual(f.calls('close'), ['created']);
});

test('page change during inspection discards the old snapshot', async () => {
  const f = fixture([reel]);
  let current = reel;
  f.browser.user.claimTab = async () => ({
    id:'1',url:async () => current,
    playwright:{domSnapshot: async () => {current = page;return 'wrong page';}}
  });
  const result = await connect(f.browser, {url:reel,readOnly:true});
  await assert.rejects(result.tab.playwright.domSnapshot(), /target_changed/);
});
