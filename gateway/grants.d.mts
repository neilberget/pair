/** The two settings a grant is signed under. */
export interface GrantSettings {
  PILOT_ORIGIN: string
  STARTER_CREDENTIAL: string
}

/** The longest a creation grant may last: 30 days. */
export const MAX_CREATOR_MS: number

/**
 * The right to create rooms until `expiresMs`, as "<subject>.<expiresMs>.<tag>".
 * For the operator alone. A subject is 1 to 32 of a-z, 0-9 and "-", and
 * neither starts nor ends with "-".
 */
export function mintCreator(env: GrantSettings, subject: string, expiresMs: number, now?: number): string
export function verifyCreator(env: GrantSettings, grant: unknown, now?: number): { subject: string; expires: number } | null
export function mintJoin(env: GrantSettings, id: string, expires: number): string
export function verifyJoin(env: GrantSettings, id: string, grant: unknown, now?: number): boolean
export function wrapToken(env: GrantSettings, id: string, role: 'starter' | 'guest', raw: string): string
export function unwrapToken(env: GrantSettings, id: string, token: unknown): { role: 'starter' | 'guest'; raw: string } | null
