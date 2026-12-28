// The person's sign-ins to MCP servers that they share. Each is only for sharing, apart from the
// one of OpenCode, and ends with it. They are as good as signing in, so they are kept like the one
// of this device: in files that only this person's account on the computer can read. Nothing from
// there goes anywhere but to the MCP server and its sign-in server.

import { randomUUID } from "node:crypto"
import { constants } from "node:fs"
import { lutimes, open, readdir, rename, rm, stat } from "node:fs/promises"
import { join } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

import { folder as usual, prepare } from "./account.ts"
import { type Client, NotAllowed, renew, revoke, type SignInServer, type Tokens } from "./oauth.ts"
import { type Credentials, NeedsSignIn, Trouble } from "./web.ts"

/** Tokens are renewed this long before they end, or at half their time if that is short. */
const EARLY = 60_000
/** Longer than anyone needs to renew one. Whoever made a lock before that is gone. */
const LONGEST_LOCK = 60_000
const LOOK = 50
/** After this long without anyone who shares it, one is only left over. OpenCode can't be asked, because another one
 * of its versions has choices of its own, and it doesn't say if it couldn't read them. */
const LONGEST_REST = 30 * 24 * 60 * 60_000
/** What sign-in servers say when only the person can help. */
const OVER = ["invalid_grant", "invalid_client", "unauthorized_client"]

export type SignIn = {
  /** Which sign-in to the swarm it belongs to. */
  account: string
  /** The exact address that it is for. */
  address: string
  server: Pick<SignInServer, "issuer" | "resource" | "token" | "revoke" | "near">
  client: Client
  /** Missing once the sign-in server doesn't renew them any more. */
  tokens?: Pick<Tokens, "access" | "refresh"> & { renewAt?: number | undefined }
}

const NEEDS = "The person you work for has to sign in to this MCP server again on the device. Nothing happened."

/** When to renew tokens that arrived now. */
export const timed = ({ access, refresh, lasts }: Tokens) => ({
  access,
  refresh,
  renewAt: lasts === undefined ? undefined : Date.now() + lasts - Math.min(EARLY, lasts / 2),
})

export class SignIns {
  private readonly folder: string
  /** Says that only the person can help. */
  private readonly ended: (id: string) => void
  /** All that was used here, so that no result ever has any of it. */
  private readonly used = new Map<string, Set<string>>()

  constructor(ended: (id: string) => void = () => {}, folder = usual) {
    this.ended = ended
    this.folder = folder
  }

  /** What only the MCP server and its sign-in server may see of this one. */
  secretsOf = (id: string) => [...(this.used.get(id) ?? [])]

  /** Whether the person has to sign in again. */
  isOver = async (id: string) => !(await this.load(id))?.tokens

  /** Ends the one from before, if any. */
  async save(id: string, signIn: SignIn) {
    await this.end(id, signIn)
    await this.locked(id, () => this.write(id, signIn))
  }

  /** What a connection to the MCP server uses, as long as it is still at this address. */
  credentials(id: string, address: string): Credentials {
    const token = async (refused?: string) => {
      await this.touch(id)
      const now = await this.load(id)
      return this.usable(now, address, refused) ?? this.locked(id, () => this.renewed(id, address, refused))
    }
    return { token: () => token(), renew: token }
  }

  /** Ends it here at once, and then where the person signed in, if that works. Nobody waits for
   * that. `next` is about to replace it. */
  async end(id: string, next?: SignIn) {
    const signIn = await this.locked(id, async () => {
      const last = await this.load(id)
      await rm(this.file(id), { force: true })
      return last
    }).catch(() => undefined)
    if (!signIn?.tokens) return
    // Some would end everything that this client has there. That only matters for one from the
    // settings, because the others are only for one sign-in.
    const others = [next, ...(await Promise.all((await this.files()).map(({ id }) => this.load(id))))]
    if (others.some((one) => one?.client.id === signIn.client.id && one.server.issuer === signIn.server.issuer)) return
    void revoke(signIn.server, signIn.client, signIn.tokens).catch(() => {})
  }

  /** Ends those that belong to this sign-in to the swarm. */
  async endOf(account: string) {
    for (const { id } of await this.files()) if ((await this.load(id))?.account === account) await this.end(id)
  }

  /** Ends those that surely belong to another sign-in to the swarm. Without one, `account` is empty. `shared` are
   * those that the person shares from this OpenCode. */
  async endOthers(account: string, shared: string[]) {
    for (const id of shared) await this.touch(id)
    for (const { id, name, isWhole } of await this.files(true)) {
      const path = join(this.folder, name)
      const { mtimeMs } = await stat(path).catch(() => ({ mtimeMs: Date.now() }))
      const age = Date.now() - mtimeMs
      // Something was left in the middle of writing it.
      if (!isWhole) {
        if (age > LONGEST_LOCK) await rm(path, { force: true })
        continue
      }
      const signIn = await this.load(id)
      // One that can't be read right now may be fine later.
      if (age > LONGEST_REST || (signIn && signIn.account !== account)) await this.end(id)
    }
  }

  /** Shows other OpenCodes that somebody needs it. */
  private async touch(id: string) {
    const now = new Date()
    await lutimes(this.file(id), now, now).catch(() => {})
  }

  private async files(also = false) {
    const names = await readdir(this.folder).catch(() => [])
    const all = names.flatMap((name) => {
      const [, id, rest] = /^mcp-([\da-f-]{36})\.json(.*)$/.exec(name) ?? []
      return id ? [{ id, name, isWhole: !rest }] : []
    })
    return all.filter(({ isWhole }) => also || isWhole)
  }

  private file = (id: string) => join(this.folder, `mcp-${id}.json`)

  private usable(signIn: SignIn | undefined, address: string, refused: string | undefined) {
    // Nobody signed in for another address.
    if (!signIn?.tokens || signIn.address !== address) throw this.needed(NEEDS)
    const { access, renewAt = Infinity } = signIn.tokens
    return access !== refused && Date.now() < renewAt ? access : undefined
  }

  private needed = (message: string) => new NeedsSignIn(message)

  /** Only one at a time does this, also of several OpenCodes. A refresh token works only once, and
   * using an old one again ends the whole sign-in. */
  private async renewed(id: string, address: string, refused: string | undefined) {
    const before = await this.load(id)
    const now = this.usable(before, address, refused)
    if (now) return now
    const { server, client, tokens } = before!
    const over = async () => {
      const { tokens: _, ...rest } = before!
      await this.write(id, rest)
      this.ended(id)
      return this.needed(NEEDS)
    }
    if (!tokens!.refresh) throw await over()
    const once = () => renew(server, client, tokens!.refresh!)
    try {
      // Its answer may get lost once.
      const next = await once().catch((error) => {
        if (error instanceof NotAllowed) throw error
        return once()
      })
      const all = timed({ ...next, refresh: next.refresh ?? tokens!.refresh })
      // Before anything uses them, because the old ones don't work any more.
      await this.write(id, { ...before!, tokens: all })
      return all.access
    } catch (error) {
      if (error instanceof NotAllowed && OVER.includes(error.reason ?? "")) throw await over()
      throw new Trouble("The device can't renew the sign-in for this MCP server right now.", "no")
    }
  }

  private remember(id: string, { client, tokens }: SignIn) {
    const all = this.used.get(id) ?? new Set()
    for (const one of [client.secret, tokens?.access, tokens?.refresh]) if (one) all.add(one)
    this.used.set(id, all)
  }

  private async load(id: string): Promise<SignIn | undefined> {
    try {
      const opened = await open(this.file(id), constants.O_RDONLY | constants.O_NOFOLLOW)
      try {
        const signIn = JSON.parse(await opened.readFile("utf8")) as SignIn
        this.remember(id, signIn)
        return signIn
      } finally {
        await opened.close()
      }
    } catch {
      // Missing or damaged. Signing in again fixes both.
      return undefined
    }
  }

  private async write(id: string, signIn: SignIn) {
    this.remember(id, signIn)
    const unfinished = `${this.file(id)}.${randomUUID()}`
    try {
      const opened = await open(unfinished, "wx", 0o600)
      try {
        await opened.writeFile(JSON.stringify(signIn))
      } finally {
        await opened.close()
      }
      await rename(unfinished, this.file(id))
    } catch (error) {
      await rm(unfinished, { force: true })
      throw error
    }
  }

  private async locked<T>(id: string, work: () => Promise<T>): Promise<T> {
    await prepare(this.folder)
    const lock = `${this.file(id)}.lock`
    for (;;) {
      try {
        await (await open(lock, "wx", 0o600)).close()
        break
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error
        const { mtimeMs } = await stat(lock).catch(() => ({ mtimeMs: Date.now() }))
        if (Date.now() - mtimeMs > LONGEST_LOCK) await rm(lock, { force: true })
        else await sleep(LOOK)
      }
    }
    try {
      return await work()
    } finally {
      await rm(lock, { force: true })
    }
  }
}
