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
}

export type Phase = 'open' | 'pending' | 'connected' | 'ended'

/** One change to one room. Metadata only: never a message, key, proof or token. */
export interface RoomEvent {
  type: 'invite' | 'join' | 'accept' | 'send' | 'end'
  /** The room's ID: the 43 characters in its link's path. */
  room: string
  /** Milliseconds since 1970. For an end by expiry, when the time ran out. */
  at: number
  phase: Phase
  /** The phase before this change, or null for an invite. */
  was: Exclude<Phase, 'ended'> | null
  /** How many messages the room holds, of at most 40. */
  messages: number
  /** When the room ends if nothing else happens. Absent on an end. */
  expires?: number
  /** On an invite: the subject of the creation grant that made the room. */
  subject?: string
  /** On a join: the name the guest gave. Nothing verifies it. */
  guest?: string
  /** On an end: who ended it. */
  by?: 'starter' | 'guest' | 'host' | 'expiry'
}

/** Export a subclass of this from the host Worker and bind it as ROOMS. */
export class PairRoom<Env extends GatewayEnv = GatewayEnv> extends DurableObject<Env> {
  /**
   * Override to learn of changes. Runs after each is stored, and the relay's
   * answer waits for it. What it throws is dropped.
   */
  observe(event: RoomEvent): void | Promise<void>
}

/** The answer to a request under /v2/ or /join/, or null for any other path. */
export function relay(request: Request, env: GatewayEnv): Promise<Response | null>

/**
 * Ends a room in any phase. True if there was one to end, and then observe()
 * has already been told, with `by: 'host'`. No credential is checked: call it
 * only after the host's own.
 */
export function closeRoom(env: GatewayEnv, id: string): Promise<boolean>
