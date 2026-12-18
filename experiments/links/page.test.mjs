// node --test experiments/links/page.test.mjs
import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';

import { copyScript, page, remaining } from './page.mjs';

// Made-up values. No real invitation, session or person appears here.
const ID = 'A'.repeat(43);
const URL_ = `http://127.0.0.1:43210/join/${ID}`;
const NOW = Date.UTC(2030, 0, 15, 15, 30);
const open = (extra = {}) =>
  page({ url: URL_, expires: NOW + 9 * 60000, available: true, now: NOW, timeZone: 'UTC', ...extra });

// The words a person reads, without markup, styles or the head.
function prose(html) {
  return html
    .replace(/[\s\S]*<body>/, '')
    .replace(/<svg[\s\S]*?<\/svg>/g, '')
    .replace(/<p class="(url|txt)"[\s\S]*?<\/p>/g, '')
    .replace(/<time[\s\S]*?<\/time>/g, '')
    .replace(/<[^>]+>/g, ' ');
}

test('an open link shows the invitation, the expiry and the one step', () => {
  const html = open();
  assert.match(html, /^<!doctype html>\n<html lang="en">/);
  assert.match(html, /<h1>You’re invited to pair<\/h1>/);
  assert.ok(html.includes(`<p class="url" id="invite-url" translate="no">${URL_}</p>`));
  assert.match(html, /Open until <time datetime="2030-01-15T15:39:00.000Z">3:39\sPM today<\/time>/);
  assert.match(html, / · about 9 minutes left</);
  assert.match(html, /Paste the link into your coding agent/);
  for (const fact of ['Local preview', 'Node 22 or newer', 'trusted client source', 'No guest account', 'ask before joining', 'verified temporary client', 'Text only']) {
    assert.ok(html.includes(fact), fact);
  }
  assert.match(html, /Leave private data out of this test/);
});

test('agents are pointed at the plain text instructions', () => {
  const html = open();
  assert.ok(html.includes(`<a href="${URL_}.txt">Instructions for agents</a>`));
  assert.ok(html.includes(`<link rel="alternate" type="text/plain" href="${URL_}.txt" title="Instructions for agents">`));
  assert.match(html, /Read the plain text guide before joining/);
});

test('there is one copy button, one external script and no inline script or style attribute', () => {
  const html = open();
  assert.equal(html.match(/<button/g).length, 1);
  assert.ok(html.includes(`<button class="copy" type="button" data-copy="${URL_}" hidden>Copy link</button>`));
  assert.deepEqual(html.match(/<script[^>]*>/g), ['<script src="/copy.js" defer>']);
  assert.ok(html.includes('<script src="/copy.js" defer></script>'));
  assert.equal(html.match(/<style>/g).length, 1);
  assert.doesNotMatch(html, /\sstyle=/);
  assert.doesNotMatch(html, /\son[a-z]+=/);
  assert.doesNotMatch(html, /javascript:/i);
});

test('nothing is loaded from anywhere else and nothing joins by itself', () => {
  const html = open();
  const refs = [...html.matchAll(/\s(?:href|src|action)="([^"]*)"/g)].map((m) => m[1]);
  assert.deepEqual(refs.sort(), ['/copy.js', `${URL_}.txt`, `${URL_}.txt`]);
  assert.doesNotMatch(html, /<(form|iframe|img|input|meta http-equiv)/i);
  assert.doesNotMatch(html, /url\(|@import/);
  assert.doesNotMatch(copyScript, /fetch|XMLHttpRequest|sendBeacon|WebSocket|EventSource|location|\.submit\(|import\(/);
});

test('the prose has no colons or semicolons', () => {
  for (const html of [open(), page({ available: false })]) {
    assert.doesNotMatch(prose(html), /[:;]/);
  }
});

test('a link that is unavailable, expired or claimed gets the same page with nothing to give away', () => {
  const gone = page({ url: URL_, expires: NOW + 60000, available: false, now: NOW });
  const expired = page({ url: URL_, expires: NOW, available: true, now: NOW });
  const late = page({ url: URL_, expires: NOW - 1, available: true, now: NOW });
  assert.equal(expired, gone);
  assert.equal(late, gone);
  assert.match(gone, /<h1>This link is unavailable<\/h1>/);
  assert.match(gone, /Ask the person who shared it for a new link/);
  assert.ok(!gone.includes(ID));
  assert.ok(!gone.includes('127.0.0.1'));
  assert.doesNotMatch(gone, /<script|<button|<a |<time|data-expires/);
});

test('missing or strange input gets the unavailable page', () => {
  const gone = page({ available: false });
  assert.equal(page(), gone);
  assert.equal(page({ url: URL_, available: true, now: NOW }), gone);
  assert.equal(page({ url: URL_, expires: 'soon', available: true, now: NOW }), gone);
  for (const url of ['javascript:alert(1)', 'data:text/html,x', 'file:///etc/hosts', 'not a url', '', 7, null,
    'http://user:pw@127.0.0.1/join/x']) {
    assert.equal(page({ url, expires: NOW + 60000, available: true, now: NOW }), gone, String(url));
  }
});

test('the link is escaped wherever it appears', () => {
  const url = `http://127.0.0.1:43210/join/x?a="><script>alert(1)</script>&b='c'`;
  const html = open({ url });
  assert.ok(!html.includes('<script>alert'));
  assert.ok(html.includes('data-copy="http://127.0.0.1:43210/join/x?a=&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;&amp;b=&#39;c&#39;"'));
  assert.equal(html.match(/<script/g).length, 1);
});

test('the expiry reads well near and far', () => {
  assert.match(open({ expires: NOW + 20000 }), / · less than a minute left</);
  assert.match(open({ expires: NOW + 60000 }), / · about 1 minute left</);
  assert.match(open({ expires: NOW + 3 * 3600000 }), />6:30\sPM today<\/time><span data-remaining> · about 3 hours left</);
  assert.match(open({ expires: NOW + 20 * 3600000 }), />Wednesday, January 16 at 11:30\sAM<\/time>/);
  assert.equal(remaining(59 * 60000 + 40000), 'about 1 hour');
  assert.equal(remaining(72 * 3600000), 'about 3 days');
  // The same instant is another day in another place.
  assert.match(open({ expires: NOW + 9 * 3600000 }), />Wednesday, January 16 at 12:30\sAM<\/time>/);
  assert.match(open({ expires: NOW + 9 * 3600000, timeZone: 'Asia/Tokyo' }), />9:30\sAM today<\/time>/);
});

// A stand-in for the few parts of a browser that copy.js touches.
function browser({ clipboard, execCommand = () => false, expires = Date.now() + 600000 } = {}) {
  const el = (attrs = {}) => ({
    hidden: false,
    disabled: false,
    textContent: '',
    attrs,
    listeners: {},
    getAttribute(name) {
      return this.attrs[name] ?? null;
    },
    addEventListener(type, fn) {
      this.listeners[type] = fn;
    },
  });
  const nodes = {
    '[data-copy]': Object.assign(el({ 'data-copy': URL_ }), { hidden: true, textContent: 'Copy link' }),
    '[data-hint]': el(),
    '[data-status]': el(),
    '[data-expires]': el({ 'data-expires': String(expires) }),
    '[data-remaining]': el(),
  };
  const link = el();
  const selected = [];
  const context = {
    nodes,
    selected,
    document: {
      querySelector: (q) => nodes[q] ?? null,
      getElementById: (id) => (id === 'invite-url' ? link : null),
      createRange: () => ({ selectNodeContents: (node) => selected.push(node) }),
      execCommand,
    },
    navigator: { platform: 'MacIntel', clipboard },
    window: { getSelection: () => ({ removeAllRanges() {}, addRange() {} }) },
    setTimeout: () => 0,
    clearTimeout() {},
    setInterval: () => 0,
    clearInterval() {},
    Date,
  };
  vm.runInNewContext(copyScript, context);
  return context;
}

test('copy.js shows the button and copies the link', async () => {
  const written = [];
  const { nodes } = browser({ clipboard: { writeText: async (text) => void written.push(text) } });
  const button = nodes['[data-copy]'];
  assert.equal(button.hidden, false);
  assert.equal(nodes['[data-hint]'].hidden, true);
  assert.match(nodes['[data-remaining]'].textContent, /^ · about 10 minutes left$/);
  assert.deepEqual(written, []);

  button.listeners.click();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(written, [URL_]);
  assert.equal(button.textContent, 'Copied');
  assert.equal(nodes['[data-status]'].textContent, 'Link copied. Paste it into your coding agent.');
});

test('copy.js falls back when the clipboard is missing or refuses', async () => {
  const old = browser({ execCommand: (name) => name === 'copy' });
  old.nodes['[data-copy]'].listeners.click();
  assert.equal(old.selected.length, 1);
  assert.equal(old.nodes['[data-copy]'].textContent, 'Copied');

  const refused = browser({ clipboard: { writeText: () => Promise.reject(new Error('denied')) } });
  refused.nodes['[data-copy]'].listeners.click();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(refused.selected.length, 1);
  assert.equal(refused.nodes['[data-status]'].textContent, 'The link is selected. Press Command C to copy it.');
  assert.equal(refused.nodes['[data-copy]'].textContent, 'Copy link');
});

test('copy.js retires the button once the link has expired', () => {
  const { nodes } = browser({ expires: Date.now() - 1000 });
  assert.equal(nodes['[data-copy]'].disabled, true);
  assert.equal(nodes['[data-expires]'].textContent, 'This link has expired. Ask for a new one.');
});

test('copy.js does nothing on a page without the button', () => {
  const context = { document: { querySelector: () => null } };
  vm.runInNewContext(copyScript, context);
});
