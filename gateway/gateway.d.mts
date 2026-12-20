// The whole of what a host Worker may use. README.md shows it in place.
import { DurableObject } from 'cloudflare:workers'

/** What the relay reads from its environment. A host adds its own bindings. */
export interface GatewayEnv {
  /** The Durable Object namespace of the host's exported PairRoom class. */
  ROOMS: DurableObjectNamespace<PairRoom>
  /** The exact https origin clients are given, with no trailing slash. */
  PILOT_ORIGIN: string
  /** 32 random bytes as unpadded base64url. Signs every grant and token. */
  STARTER_CREDENTIAL: string
  /** Optional minimum client version (SemVer, e.g. "0.8.0") required on new invites and joins. */
  MIN_PAIR_VERSION?: string
}

export type Phase = 'open' | 'pending' | 'connected' | 'ended'

/**
 * Who signed in on each side of a room, as the host's own `authenticate`
 * named them. Null for a side that did not: a starter with a creation grant,
 * or a guest who showed no token.
 */
export interface RoomUsers {
  starter: string | null
  guest: string | null
}

/**
 * How long and how much one room may run. Each is a whole number, kept
 * within the relay's bounds: a link from 1 minute to 2 hours, a session
 * from 1 minute to 4 hours, 1 to 200 messages.
 */
export interface RoomLimits {
  /** How long the link takes its one request. 30 minutes unless given. */
  linkTtlMs: number
  /** How long the session runs from its acceptance. 60 minutes unless given. */
  sessionTtlMs: number
  /** How many messages both sides may send between them. 100 unless given. */
  maxMessages: number
}

/** What a host gives relay(). Every part is optional. */
export interface RelayHooks {
  /**
   * Whose sign-in token this is, or null if it is unknown or revoked. Called
   * for an invite whose bearer is not a creation grant, and for a join that
   * shows a token in its `Pair-Identity` header. It is asked every time, so
   * a revoked token stops working at once. `user` must be 1 to 32 of
   * A-Z, a-z, 0-9, ".", "_" and "-", starting with a letter or digit, or it
   * counts as null. What this throws becomes a 503.
   */
  authenticate?(token: string): { user: string } | null | Promise<{ user: string } | null>
  /**
   * What a new room may have. Called once for each invite that passed its
   * credential check, with the signed-in starter's name as `user`, or null
   * for a creation grant, whose subject is `subject` either way. Any limit
   * left out, or not a whole number, is the relay's own. The room gets no
   * more than older clients assume (10 minutes, 15 minutes, 40 messages)
   * unless both of its clients say that they read their limits from the
   * relay. What this throws becomes a 503, and no room is made.
   */
  limits?(starter: { user: string | null, subject: string }):
    Partial<RoomLimits> | null | undefined | Promise<Partial<RoomLimits> | null | undefined>
  /**
   * Optional minimum client version (SemVer, e.g. "0.8.0") required on new
   * invites and joins (`POST /v2/invite` and `POST /v2/:id/join`). Takes
   * precedence over `env.MIN_PAIR_VERSION` when provided. Leave unset or empty
   * to allow any client. A non-empty malformed value fails closed with 503.
   */
  minVersion?: string | null
}

/**
 * One change to one room. Metadata only: never a message, key, proof or token.
 * A file's upload is no event, and the message that names a file is a `send`.
 */
export interface RoomEvent {
  type: 'invite' | 'join' | 'accept' | 'send' | 'end'
  /** The room's ID: the 43 characters in its link's path. */
  room: string
  /** Milliseconds since 1970. For an end by expiry, when the time ran out. */
  at: number
  phase: Phase
  /** The phase before this change, or null for an invite. */
  was: Exclude<Phase, 'ended'> | null
  /** How many messages the room holds. */
  messages: number
  /** How many it may hold. A join by an older client can bring it down to 40. */
  maxMessages: number
  /** When the room ends if nothing else happens. Absent on an end. */
  expires?: number
  /** On an invite: the subject of the creation grant that made the room, or the signed-in starter's name. */
  subject?: string
  /** On every event of a room where a side signed in, or that takes signed-in guests only. */
  users?: RoomUsers
  /** On a join: the name the guest gave. Nothing verifies it. */
  guest?: string
  /** On an end: who ended it. */
  by?: 'starter' | 'guest' | 'host' | 'expiry'
}

/**
 * Export a subclass of this from the host Worker and bind it as ROOMS. A room
 * that takes files keeps their ciphertext in its own SQLite table,
 * `file_chunks`, until it is no longer connected. A subclass leaves that
 * table alone.
 */
export class PairRoom<Env extends GatewayEnv = GatewayEnv> extends DurableObject<Env> {
  /**
   * Override to learn of changes. Runs after each is stored, and the relay's
   * answer waits for it. What it throws is dropped.
   */
  observe(event: RoomEvent): void | Promise<void>
}

/**
 * The answer to a request under /v2/ or /join/, or null for any other path.
 * With no hooks the relay knows nobody by name, gives every room its own
 * limits and behaves as it does alone.
 */
export function relay(request: Request, env: GatewayEnv, hooks?: RelayHooks): Promise<Response | null>

/**
 * Ends a room in any phase. True if there was one to end, and then observe()
 * has already been told, with `by: 'host'`. No credential is checked: call it
 * only after the host's own.
 */
export function closeRoom(env: GatewayEnv, id: string): Promise<boolean>
