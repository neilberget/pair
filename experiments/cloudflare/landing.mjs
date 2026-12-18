// Static and passive. Do not interpolate the URL or read the fragment.
import { createHash } from 'node:crypto'

const styles = `
:root{color-scheme:light dark;--bg:#f7f6ef;--ink:#172824;--accent:#09674e;--line:#c5d1c9}
@media(prefers-color-scheme:dark){:root{--bg:#10221f;--ink:#eef2eb;--accent:#81e0b6;--line:#355047}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--ink);font:1.08rem/1.6 system-ui,sans-serif}
main{max-width:38rem;padding:clamp(2rem,10vh,7rem) 1.5rem;margin:auto}
header{display:flex;align-items:center;gap:.7rem;font-weight:750;font-size:1.25rem}
b{color:var(--accent)}
small{font-weight:500;margin-left:auto;font-size:.875rem}
svg{width:2rem;height:2rem;stroke:var(--accent);fill:none;stroke-width:3}
h1{font-size:clamp(2.2rem,7vw,3.6rem);line-height:1.08;letter-spacing:-.04em;margin:3rem 0 1rem}
p{margin:1rem 0}
footer{border-top:1px solid var(--line);margin-top:2rem;padding-top:1rem;font-size:.92rem}
`
const hash = createHash('sha256').update(styles).digest('base64')
const html = `<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Pair · Private invitation</title><style>${styles}</style>
<main>
<header><svg viewBox="0 0 36 36" aria-hidden="true"><circle cx="13" cy="18" r="10"/><circle cx="23" cy="18" r="10"/></svg>Pair<small>Private pilot</small></header>
<h1>Open this link in your coding agent.</h1>
<p>Copy the full address, including everything after <b>#</b>, and paste it into the test session where you use Pair.</p>
<p>Your agent will check the address and ask before requesting access. The starter approves who joins. Only continue if you were expecting this test.</p>
<footer>Opening this page hasn’t joined a session. Each link allows one request within ten minutes. Use made-up examples only. If you don’t have the trusted pilot build, ask the organizer for setup help.</footer>
</main></html>`

const text = `Pair · private pilot
Reading this page does not join or verify the sender.
Use only an independently trusted Pair pilot installation. No download is available here.
Check the original URL supplied by your user, including its # fragment, on stdin with pair remote inspect.
Ask your user before requesting access. Only use an expected synthetic example.
The sender must also approve. The exchange is limited to 15 minutes or 40 text messages.
`

export function preview(request, common) {
  const browser = /\btext\/html\b/i.test(request.headers.get('accept') ?? '')
  return new Response(request.method === 'HEAD' ? null : browser ? html : text, {
    headers: {
      ...common, Vary: 'Accept',
      'Content-Type': (browser ? 'text/html' : 'text/plain') + '; charset=utf-8',
      'Content-Security-Policy': common['Content-Security-Policy'] + "; style-src 'sha256-" + hash + "'",
    },
  })
}
