export interface ParsedVersion {
  major: number
  minor: number
  patch: number
  prerelease: Array<number | string>
}

/**
 * Parses a strict ASCII SemVer string (`MAJOR.MINOR.PATCH` with optional
 * `-prerelease`, no leading zeros on numeric parts, no build metadata),
 * or returns null if malformed.
 */
export function parseVersion(value: unknown): ParsedVersion | null

/**
 * Compares two valid SemVer strings by SemVer 2.0.0 precedence.
 * Returns -1, 0, or 1. Throws a TypeError if either argument is malformed.
 */
export function compareVersions(a: string, b: string): -1 | 0 | 1

/**
 * Returns true if `offered` is a valid version string greater than or equal
 * to `minimum`. Throws a TypeError if `minimum` is malformed.
 */
export function meetsVersion(offered: unknown, minimum: string): boolean

/**
 * Checks a request's `Pair-Version` header against `minVersion`. Returns null
 * when `minVersion` is unset or empty, or when the client meets it; returns
 * a 503 Response if a non-empty `minVersion` is malformed; otherwise returns
 * 426 Upgrade Required with a `Pair-Min-Version` header.
 */
export function requireVersion(request: Request, minVersion?: string | null): Response | null
