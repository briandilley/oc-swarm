// A person's own ChatGPT logins, one for each account. Only this daemon ever has them: it makes
// the link to sign in, gets the login for what comes back, renews it, and ends it at OpenAI.
// Each has its own file and its own changes, so nothing about one can touch another.
//
// This follows https://developers.openai.com/siwc/token-sharing-open-source/sign-in.

import { createHash, randomBytes, randomInt, randomUUID } from "node:crypto"
import { mkdir, open, readdir, readFile, rename, rm } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"

import { createLocalJWKSet, decodeJwt, errors, type JSONWebKeySet, jwtVerify } from "jose"

import { inBrackets, MISTAKES, readPasted, whyEnded } from "../../plugin/src/pasted"

/** How this introduces itself to OpenAI, there and in each request. */
const NAME = "OpenCode Swarm"
export const USER_AGENT = "opencode-swarm"
/** What a login is for, and nothing else. */
export const API = "https://api.openai.com/v1"

const ISSUER = "https://auth.openai.com"
const AUTHORIZE = `${ISSUER}/api/accounts/authorize`
const TOKEN = `${ISSUER}/api/accounts/oauth/token`
const REVOKE = `${ISSUER}/api/accounts/oauth/revoke`
const KEYS = `${ISSUER}/.well-known/jwks.json`

/** Everyone starts with this one, and gets a client of their own for it. */
const NEW_CLIENT = "dynamic_agent_client"
const USES_PLAN = "chatgpt.tokens.use.direct"
const SCOPE = `openid profile email offline_access resource.invoke ${USES_PLAN}`
/** OpenAI lets the port vary, but nothing else. */
const CALLBACK = "/auth/callback"
const PORTS = { first: 49_152, last: 65_535 }

const SIGN_IN_TIME = 15 * 60_000
/** Renews that long before the end. */
const EARLY = 5 * 60_000
/** After a renewal that didn't work, while the login still does. */
const RETRY_AFTER = 30_000
const LONGEST_ANSWER = 30_000
const LONGEST_REVOKE = 5_000
const REVOKE_AGAIN_AFTER = [500, 2_000]
/** How many old secrets of a login this remembers, to keep them out of everything else. */
const MOST_SECRETS = 50

/** What OpenAI says about a login that can't be renewed any more. */
const OVER = new Set([
  "invalid_grant",
  "invalid_refresh_token",
  "token_expired",
  "refresh_token_expired",
  "refresh_token_invalidated",
  "refresh_token_reused",
])

const FOLDER = join(homedir(), ".swarm-daemon", "chatgpt")
/** Names this daemon to OpenAI. The same for all accounts, as long as the daemon exists. */
const HOST = join(FOLDER, "host")
/** The server's IDs of plans, which name the files here. */
const ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/

const AGAIN = "Start signing in again."
const SAYS = {
  already: "You are already signed in with this one.",
  otherIssuer:
    "This address doesn't say that it comes from OpenAI, so it wasn't used. Copy all of it again. Your sign-in is still open.",
  noClient: "OpenAI didn't finish setting up this sign-in. Open OpenAI's page again and go through all of it.",
  broken:
    "Something went wrong in your agent, so you aren't signed in. Open OpenAI's page again. If this happens again, tell the server's administrator.",
  noPlan: `You signed in, but didn't let agents use your ChatGPT plan. ${AGAIN} Allow it on OpenAI's page.`,
  another:
    "That is another ChatGPT account than on your other computer, so nothing was saved here. Sign in again with the same one, or add this one as an account of its own.",
  other: "That is another ChatGPT account than before. Sign in with the same one, or add the other one by itself.",
  unreachable: `OpenAI can't be reached right now. ${AGAIN}`,
  unsaved: `Your login couldn't be saved on this machine. ${AGAIN}`,
}

/**
 * Why OpenAI gave no login. It only sends a short code, and the same one for several causes. So this
 * says what people can check, the easiest first. `isNew` if the address brought OpenAI's client.
 */
function whyRefused(status: number, error: string | undefined, isNew: boolean) {
  const code = inBrackets(error) || ` (${status})`
  if (status === 429 || status >= 500) return `OpenAI has a problem right now${code}. Wait a moment, then open OpenAI's page again.`
  if (error === "invalid_grant")
    return `OpenAI didn't accept this sign-in${code}. It doesn't say why. Probably either the account has no ChatGPT Plus or Pro, or too much time passed after you allowed it. Look at chatgpt.com which account your browser is signed in to, and which plan that has. Then open OpenAI's page again, and if you copy the new address, copy all of it and paste it right away. If it still doesn't work, tell the server's administrator.`
  if (error === "invalid_client" && isNew)
    return `OpenAI doesn't know the client in this address${code}. Probably the end of the address was missing. Open OpenAI's page again and copy all of the new address.`
  return `OpenAI refused this sign-in${code}. Open OpenAI's page again. If this happens again, tell the server's administrator.`
}

/** OpenAI accepted it, but something in its answer is missing. */
const whyIncomplete = (missing: "answer" | "access_token" | "refresh_token") =>
  missing === "answer"
    ? "OpenAI accepted this sign-in, but its answer didn't arrive whole. Open OpenAI's page again."
    : `OpenAI accepted this sign-in, but sent no login for your agents (no ${missing}). Open OpenAI's page again and allow everything that it asks for.`

/** OpenAI accepted it, but nobody can tell for whom. The reason is one of ours, never from the login. */
function whyUnverified(reason: string) {
  const next = ["expired", "too early"].includes(reason)
    ? "Ask the server's administrator to look whether the clock of the computer where your agent runs is right. Then open OpenAI's page again."
    : "Open OpenAI's page again. If this happens again, tell the server's administrator."
  return `OpenAI accepted this sign-in, but nothing was saved, because your agent couldn't check whose it is (${reason}). ${next}`
}

/** What was wrong with an ID token, in a few words without anything from it. */
function reasonOf(error: unknown) {
  if (error instanceof errors.JWKSNoMatchingKey || error instanceof errors.JWKSMultipleMatchingKeys) return "key"
  if (error instanceof errors.JWSSignatureVerificationFailed) return "signature"
  if (error instanceof errors.JOSEAlgNotAllowed) return "algorithm"
  if (error instanceof errors.JWTExpired) return "expired"
  if (!(error instanceof errors.JWTClaimValidationFailed)) return "form"
  // These names are from what we ask for.
  const names: Record<string, string> = { aud: "audience", iss: "issuer", nbf: "too early", sub: "account", exp: "end", iat: "time", nonce: "nonce" }
  const name = names[error.claim] ?? "content"
  return error.reason === "missing" ? `no ${name}` : name
}

type Tokens = {
  access: string
  refresh: string
  /** In milliseconds since 1970. */
  until: number
}

type Saved = {
  /** What OpenAI issued to this person here. Signing in again needs the same. */
  client?: string
  /** For whom, as a hash that only makes sense in this daemon. */
  account?: string
  /** They signed in with it, but didn't let it use their plan. OpenAI has to ask again. */
  asks?: true
  tokens?: Tokens
  /** They signed out, but OpenAI may still have the login. Stays until the server knows, which
   * tells them. The login itself isn't here any more. */
  unsure?: true
}

/**
 * What recognizes an account without naming it: the code of a login, and the number of the daemon
 * that made it. Both only pass through the server and another daemon of the same person, which
 * compares them once. Nobody keeps them there, and no log or message may have them. See ADR 0075.
 */
export type Whose = { host: string; account: string }

/** What the person hears after signing in. */
export type Finished = {
  /** It isn't the account that it had to be, so nothing is saved here. */
  another?: true
  /** It is certainly the one that it had to be. Older daemons can't tell, and don't say this. */
  compared?: true
  /** Why it didn't work, and what to do. */
  problem?: string
  /** A hint at the account, such as "r…@example.com", to show once. Nothing keeps it. */
  hint?: string
  /** They already have this one. It got the new login, and this one isn't needed. */
  same?: string
  /** These are for the same ChatGPT user, but maybe for another workspace. OpenAI doesn't say. */
  alike?: string[]
}

type Attempt = { verifier: string; nonce: string; redirect: string; client: string | undefined; until: number }

type Answer = {
  access_token?: unknown
  refresh_token?: unknown
  id_token?: unknown
  expires_in?: unknown
  scope?: unknown
  error?: unknown
}

/** There is no login, or OpenAI ended it. */
export class Ended extends Error {}
/** OpenAI doesn't answer. The login may be fine. */
export class Unreachable extends Error {}
/** Nobody can tell for whom a new login is. Its message is the reason, in a few words. */
class Unverified extends Error {}

/** For whom a login is, as a code that only makes sense with the number of the same daemon. */
const accountOf = (host: string, sub: string) => createHash("sha256").update(`${host} ${sub}`).digest("base64url")

/** OpenAI's ID of the person, as its login says it. Only counts if it fits what signing in showed. */
function subjectOf(access: string) {
  try {
    return decodeJwt(access).sub
  } catch {
    return undefined
  }
}

const random = () => randomBytes(32).toString("base64url")
const text = (value: unknown) => (typeof value === "string" && value ? value : undefined)

/** OpenAI has two forms for errors. */
const errorOf = ({ error }: Answer) => text(error) ?? text((error as { code?: unknown } | undefined)?.code)

/** Asks OpenAI, and nobody that it would send this to. */
export async function ask(address: string, init: RequestInit = {}, longest = LONGEST_ANSWER) {
  const headers = new Headers(init.headers)
  headers.set("user-agent", USER_AGENT)
  try {
    return await fetch(address, { ...init, headers, redirect: "error", signal: AbortSignal.timeout(longest) })
  } catch (error) {
    // Its cause can name the address, but never what was sent.
    throw new Unreachable(`OpenAI can't be reached: ${(error as Error).cause ?? error}`)
  }
}

const post = (address: string, form: Record<string, string>, longest?: number) =>
  ask(address, { method: "POST", body: new URLSearchParams(form) }, longest)

/** Returns nothing if it isn't JSON, or broke off. */
const read = (answer: Response) =>
  answer.json().then(
    (body) => (body ?? {}) as Answer,
    () => undefined,
  )

/** Replaces a file in one step, so that it is always either the one before or this one. */
async function replace(path: string, content: string) {
  await mkdir(FOLDER, { recursive: true, mode: 0o700 })
  const next = `${path}.new`
  const file = await open(next, "w", 0o600)
  try {
    await file.writeFile(content)
    await file.sync()
  } finally {
    await file.close()
  }
  await rename(next, path)
  await syncFolder()
}

async function syncFolder() {
  const folder = await open(FOLDER)
  await folder.sync().finally(() => folder.close())
}

const find = (path: string) =>
  readFile(path, "utf8").catch((error) => {
    if (error.code === "ENOENT") return undefined
    throw error
  })

/** Everyone sees their own address, but nobody has to see all of it. */
const shorten = (email: unknown) => text(email)?.replace(/^(.)[^@]*(?=@[^@]+$)/u, "$1…")

export class Logins {
  private readonly all = new Map<string, Login>()
  private host: Promise<string> | undefined
  /** Only one at a time, because they look at each other. */
  private last: Promise<unknown> = Promise.resolve()
  private isEnding = false

  constructor(
    private readonly say: (message: string) => void,
    /** Somebody signed in or out with this one, or OpenAI ended it. */
    private readonly changed: (id: string) => void,
  ) {}

  of = (id: string) => {
    if (!ID.test(id)) throw new Error("that isn't the ID of a plan")
    let login = this.all.get(id)
    if (!login) this.all.set(id, (login = new Login(id, this.say, () => this.changed(id), () => this.isEnding)))
    return login
  }

  /**
   * For a daemon that is about to stop. Begins no more renewals, and returns once those that
   * OpenAI knows of are saved. A login that was replaced there and not saved here would be lost.
   */
  end = async () => {
    this.isEnding = true
    await this.last
    await Promise.all([...this.all.values()].map((login) => login.settled()))
  }

  /** The plans that something is saved for here, whether or not the server knows them. */
  saved = async () => {
    const files = await readdir(FOLDER).catch((error) => {
      if (error.code === "ENOENT") return []
      throw error
    })
    // Also what a daemon left that ended while it saved a login.
    const ids = files.map((name) => name.replace(/\.json(\.new)?$/, "")).filter((name) => ID.test(name))
    return [...new Set(ids)]
  }

  /** Makes the link where the person signs in, see {@link Login.begin}. */
  begin = async (id: string, port?: number | null) => this.of(id).begin(await this.hostID(), port)

  /** What another daemon of the same person needs to recognize this account, if there is one. */
  whose = async (id: string): Promise<Whose | undefined> => {
    const account = await this.of(id).account()
    return account === undefined ? undefined : { host: await this.hostID(), account }
  }

  /** Whether a login here is for this account, or nothing if that can't be told. */
  isFor = async (id: string, whose: Whose) => this.of(id).isFor(whose, await this.hostID())

  /** Takes the address that the browser was sent to. It may have to be for a certain account. */
  finish = (id: string, address: string, whose?: Whose): Promise<Finished> => {
    const finished = this.last.then(async () => {
      const host = await this.hostID()
      // Also those that nothing used since this daemon started.
      const others = (await this.saved()).filter((one) => one !== id).map(this.of)
      for (const one of others) await one.exists()
      return this.of(id).finish(address, host, others, whose)
    })
    this.last = finished.catch(() => {})
    return finished
  }

  redact = (text: string) => {
    for (const login of this.all.values()) text = login.redact(text)
    return text
  }

  /** OpenAI should know this daemon again, so this is saved before anyone signs in. */
  private hostID = () =>
    (this.host ??= (async () => {
      const found = await find(HOST)
      if (found) return found
      const made = `urn:uuid:${randomUUID()}`
      await replace(HOST, made)
      return made
    })().catch((error) => {
      this.host = undefined
      throw error
    }))
}

class Login {
  private readonly file: string
  private saved: Saved = {}
  private readonly loaded: Promise<void>
  /** What waits for an answer from the browser, by what comes back with it. */
  private readonly attempts = new Map<string, Attempt>()
  /** Only one change at a time. */
  private last: Promise<unknown> = Promise.resolve()
  private renewing: Promise<void> | undefined
  private retryAt = 0
  private isUnsaved = false
  private readonly secrets = new Set<string>()

  constructor(
    readonly id: string,
    private readonly say: (message: string) => void,
    private readonly changed: () => void,
    private readonly isEnding: () => boolean,
  ) {
    this.file = join(FOLDER, `${id}.json`)
    this.loaded = this.load()
  }

  /** Whether there is a login, as far as this knows. */
  exists = async () => {
    await this.loaded
    return !!this.saved.tokens
  }

  /** Returns once nothing changes it any more, and tries again to save what couldn't be saved. */
  settled = () =>
    this.alone(async () => {
      if (this.isUnsaved) await this.write(this.saved).catch(this.keepUnsaved)
    })

  /** Whether there was one that OpenAI ended. */
  hasEnded = () => !this.saved.tokens && !!this.saved.account && !this.saved.asks

  /** The code of its account, also after OpenAI ended the login. Signing out forgets it. */
  account = async () => {
    await this.loaded
    return this.saved.account
  }

  /**
   * Whether its login is for this account. Nothing here keeps OpenAI's ID of the person, but the
   * login has it. That it is the same one as when they signed in shows in the code from then.
   */
  isFor = async (whose: Whose, host: string) => {
    await this.loaded
    const { tokens, account } = this.saved
    const sub = tokens && subjectOf(tokens.access)
    if (!sub || accountOf(host, sub) !== account) return undefined
    return accountOf(whose.host, sub) === whose.account
  }

  redact = (text: string) => {
    for (const secret of this.secrets) text = text.replaceAll(secret, "[login removed]")
    return text
  }

  /**
   * Makes the link where the person signs in. OpenAI then sends their browser to this port of
   * their own computer. Nothing has to listen there, because they can also copy the address.
   */
  begin = (host: string, port?: number | null) =>
    this.alone(async (): Promise<{ address: string } | { problem: string }> => {
      port ??= randomInt(PORTS.first, PORTS.last + 1)
      const { client, tokens, asks } = this.saved
      if (tokens) return { problem: SAYS.already }
      const now = Date.now()
      for (const [state, { until }] of this.attempts) if (until < now) this.attempts.delete(state)
      const [state, nonce, verifier] = [random(), random(), random()]
      const redirect = `http://127.0.0.1:${port}${CALLBACK}`
      this.attempts.set(state, { verifier, nonce, redirect, client, until: now + SIGN_IN_TIME })
      this.hide(verifier)
      const query = new URLSearchParams({
        client_id: client ?? NEW_CLIENT,
        ...(client ? {} : { agent_name_hint: NAME }),
        ...(asks ? { prompt: "consent" } : {}),
        ext_agent_host_id: host,
        response_type: "code",
        redirect_uri: redirect,
        scope: SCOPE,
        resource: API,
        state,
        nonce,
        code_challenge_method: "S256",
        code_challenge: createHash("sha256").update(verifier).digest("base64url"),
      })
      return { address: `${AUTHORIZE}?${query}` }
    })

  finish = (address: string, host: string, others: Login[], whose?: Whose) =>
    this.alone(async (): Promise<Finished> => {
      if (this.saved.tokens) return { problem: SAYS.already }
      const pasted = readPasted(address)
      if (pasted.problem !== undefined) return pasted
      const url = new URL(pasted.address)
      const answer = url.searchParams
      const state = answer.get("state") ?? ""
      const attempt = this.attempts.get(state)
      if (!attempt || attempt.until < Date.now()) return { problem: MISTAKES.earlier }
      if (`${url.origin}${url.pathname}` !== attempt.redirect) return { problem: MISTAKES.another }
      // Who gave the answer comes before anything else in it: https://datatracker.ietf.org/doc/html/rfc9207
      // OpenAI sends it, but its guide for this sign-in doesn't, so it may be missing.
      if (answer.getAll("iss").some((issuer) => issuer !== ISSUER)) return { problem: SAYS.otherIssuer }
      const error = answer.get("error")
      if (error !== null) {
        this.attempts.delete(state)
        this.say(`OpenAI's page ended a sign-in with an error${inBrackets(error)}`)
        return { problem: whyEnded(error) }
      }
      const code = answer.get("code")
      const client = answer.get("client_id") ?? attempt.client
      // OpenAI issues one with the first sign-in, so its end is missing. All of it still works.
      if (!code || !client || (attempt.client && client !== attempt.client)) return { problem: MISTAKES.noEnd }
      this.attempts.delete(state)
      if (client === NEW_CLIENT) return { problem: SAYS.noClient }
      this.hide(code)
      try {
        return await this.exchange(code, client, attempt, host, others, whose)
      } catch (error) {
        this.say(`can't sign in to ChatGPT: ${error instanceof Unverified ? `couldn't check whose login it is: ${error.message}` : error}`)
        if (error instanceof Unreachable) return { problem: SAYS.unreachable }
        return { problem: error instanceof Unverified ? whyUnverified(error.message) : SAYS.broken }
      }
    })

  private exchange = async (
    code: string,
    client: string,
    { verifier, nonce, redirect, client: known }: Attempt,
    host: string,
    others: Login[],
    whose: Whose | undefined,
  ): Promise<Finished> => {
    const answer = await post(TOKEN, {
      grant_type: "authorization_code",
      client_id: client,
      code,
      code_verifier: verifier,
      redirect_uri: redirect,
      resource: API,
    })
    const whole = await read(answer)
    const body = whole ?? {}
    const tokens = this.tokens(body)
    // Either way, the next try starts without this client. It may be cut off, if the pasted address was,
    // and with it, nobody could choose another account.
    if (!answer.ok) {
      const error = errorOf(body)
      this.say(`OpenAI refused a sign-in: ${answer.status}${inBrackets(error)}`)
      return { problem: whyRefused(answer.status, error, !known) }
    }
    if (!tokens) {
      const missing = !whole ? "answer" : text(body.access_token) ? "refresh_token" : "access_token"
      this.say(`OpenAI accepted a sign-in, but this is missing: ${missing}`)
      return { problem: whyIncomplete(missing) }
    }
    let kept = false
    try {
      const { sub, email } = await this.verify(text(body.id_token), client, nonce)
      if (whose && accountOf(whose.host, sub) !== whose.account) return { problem: SAYS.another, another: true }
      const compared = whose && { compared: true as const }
      const account = accountOf(host, sub)
      if (this.saved.account && this.saved.account !== account) return { problem: SAYS.other }
      if (!(text(body.scope) ?? "").split(" ").includes(USES_PLAN)) {
        try {
          await this.write({ client, account, asks: true, unsure: this.saved.unsure })
        } catch (error) {
          this.say(`can't save that a ChatGPT login may not use the plan: ${error}`)
          return { problem: SAYS.unsaved }
        }
        return { problem: SAYS.noPlan }
      }
      const hint = shorten(email)
      // OpenAI issues a client for one user in one workspace, so this is the same login. Two
      // copies could end each other.
      const same = others.find((one) => one.saved.client === client && one.saved.account === account)
      try {
        const login = { client, account, tokens }
        kept = !!same && (await same.take(login))
        if (same && kept) return { same: same.id, hint, ...compared }
        await this.keep(login)
        kept = true
      } catch (error) {
        this.say(`can't save a ChatGPT login: ${error}`)
        return { problem: SAYS.unsaved }
      }
      const alike = others.filter((one) => one.saved.tokens && one.saved.account === account)
      return { hint, alike: alike.map(({ id }) => id), ...compared }
    } finally {
      // Nobody would ever use or end it.
      if (!kept) await this.revoke(tokens, client)
    }
  }

  /**
   * Replaces its login with a newer one, unless it was just signed out. OpenAI doesn't say
   * whether the one before ends with that, or whether ending it would also end the new one. So
   * this only forgets it. Then nobody has it any more, and it ends at OpenAI after 30 days.
   */
  private take = (saved: Saved & { tokens: Tokens }) =>
    this.alone(async () => {
      if (this.saved.client !== saved.client) return false
      await this.keep(saved)
      return true
    })

  private keep = async (saved: Saved & { tokens: Tokens }) => {
    this.hide(saved.tokens.access, saved.tokens.refresh)
    await this.write(saved)
    this.changed()
  }

  /** Whose login this is. */
  private verify = async (token: string | undefined, client: string, nonce: string) => {
    if (!token) throw new Unverified("no id_token")
    this.hide(token)
    const keys = await ask(KEYS)
      .then((answer) => (answer.ok ? answer.json() : undefined))
      .catch(() => undefined)
    if (!Array.isArray(keys?.keys)) throw new Unverified("OpenAI's keys didn't arrive")
    const { payload } = await jwtVerify(token, createLocalJWKSet(keys as JSONWebKeySet), {
      algorithms: ["RS256"],
      issuer: ISSUER,
      audience: client,
      clockTolerance: 5,
      requiredClaims: ["sub", "exp", "iat", "nonce"],
    }).catch((error) => {
      throw new Unverified(reasonOf(error))
    })
    if (payload.nonce !== nonce) throw new Unverified("nonce")
    if (payload.azp !== undefined && payload.azp !== client) throw new Unverified("client")
    if (!payload.sub) throw new Unverified("no account")
    return { sub: payload.sub, email: payload.email }
  }

  /**
   * Returns what a request to OpenAI needs, and renews it first if it ends soon. `refused` is
   * one that OpenAI didn't accept, although it looked fine.
   */
  access = async (refused?: string) => {
    await this.loaded
    const now = Date.now()
    const { tokens } = this.saved
    if (!tokens) throw new Ended("there is no ChatGPT login")
    // Before anything else, because the one on the disk doesn't work any more.
    if (this.isUnsaved) await this.alone(() => this.write(this.saved)).catch(() => {})
    const isOver = tokens.until <= now || tokens.access === refused
    if (isOver || (tokens.until - EARLY <= now && this.retryAt <= now)) {
      try {
        await (this.renewing ??= this.alone(() => this.renew(tokens)).finally(() => (this.renewing = undefined)))
      } catch (error) {
        this.retryAt = Date.now() + RETRY_AFTER
        if (error instanceof Ended || isOver) throw error
        this.say(`can't renew the ChatGPT login yet: ${error}`)
      }
    }
    const { tokens: current } = this.saved
    if (!current) throw new Ended("there is no ChatGPT login any more")
    return current.access
  }

  /**
   * With each renewal, OpenAI replaces the login and ends the one before. So if this daemon dies
   * right between that and saving the new one, only the ended one is left. Then OpenAI says so
   * the next time, and the person signs in again. Whoever stops it on purpose waits for that, see
   * {@link Logins.end}.
   */
  private renew = async (old: Tokens) => {
    const { client, tokens } = this.saved
    if (!client || tokens !== old) return
    if (this.isEnding()) throw new Unreachable("this daemon is about to stop")
    const answer = await post(TOKEN, {
      grant_type: "refresh_token",
      client_id: client,
      refresh_token: old.refresh,
      resource: API,
    })
    const body = (await read(answer)) ?? {}
    if (!answer.ok) {
      const error = errorOf(body)
      if (!error || !OVER.has(error)) throw new Unreachable(`OpenAI didn't renew the login: ${answer.status}${inBrackets(error)}`)
      this.say(`OpenAI ended the ChatGPT login: ${error}`)
      const { tokens: _, ...rest } = this.saved
      this.saved = rest
      await this.write(rest).catch(this.keepUnsaved)
      this.changed()
      throw new Ended("OpenAI ended the ChatGPT login")
    }
    const renewed = this.tokens(body, old)
    if (!renewed) throw new Unreachable("OpenAI renewed the login, but didn't send it")
    // The old one is gone, so this one counts even if it can't be saved.
    this.saved = { ...this.saved, tokens: renewed }
    this.retryAt = 0
    await this.write(this.saved).catch(this.keepUnsaved)
  }

  private keepUnsaved = (error: unknown) => {
    this.isUnsaved = true
    this.say(`can't save the ChatGPT login, trying again later: ${error}`)
  }

  private tokens = (answer: Answer, old?: Tokens): Tokens | undefined => {
    const access = text(answer.access_token)
    const refresh = text(answer.refresh_token) ?? old?.refresh
    if (!access || !refresh) return undefined
    this.hide(access, refresh)
    return { access, refresh, until: Date.now() + (Number(answer.expires_in) || 0) * 1000 }
  }

  /**
   * Ends the login at OpenAI and deletes it here. Returns whether OpenAI knows. If not, it is
   * deleted anyway, and the person hears that they should end it in ChatGPT. Until the server
   * says that it knows, this gives the same answer again, also after a restart.
   */
  signOut = () =>
    this.alone(async () => {
      this.attempts.clear()
      const { client, tokens } = this.saved
      const unsure = tokens && client ? !(await this.revoke(tokens, client)) : !!this.saved.unsure
      const left: Saved = unsure ? { unsure } : {}
      try {
        // In one step, so that there is always either the login or this.
        if (unsure) await this.write(left)
        else await this.remove()
      } catch (error) {
        if (!unsure) throw error
        // Such as on a full disk. That the login goes matters more.
        this.say(`can't note that OpenAI may still have a ChatGPT login: ${error}`)
        await this.remove()
      }
      this.saved = left
      this.isUnsaved = false
      this.changed()
      return !unsure
    })

  /** The server knows that OpenAI may still have the login, and tells the person. */
  settle = () =>
    this.alone(async () => {
      if (!this.saved.unsure || this.saved.tokens) return
      await this.remove()
      this.saved = {}
    })

  private remove = async () => {
    for (const path of [this.file, `${this.file}.new`]) await rm(path, { force: true })
    // Without any of these, there may not even be a folder.
    if (this.saved.tokens || this.saved.unsure) await syncFolder()
  }

  private revoke = async ({ refresh }: Tokens, client: string) => {
    const form = { token: refresh, token_type_hint: "refresh_token", client_id: client }
    for (const wait of [...REVOKE_AGAIN_AFTER, undefined]) {
      const status = await post(REVOKE, form, LONGEST_REVOKE).then(
        (answer) => answer.status,
        (error) => String(error),
      )
      if (status === 200) return true
      this.say(`can't end a login at OpenAI: ${status}`)
      if (wait === undefined || (typeof status === "number" && status < 500)) break
      await new Promise((resolve) => setTimeout(resolve, wait))
    }
    return false
  }

  /** One after the other, so that nothing works with a login that something else replaces. */
  private alone = <Result>(change: () => Promise<Result>): Promise<Result> => {
    const result = this.last.then(() => this.loaded).then(change)
    this.last = result.catch(() => {})
    return result
  }

  /** Forgets the oldest ones, but none that still works. OpenAI may keep one for long. */
  private hide = (...secrets: string[]) => {
    for (const secret of secrets) if (secret) this.secrets.add(secret)
    const { tokens } = this.saved
    const used = new Set([tokens?.access, tokens?.refresh, ...[...this.attempts.values()].map(({ verifier }) => verifier)])
    const old = [...this.secrets].filter((secret) => !used.has(secret) && !secrets.includes(secret))
    for (const secret of old.slice(0, -MOST_SECRETS)) this.secrets.delete(secret)
  }

  private load = async () => {
    try {
      this.saved = JSON.parse((await find(this.file)) ?? "{}")
    } catch (error) {
      // Not the message of the parser, which repeats what it read.
      const reason = error instanceof SyntaxError ? "it is damaged" : error
      this.saved = { unsure: true }
      return this.say(`can't read the file of a ChatGPT login: ${reason}`)
    }
    const { tokens } = this.saved
    if (tokens) this.hide(tokens.access, tokens.refresh)
  }

  private write = async (saved: Saved) => {
    await replace(this.file, JSON.stringify(saved))
    this.saved = saved
    this.isUnsaved = false
  }
}
