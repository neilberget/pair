// The page a person sees when they open a share link in a browser instead of
// pasting it into their coding agent. Local demo only.
//
// page() is a pure function that returns a whole HTML document. The only
// script is copyScript, which the server serves as /copy.js, so the page
// works under a Content-Security-Policy without inline scripts. It has one
// inline <style> block and no style attributes. Nothing here makes a request.

const UNSAFE = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };

function esc(value) {
  return String(value).replace(/[&<>"']/g, (c) => UNSAFE[c]);
}

// How long is left, in words. Also sent to the browser inside copyScript, so
// it must not use anything outside its own body.
export function remaining(ms) {
  if (ms < 60000) return 'less than a minute';
  const minutes = Math.round(ms / 60000);
  if (minutes < 60) return 'about ' + minutes + (minutes === 1 ? ' minute' : ' minutes');
  const hours = Math.round(minutes / 60);
  if (hours < 48) return 'about ' + hours + (hours === 1 ? ' hour' : ' hours');
  return 'about ' + Math.round(hours / 24) + ' days';
}

// "3:42 PM today" or "Friday, December 18 at 3:42 PM".
function clock(expires, now, timeZone) {
  const day = new Intl.DateTimeFormat('en-CA', { timeZone, dateStyle: 'short' });
  const time = new Intl.DateTimeFormat('en-US', { timeZone, hour: 'numeric', minute: '2-digit' }).format(expires);
  if (day.format(expires) === day.format(now)) return `${time} today`;
  const date = new Intl.DateTimeFormat('en-US', { timeZone, weekday: 'long', month: 'long', day: 'numeric' });
  return `${date.format(expires)} at ${time}`;
}

// Only a plain http(s) link is ever shown or linked. Anything else gets the
// unavailable page.
function shareable(url) {
  if (typeof url !== 'string' || url.length > 2048) return false;
  try {
    const parsed = new URL(url);
    return (parsed.protocol === 'http:' || parsed.protocol === 'https:') && !parsed.username && !parsed.password;
  } catch {
    return false;
  }
}

// Two speech bubbles. One holds a prompt, the other is mid-reply.
const MARK = `<svg class="mark" viewBox="0 0 52 50" width="44" height="42" aria-hidden="true" focusable="false">
<path class="m-a" d="M11 5h14a7 7 0 0 1 7 7v8a7 7 0 0 1-7 7H14l-6 5v-6.1A7 7 0 0 1 4 20v-8a7 7 0 0 1 7-7z"/>
<path class="m-line" d="M10 9.5l4.5 4-4.5 4M17 17.5h4"/>
<path class="m-b" transform="translate(52 14) scale(-1 1)" d="M11 5h14a7 7 0 0 1 7 7v8a7 7 0 0 1-7 7H14l-6 5v-6.1A7 7 0 0 1 4 20v-8a7 7 0 0 1 7-7z"/>
<circle class="m-dot" cx="28" cy="30" r="1.9"/><circle class="m-dot" cx="34" cy="30" r="1.9"/><circle class="m-dot" cx="40" cy="30" r="1.9"/>
</svg>`;

const STYLE = `
:root{color-scheme:light dark;--bg:#f4f0e6;--surface:#fffdf7;--ink:#1b1915;--muted:#5d574c;--line:#dcd4c2;--a:#d6452a;--b:#1d4f7a;--on-ink:#fbf8f1;--focus:#1d4f7a;
--serif:ui-serif,"New York","Iowan Old Style","Palatino Linotype",Palatino,Georgia,serif;
--sans:system-ui,-apple-system,"Segoe UI",Roboto,"Helvetica Neue",sans-serif;
--mono:ui-monospace,"SF Mono",SFMono-Regular,Menlo,Consolas,"Liberation Mono",monospace}
@media (prefers-color-scheme:dark){:root{--bg:#14130f;--surface:#1d1b16;--ink:#f2ecdf;--muted:#aaa293;--line:#353128;--a:#ff7b5c;--b:#86b7e8;--on-ink:#14130f;--focus:#86b7e8}}
*,*::before,*::after{box-sizing:border-box}
[hidden]{display:none!important}
html{-webkit-text-size-adjust:100%;text-size-adjust:100%}
body{margin:0;background:var(--bg);color:var(--ink);font:400 1.0625rem/1.55 var(--sans);-webkit-font-smoothing:antialiased}
.wrap{max-width:40rem;margin:0 auto;padding:clamp(1.5rem,5vw,3rem) clamp(1.25rem,5vw,2rem) 3rem}
.top{display:flex;align-items:center;justify-content:space-between;gap:1rem;margin-bottom:clamp(2rem,7vw,3.75rem)}
.brand{display:flex;align-items:center;gap:.6rem;margin:0;font:600 1.625rem/1 var(--serif);letter-spacing:-.01em}
.mark{display:block;flex:none}
.m-a{fill:var(--a)}
.m-b{fill:var(--b);stroke:var(--bg);stroke-width:3;paint-order:stroke}
.m-line{fill:none;stroke:var(--bg);stroke-width:2.4;stroke-linecap:round;stroke-linejoin:round}
.m-dot{fill:var(--bg)}
.chip,.label{font:600 .6875rem/1.2 var(--mono);letter-spacing:.1em;text-transform:uppercase;color:var(--muted)}
.chip{margin:0;padding:.4rem .75rem;border:1px solid var(--line);border-radius:999px;white-space:nowrap}
.label{margin:0 0 .7rem}
h1{margin:0 0 1rem;font:600 clamp(2.5rem,7.5vw,3.35rem)/1.02 var(--serif);letter-spacing:-.025em;text-wrap:balance}
.lede{margin:0;max-width:31rem;font-size:1.1875rem;line-height:1.5;color:var(--muted);text-wrap:pretty}
section{margin-top:1.75rem}
section p{margin:0}
.invite{margin-top:1.6rem;padding:clamp(1rem,4vw,1.375rem);background:var(--surface);border:1px solid var(--line);border-radius:1rem;box-shadow:0 1px 0 var(--line)}
.url{padding:.8rem .9rem;background:var(--bg);border:1px dashed var(--line);border-radius:.6rem;font:400 .9375rem/1.5 var(--mono);overflow-wrap:anywhere;-webkit-user-select:all;user-select:all}
.actions{display:flex;flex-wrap:wrap;align-items:center;gap:.6rem 1rem;margin-top:1rem}
.copy{appearance:none;min-height:2.75rem;padding:.7rem 1.25rem;border:0;border-radius:.6rem;background:var(--ink);color:var(--on-ink);font:600 1rem/1 var(--sans);cursor:pointer}
.copy:hover{background:color-mix(in srgb,var(--ink) 86%,var(--a))}
.copy:active{transform:translateY(1px)}
.copy:disabled{opacity:.45;cursor:not-allowed}
:focus-visible{outline:3px solid var(--focus);outline-offset:3px;border-radius:.3rem}
.status,.hint,.expiry,.scope,.agents{font-size:.9375rem;color:var(--muted)}
.expiry{margin-top:1rem;padding-top:.9rem;border-top:1px solid var(--line)}
.expiry time{color:var(--ink);font-weight:600}
.agents{border-top:1px solid var(--line);padding-top:1.15rem}
.agents a{color:var(--b);font-weight:600;text-underline-offset:.22rem}
.agents a:hover{color:var(--a)}
.scope strong{font-weight:600;color:var(--ink)}
.scope p+p{margin-top:.4rem}
.gone h1{font-size:clamp(2.1rem,8vw,3rem)}
.gone .lede+.lede{margin-top:1rem}

@media (prefers-reduced-motion:no-preference){.copy{transition:background-color .15s ease,transform .05s ease}}
`.trim();

function shell({ title, body, head = '' }) {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex, nofollow">
<meta name="referrer" content="no-referrer">
<title>${esc(title)}</title>
${head}<style>${STYLE}</style>
</head>
<body>
<div class="wrap">
<header class="top">
<p class="brand">${MARK}<span>Pair</span></p>
<p class="chip">Local preview</p>
</header>
${body}
</div>
</body>
</html>
`;
}

// Says nothing about why, and never repeats the link.
function unavailable() {
  return shell({
    title: 'Link unavailable · Pair',
    body: `<main class="gone">
<h1>This link is unavailable</h1>
<p class="lede">It may have expired or already been used. Ask the person who shared it for a new link.</p>
</main>`,
  });
}

export function page({ url, expires, available, now = Date.now(), timeZone } = {}) {
  if (!available || !shareable(url) || !Number.isFinite(expires) || expires <= now) return unavailable();

  const link = esc(url);
  const txt = esc(`${url}.txt`);
  return shell({
    title: 'You’re invited to pair · Pair',
    head: `<link rel="alternate" type="text/plain" href="${txt}" title="Instructions for agents">
<script src="/copy.js" defer></script>
`,
    body: `<main>
<h1>You’re invited to pair</h1>
<p class="lede">Paste the link into your coding agent on this computer. It will ask before joining and can get a verified temporary client if needed.</p>

<section class="invite" aria-labelledby="invite-label">
<h2 class="label" id="invite-label">Your invitation link</h2>
<p class="url" id="invite-url" translate="no">${link}</p>
<div class="actions">
<button class="copy" type="button" data-copy="${link}" hidden>Copy link</button>
<p class="hint" data-hint>Click the link to select it, then copy it.</p>
<p class="status" role="status" data-status></p>
</div>
<p class="expiry" data-expires="${Number(expires)}">Open until <time datetime="${new Date(expires).toISOString()}">${esc(clock(expires, now, timeZone))}</time><span data-remaining> · ${remaining(expires - now)} left</span></p>
</section>

<section class="scope" aria-label="What you share">
<p><strong>Text only</strong> · Up to 15 minutes or 40 messages. Either person can end the pair. Leave private data out of this test.</p>
<p>Requires Node 22 or newer and a trusted client source. No guest account needed.</p>
</section>

<section class="agents" aria-label="Agent guide">
<a href="${txt}">Instructions for agents</a> · Read the plain text guide before joining.
</section>
</main>`,
  });
}

// Runs in the browser. Kept as a real function so it is parsed and linted
// with the rest of the module, then shipped as text.
function client() {
  const button = document.querySelector('[data-copy]');
  if (!button) return;
  const link = document.getElementById('invite-url');
  const hint = document.querySelector('[data-hint]');
  const status = document.querySelector('[data-status]');
  const expiry = document.querySelector('[data-expires]');
  const left = document.querySelector('[data-remaining]');
  let reset;

  function say(text) {
    if (status) status.textContent = text;
  }

  function copied() {
    button.textContent = 'Copied';
    say('Link copied. Paste it into your coding agent.');
    clearTimeout(reset);
    reset = setTimeout(() => {
      button.textContent = 'Copy link';
    }, 2500);
  }

  // Without the Clipboard API, select the link and try the older command.
  // If that fails too, leave it selected so one keypress copies it.
  function fallback() {
    const selection = window.getSelection();
    const range = document.createRange();
    range.selectNodeContents(link);
    selection.removeAllRanges();
    selection.addRange(range);
    let done = false;
    try {
      done = document.execCommand('copy');
    } catch {
      done = false;
    }
    if (done) {
      selection.removeAllRanges();
      copied();
    } else {
      const mac = /Mac|iPhone|iPad/.test(navigator.platform || '');
      say('The link is selected. Press ' + (mac ? 'Command C' : 'Control C') + ' to copy it.');
    }
  }

  button.addEventListener('click', () => {
    const text = button.getAttribute('data-copy');
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(copied, fallback);
    } else {
      fallback();
    }
  });

  button.hidden = false;
  if (hint) hint.hidden = true;

  // Keeps the time left current. It reads the clock and nothing else.
  const expires = Number(expiry && expiry.getAttribute('data-expires'));
  if (!expires) return;
  let timer;
  function tick() {
    const ms = expires - Date.now();
    if (ms > 0) {
      if (left) left.textContent = ' · ' + remaining(ms) + ' left';
      return;
    }
    clearInterval(timer);
    clearTimeout(reset);
    button.textContent = 'Copy link';
    button.disabled = true;
    say('');
    expiry.textContent = 'This link has expired. Ask for a new one.';
  }
  timer = setInterval(tick, 15000);
  tick();
}

export const copyScript = `(() => {
'use strict';
${remaining}
(${client})();
})();
`;
