// What every answer from the relay shares. Not part of the package's exports.
export const common = {
  'Cache-Control': 'no-store',
  'Content-Security-Policy': "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
  'Referrer-Policy': 'no-referrer',
  'X-Content-Type-Options': 'nosniff',
  'X-Robots-Tag': 'noindex, nofollow, noarchive',
  'Cross-Origin-Resource-Policy': 'same-origin',
}
export const refuse = status => Response.json({ error: 'Unavailable' }, { status, headers: common })

// Only this exact https origin, and never a query: nothing is read from one.
export const here = (url, env) => url.protocol === 'https:' && url.origin === env.PILOT_ORIGIN &&
  url.href === url.origin + url.pathname

// The parsed JSON body, or the refusal to send instead.
export async function readBody(request) {
  if (!/^application\/json(?:\s*;\s*charset=utf-8)?$/i.test(request.headers.get('content-type') ?? '')) {
    return refuse(415)
  }
  if (Number(request.headers.get('content-length')) > 8192) return refuse(413)
  if (!request.body) return refuse(400)
  const bytes = new Uint8Array(8192)
  let length = 0
  try {
    for await (const chunk of request.body) {
      if (chunk.length > bytes.length - length) return refuse(413)
      bytes.set(chunk, length)
      length += chunk.length
    }
    return JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes.subarray(0, length)))
  } catch {
    return refuse(400)
  }
}

// The whole binary body, as bytes, of at most `most` of them, or the refusal
// to send instead. A length declared too large is refused before reading.
export async function readBytes(request, most) {
  if (!/^application\/octet-stream$/i.test(request.headers.get('content-type') ?? '')) return refuse(415)
  if (Number(request.headers.get('content-length')) > most) return refuse(413)
  if (!request.body) return refuse(400)
  const chunks = []
  let length = 0
  try {
    for await (const chunk of request.body) {
      length += chunk.length
      if (length > most) return refuse(413)
      chunks.push(chunk)
    }
  } catch {
    return refuse(400)
  }
  const bytes = new Uint8Array(length)
  let at = 0
  for (const chunk of chunks) {
    bytes.set(chunk, at)
    at += chunk.length
  }
  return bytes
}
