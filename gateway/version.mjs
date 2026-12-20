// Strict SemVer parsing, comparison and minimum-version enforcement.
// Reusable by the relay and any host Worker (for example on /codes/*).
import { common, refuse } from './http.mjs'

const VERSION = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/
const DIGITS = /^[0-9]+$/
const NUMERIC = /^(?:0|[1-9][0-9]*)$/
const MAX_LENGTH = 64

export function parseVersion(value) {
  if (typeof value !== 'string' || value.length === 0 || value.length > MAX_LENGTH) return null
  const match = VERSION.exec(value)
  if (!match) return null
  const major = Number(match[1])
  const minor = Number(match[2])
  const patch = Number(match[3])
  if (!Number.isSafeInteger(major) || !Number.isSafeInteger(minor) || !Number.isSafeInteger(patch)) return null
  const prerelease = []
  if (match[4] !== undefined) {
    for (const part of match[4].split('.')) {
      if (DIGITS.test(part)) {
        if (!NUMERIC.test(part)) return null
        const number = Number(part)
        if (!Number.isSafeInteger(number)) return null
        prerelease.push(number)
      } else {
        prerelease.push(part)
      }
    }
  }
  return { major, minor, patch, prerelease }
}

function comparePart(a, b) {
  if (a === b) return 0
  const aNum = typeof a === 'number'
  const bNum = typeof b === 'number'
  if (aNum && bNum) return a < b ? -1 : 1
  if (aNum !== bNum) return aNum ? -1 : 1
  return a < b ? -1 : 1
}

function compareParsed(a, b) {
  for (const field of ['major', 'minor', 'patch']) {
    if (a[field] !== b[field]) return a[field] < b[field] ? -1 : 1
  }
  const ap = a.prerelease
  const bp = b.prerelease
  if (ap.length === 0 && bp.length === 0) return 0
  if (ap.length === 0) return 1
  if (bp.length === 0) return -1
  const shared = Math.min(ap.length, bp.length)
  for (let i = 0; i < shared; i++) {
    const diff = comparePart(ap[i], bp[i])
    if (diff !== 0) return diff
  }
  return ap.length === bp.length ? 0 : ap.length < bp.length ? -1 : 1
}

export function compareVersions(a, b) {
  const left = parseVersion(a)
  const right = parseVersion(b)
  if (!left || !right) throw new TypeError('Invalid version')
  return compareParsed(left, right)
}

export function meetsVersion(offered, minimum) {
  const min = parseVersion(minimum)
  if (!min) throw new TypeError('Invalid minimum version')
  const client = parseVersion(offered)
  return client !== null && compareParsed(client, min) >= 0
}

// Returns null if no minimum is set or the request's Pair-Version meets it,
// 503 if a non-empty minimum is malformed, or 426 Upgrade Required otherwise.
export function requireVersion(request, minVersion) {
  if (minVersion === undefined || minVersion === null || minVersion === '') return null
  const min = parseVersion(minVersion)
  if (!min) return refuse(503)
  const client = parseVersion(request.headers.get('pair-version'))
  if (client && compareParsed(client, min) >= 0) return null
  return Response.json(
    { error: 'Upgrade required', minVersion },
    { status: 426, headers: { ...common, 'Pair-Min-Version': minVersion } },
  )
}
