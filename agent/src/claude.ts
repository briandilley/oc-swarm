// One of a person's own Claude plans, used through the unmodified Claude Code in this daemon. It
// only answers. The tools it asks for are OpenCode's, which work in the sandbox. All of their
// plans are in `claude-plans.ts`.
//
// OpenCode can do this by itself, but not for sessions in sandboxes. So this puts its parts
// together. They aren't documented, so an update of OpenCode may change them, and the tests
// with a stand-in for Claude Code find out.

import { Config } from "@opencode/core/config"
import { ClaudeAISDK } from "@opencode/core/plugin/provider/claude-agent/aisdk"
import { ClaudeIO } from "@opencode/core/plugin/provider/claude-agent/claude/io"
import { ClaudeProbe } from "@opencode/core/plugin/provider/claude-agent/claude/probe"
import { ClaudeQueryOptions } from "@opencode/core/plugin/provider/claude-agent/claude/query-options"
import { ClaudeSessions } from "@opencode/core/plugin/provider/claude-agent/claude/sessions"
import { ClaudeStatus } from "@opencode/core/plugin/provider/claude-agent/claude/status"
import { ClaudeInstructions } from "@opencode/core/plugin/provider/claude-agent/instructions"
import { ClaudeProvider } from "@opencode/core/plugin/provider/claude-agent/provider"
import { ClaudeSessionHooks } from "@opencode/core/plugin/provider/claude-agent/session"
import type { Context } from "@opencode/plugin/effect/plugin"
import type { Session } from "@opencode/sdk/effect"
import { Effect, Option, Schedule, Stream } from "effect"

import { checkConnection } from "./chosen"
import { contextOf, PROVIDER, whileSignedIn } from "./claude-context"
import { Folder } from "./claude-files"
import { isInstalled, PROGRAM } from "./claude-programs"
import { name } from "./connections"
import * as memory from "./memory"

/** Where OpenCode names the session of every request. */
const SESSION = "x-opencode-session-id"

type Answer = (options: { headers?: Record<string, string | undefined> }) => Promise<unknown>
type Model = { doStream: Answer; doGenerate: Answer }

/** What the server hears of the plan. Never anything about the login itself. */
export type Plan = {
  type: "plan"
  /** The server's ID. Missing for the plan from before people could have several. */
  id?: string
  /** Whether it can be used. Missing while Claude Code doesn't answer, like the next one. */
  signedIn: boolean | null
  /** Whether there is any login, also one that isn't a plan or that Anthropic refuses. */
  login: boolean | null
  models: { id: string; name: string }[]
  /** Until when Anthropic refuses more, in seconds since 1970. */
  limitedUntil: number | null
  /** Why it can't be used although Claude Code is here, in words to show the person. */
  problem: string | null
}

type Attached = { sessions: ClaudeSessions.Interface; status: ClaudeStatus.Interface; reload: () => Promise<void> }
/** Its types come with Anthropic's package, which isn't here. */
type Known = { value: string; displayName: string }
type Message = Parameters<ClaudeSessions.Request["emit"]>[0]

const LOOK_EVERY = 1_000
const RETRY_AFTER = 30_000
const LONGEST_SIGN_OUT = 15_000
const LONGEST_CLOSE = 10_000
const SIGN_OUT_WAIT = 500
/** For the models to arrive in a sandbox that just got its first prompt. */
const LONGEST_MODELS = "5 seconds"

const ENDED = "Your Claude login on this machine has ended. Sign in to Claude there again, then send your prompt again."
const PAID =
  "Claude Code on this machine is signed in with an account that pays for each use. Sign out, then sign in with your Claude plan."
const BROKEN = "Claude Code doesn't start on this machine. It tries again by itself."
const OUT_OF_MEMORY =
  "Your agents on this machine ran out of memory together, so this one was ended. Send a prompt to continue, " +
  "with fewer agents at work at once. An administrator can also give them more memory."
const NOT_READY = "Claude Code isn't ready on this machine. Try again in a few minutes."

const limitReached = (until: number | null) => {
  const when = until && `${new Date(until * 1000).toISOString().slice(0, 16).replace("T", " ")} UTC`
  return (
    `Your Claude plan has reached its limit${when ? ` until ${when}` : ""}. ` +
    `Send your prompt again ${when ? "then" : "later"}, or choose an API key or a ChatGPT plan for this session.`
  )
}

/** For problems that OpenCode describes as if Claude Code were on the person's computer. */
const explain = (error: Error) => {
  if (error.message.includes("not logged in")) return new Error(ENDED)
  if (error.message.includes("Install Claude Code") || error.message.includes("SDK isn't installed"))
    return new Error(NOT_READY)
  if (error.message.includes("SIGKILL") && memory.hasRunOut()) return new Error(OUT_OF_MEMORY)
  return error
}

/** Whether a login of a plan is there, and not of an account that pays for each use. */
const hasPlan = ({ account }: ClaudeProbe.Result) => ClaudeProbe.isLoggedIn(account) && !account.apiKeySource

export class Claude {
  private allowed = false
  private installed = false
  /** Missing until Claude Code has answered, and again once it doesn't. */
  private probe: ClaudeProbe.Result | undefined
  /** What the files looked like when it did. */
  private seen: string | undefined
  /** Whether a login was there then. */
  private hasLogin = false
  /**
   * Whether OpenCode offers its models. Unlike `isSignedIn`, this stays while Claude Code doesn't
   * answer or Anthropic refuses the login, so that agents at work hear of that in our words.
   */
  private offered = false
  /** What the files looked like when Anthropic refused the login. */
  private refused: string | undefined
  private problem: string | null = null
  private limitedUntil: number | null = null
  /** How often it reached a limit. */
  private limits = 0
  private looking: Promise<void> | undefined
  private signingOut: Promise<true> | undefined
  /** While what used it before still ends. Nothing new starts then, or it would end as well. */
  private ending: Promise<void> | undefined
  private retryAt = 0
  private told = ""
  private tell: ((plan: Plan) => void) | undefined

  private readonly registry = ClaudeSessions.registry()
  private readonly attached = new Set<Attached>()
  /** What Claude Code answers right now, with a way to end each. */
  private readonly answering = new Set<{ id: string | undefined; end: () => void }>()
  /** Copies that no conversation says it has yet. */
  private readonly forks = new Set<string>()
  private readonly folder: Folder
  readonly provider: string

  constructor(
    /** Missing for the plan from before people could have several. */
    readonly id: string | undefined,
    /** Has a context of each, as OpenCode gives them to plugins. */
    private readonly anyContext: Promise<Context>,
    /** Waits for its turn to start Claude Code only to ask about a login. */
    private readonly inTurn: <T>(ask: () => Promise<T>) => Promise<T>,
    private readonly say: (message: string) => void,
    /** Hears of each session where Anthropic refused what was asked, not who asked. */
    private readonly refusedRequest: (session: Session.ID) => void,
  ) {
    this.folder = new Folder(id)
    this.provider = id === undefined ? PROVIDER : name(id)
    setInterval(() => void this.look(), LOOK_EVERY)
  }

  private readonly io: ClaudeIO.Interface = {
    ...ClaudeIO.real,
    which: () => (this.allowed && this.installed ? PROGRAM : undefined),
    env: () => this.folder.environment(),
    spawn: (start: Parameters<Folder["start"]>[0]) => this.folder.start(start),
    sessionExists: (id) => this.folder.hasCopy(id),
    remove: (id) => this.folder.remove(id),
    fork: async (id, upTo) => {
      const fork = await this.folder.fork(id, upTo)
      if (fork) this.forks.add(fork.sessionID)
      return fork
    },
  }

  /** Whether this person may use their plan here. If not, this ends whatever uses it. */
  allow = (allowed: boolean) => {
    if (this.allowed === allowed) return
    this.allowed = allowed
    if (allowed) return void this.look()
    this.probe = undefined
    this.seen = undefined
    this.problem = null
    this.told = ""
    void this.offer(false)
    this.ending ??= this.endNow().finally(() => (this.ending = undefined))
  }

  /** In the background, because one that is stuck takes a while, and other sessions shouldn't wait. */
  private endNow = async () => {
    await this.closeSessions().catch((error) => this.say(`OpenCode can't stop using Claude Code: ${error}`))
    // The login stays, for when this plan may be used here again.
    await this.renewed()
    await this.folder.endAll()
  }

  /** Returns once Claude Code doesn't renew its login any more. */
  renewed = () => this.folder.renewed()

  /** Whether anything is saved for it here, also if the server doesn't want it. */
  isSaved = () => this.folder.hasAnything()

  isAllowed = () => this.allowed

  /** Whether prompts can go to it. Otherwise they have to wait. */
  isReady = () => this.allowed && this.isSignedIn()

  private isSignedIn = () => {
    if (!this.probe || this.refused === this.seen) return false
    return hasPlan(this.probe)
  }

  private offer = async (offered: boolean) => {
    if (this.offered === offered) return
    this.offered = offered
    const all = [...this.attached].map(({ reload }) => reload())
    await Promise.all(all).catch((error) => this.say(`OpenCode can't load the models of a Claude plan again: ${error}`))
  }

  private plan = (): Plan => {
    const signedIn = this.isSignedIn()
    const models = signedIn ? ((this.probe?.models ?? []) as unknown as Known[]) : []
    const { probe } = this
    const paid = !!probe?.account.apiKeySource
    return {
      type: "plan",
      ...(this.id === undefined ? {} : { id: this.id }),
      signedIn: probe ? signedIn : null,
      login: probe ? this.hasLogin || paid || ClaudeProbe.isLoggedIn(probe.account) : null,
      models: models.filter(({ value }) => value !== "default").map((one) => ({ id: one.value, name: one.displayName })),
      limitedUntil: this.limitedUntil,
      problem: !probe ? this.problem : this.refused === this.seen ? ENDED : paid ? PAID : null,
    }
  }

  /** Says how it is now, and again after each change. Nobody hears it until it is known. */
  follow = (tell: (plan: Plan) => void) => {
    this.tell = tell
    this.told = ""
    this.changed()
  }

  private changed = () => {
    if (!this.allowed || (!this.probe && !this.problem)) return
    const plan = this.plan()
    const text = JSON.stringify(plan)
    if (text === this.told || !this.tell) return
    this.told = text
    this.tell(plan)
  }

  /** Notices when Claude Code arrives, and when somebody signs in or out. */
  private look = () => (this.looking ??= this.lookNow().finally(() => (this.looking = undefined)))

  private lookNow = async () => {
    if (!this.allowed || this.ending) return
    if (this.limitedUntil && this.limitedUntil * 1000 < Date.now()) this.limitedUntil = null
    this.installed = await isInstalled()
    const seen = await this.folder.look()
    if (this.installed && seen !== this.seen && Date.now() >= this.retryAt) await this.inTurn(() => this.ask(seen))
    this.changed()
  }

  /** Asks Claude Code about its login and models. Costs nothing, but takes some seconds. */
  private ask = async (seen: string) => {
    // It may have been signed out while this waited.
    if (!this.allowed || this.ending) return
    await this.folder.prepare()
    const probe = ClaudeProbe.run(ClaudeQueryOptions.base({ executable: PROGRAM, io: this.io }))
    const result = await Effect.runPromise(Effect.result(probe))
    if (!this.allowed) return
    if (result._tag === "Failure") {
      this.say(`Claude Code doesn't answer: ${result.failure.cause}`)
      this.problem = BROKEN
      // What it said before may not be true any more, for example that nobody is signed in.
      this.probe = undefined
      this.seen = undefined
      this.retryAt = Date.now() + RETRY_AFTER
      return
    }
    // Before any prompt that waits for this plan can start.
    await this.offer(hasPlan(result.success))
    if (!this.allowed) return
    this.problem = null
    this.probe = result.success
    this.seen = seen
    this.hasLogin = this.folder.hasLogin()
    for (const { status } of this.attached) await Effect.runPromise(this.report(status))
    // Nothing goes on with what an ended daemon left unfinished.
    await this.forgetCopies().catch((error) => this.say(`can't delete old copies: ${error}`))
  }

  private report = (status: ClaudeStatus.Interface) =>
    this.probe ? status.report({ type: "ready", probe: this.probe }) : Effect.void

  /** Signs out in the background, because other sessions shouldn't wait for that. Returns
   * whether it is done. The server asks until it is. */
  signOut = async () => {
    this.signingOut ??= this.signOutNow().then(() => true)
    const later = new Promise<false>((resolve) => setTimeout(resolve, SIGN_OUT_WAIT, false))
    const done = await Promise.race([this.signingOut, later]).catch((error) => {
      this.signingOut = undefined
      throw error
    })
    if (done) this.signingOut = undefined
    return done
  }

  /** Deletes everything that Claude Code kept as well. */
  private signOutNow = async () => {
    this.probe = undefined
    this.seen = undefined
    this.refused = undefined
    this.limitedUntil = null
    await this.offer(false)
    await this.ending
    await this.closeSessions()
    if (await isInstalled()) {
      const timeout = new Promise<"late">((resolve) => setTimeout(resolve, LONGEST_SIGN_OUT, "late"))
      const code = await Promise.race([this.folder.byHand(["auth", "logout"], "ignore"), timeout])
      if (code !== 0) this.say(`Claude Code didn't sign out by itself: ${code}`)
    }
    await this.folder.deleteAll()
    const storage = await this.storage()
    for (const key of await this.records(storage)) await Effect.runPromise(storage.remove(key))
    // The one without an ID gets its next login with the same name for what it saved.
    if (this.id !== undefined) await Effect.runPromise(storage.remove(MODELS))
  }

  /** OpenCode waits for each Claude Code to confirm that it stops, and one that is stuck never does. */
  private closeSessions = async () => {
    const closed = Effect.runPromise(this.registry.close()).then(() => true)
    const inTime = () => Promise.race([closed, new Promise<false>((resolve) => setTimeout(resolve, LONGEST_CLOSE, false))])
    if (await inTime()) return
    this.say("Claude Code didn't stop by itself, so it was ended")
    await this.folder.endAll()
    // OpenCode notices that, and saves what it knows of the conversations. That has to come before
    // everything is deleted.
    if (!(await inTime())) this.say("OpenCode still waits for a Claude Code that was ended")
  }

  /** Forgets sessions and deletes Claude Code's copies of them. */
  forget = async (sessionIDs: Session.ID[]) => {
    const storage = await this.storage()
    // They share what runs, so any of them can end it.
    const [any] = this.attached
    if (any) for (const id of sessionIDs) await Effect.runPromise(any.sessions.remove(id))
    for (const key of await this.records(storage))
      if (sessionIDs.some((id) => key === RECORDS + id || key.startsWith(`${RECORDS}${id}:`)))
        await Effect.runPromise(storage.remove(key))
    await this.forgetCopies()
  }

  /** What OpenCode's parts and this save, only for this plan. */
  private storage = async () => this.own(await this.anyContext).storage

  private own = (context: Context) =>
    whileSignedIn(this.id === undefined ? context : contextOf(context, this.id, this.provider), () => this.offered)

  private records = async (storage: Context["storage"]) => {
    const keys: string[] = []
    let after: string | undefined
    do {
      const page = await Effect.runPromise(storage.scan({ prefix: RECORDS, ...(after ? { after } : {}) }))
      keys.push(...page.entries.map(({ key }) => key))
      after = page.next
    } while (after)
    return keys
  }

  private forgetCopies = async () => {
    const storage = await this.storage()
    const known = new Set(this.forks)
    for (const key of await this.records(storage)) {
      const record = (await Effect.runPromise(storage.get(key))) as { claudeSessionID?: string } | undefined
      if (record?.claudeSessionID) known.add(record.claudeSessionID)
    }
    await this.folder.deleteCopies(known)
  }

  /**
   * Ends when the agent is stopped. OpenCode itself only cancels a request once the next part
   * of the answer arrives, and until then Claude Code would work on, and new prompts wait.
   */
  private untilStopped = (id: string | undefined) =>
    Effect.callback<never>((resume) => {
      const one = { id, end: () => resume(Effect.interrupt) }
      this.answering.add(one)
      return Effect.sync(() => this.answering.delete(one))
    })

  /** Refuses what a session's owner didn't choose this for. `run` is too late, because it isn't
   * told whose title it writes. */
  private onlyWhereChosen = (context: Context) =>
    context.aisdk.hook(
      "sdk",
      (event) =>
        Effect.sync(() => {
          const sdk: { languageModel: (id: string) => Model } | undefined = event.sdk
          if (!sdk) return
          const languageModel = (id: string) => {
            const model = sdk.languageModel(id)
            // OpenCode only uses the first, but an update may change that.
            for (const way of ["doStream", "doGenerate"] as const) {
              const answer = model[way].bind(model)
              model[way] = async (options) => {
                await Effect.runPromise(checkConnection(context, options.headers?.[SESSION], this.provider))
                return answer(options)
              }
            }
            return model
          }
          event.sdk = { ...sdk, languageModel }
        }),
      { providerID: PROVIDER },
    )

  /** Puts what goes wrong into words that help, and remembers what the server has to know. */
  private watch = (request: ClaudeSessions.Request): ClaudeSessions.Request => {
    const limitsBefore = this.limits
    let until: number | null = null
    let rejected = false
    let reason: string | undefined
    const emit = (message: Message) => {
      if (message.type === "rate_limit_event") {
        const { status, resetsAt, ...rest } = message.rate_limit_info
        rejected = status === "rejected"
        until = (rejected && resetsAt) || null
        // OpenCode would add the time in its own way.
        return request.emit({ ...message, rate_limit_info: { ...rest, status } })
      }
      if (message.type === "assistant" && message.parent_tool_use_id === null && message.error) reason = message.error
      if (message.type !== "result") return request.emit(message)
      const status = message.subtype === "success" ? (message.api_error_status ?? 0) : 0
      const failed = message.subtype !== "success" || message.is_error || status >= 400
      let text: string | undefined
      if (failed && (reason === "rate_limit" || (rejected && status === 429))) {
        this.limits += 1
        this.limitedUntil = until
        text = limitReached(until)
      } else if (failed && reason === "authentication_failed") {
        this.refused = this.seen
        text = ENDED
      } else if (!failed) {
        // An answer begun before the limit, such as a title, doesn't say that it is over.
        if (this.limits === limitsBefore) this.limitedUntil = null
      } else if (request.sessionID && (reason === "invalid_request" || status === 400 || status === 413)) {
        // OpenCode only passes on the words.
        this.refusedRequest(request.sessionID as Session.ID)
      }
      this.changed()
      if (!text) return request.emit(message)
      request.emit(message.subtype === "success" ? { ...message, result: text } : { ...message, errors: [text] })
    }
    return { ...request, emit }
  }

  /** Sets it up in one sandbox, until the scope ends. */
  attach = (shared: Context) =>
    Effect.gen({ self: this }, function* () {
      const context = this.own(shared)
      const { io } = this
      const status = {
        ...(yield* ClaudeStatus.make(io, () => Effect.succeed({}))),
        // One question is enough for all sandboxes.
        refresh: () => Effect.void,
      }
      const { directory } = context.location
      const sessions = yield* this.registry.attach({ io, status, storage: context.storage, directory })
      // As OpenCode, so that its news of this go into its own log.
      const run = Effect.runPromiseWith(yield* Effect.context<never>())
      const attached = { sessions, status, reload: () => run(context.provider.reload()) }
      yield* Effect.acquireRelease(
        Effect.sync(() => this.attached.add(attached)),
        () => Effect.sync(() => this.attached.delete(attached)),
      )
      yield* context.event
        .subscribe({
          types: ["session.execution.succeeded", "session.execution.failed", "session.execution.interrupted"],
        })
        .pipe(
          Stream.runForEach((event) => {
            const { sessionID } = event.data
            if (event.type === "session.execution.interrupted")
              for (const { id, end } of [...this.answering]) if (id === sessionID) end()
            return sessions.idle(sessionID)
          }),
          Effect.forkScoped({ startImmediately: true }),
        )
      // Its owner chose another plan for it, so don't keep the Claude Code of this one either.
      yield* context.event.subscribe({ types: ["session.step.started"] }).pipe(
        Stream.runForEach(({ data }) =>
          data.model.providerID === this.provider ? Effect.void : sessions.retire(data.sessionID),
        ),
        Effect.forkScoped({ startImmediately: true }),
      )
      // A subagent that is done rarely gets more to do, so don't keep Claude Code for it.
      yield* context.session.hook("experimental.idle", ({ sessionID, background }) =>
        Effect.gen(function* () {
          if (background.length > 0) return
          const session = yield* context.session.get({ sessionID }).pipe(Effect.option)
          if (Option.isSome(session) && session.value.parentID) yield* sessions.retire(sessionID)
        }),
      )
      yield* ClaudeProvider.register(context, status, io)
      yield* ClaudeAISDK.register(context, {
        ...sessions,
        run: (request) =>
          sessions.run(this.watch(request)).pipe(
            Effect.raceFirst(this.untilStopped(request.sessionID ?? request.sourceID)),
            Effect.mapError(explain),
          ),
      })
      yield* this.onlyWhereChosen(context)
      yield* ClaudeSessionHooks.register(context).pipe(
        // It only looks for a limit to the length of answers there.
        Effect.provideService(Config.Service, { entries: () => Effect.succeed([]) } as never),
      )
      yield* ClaudeInstructions.register(context)
      if (!this.isReady()) return
      // The first prompt has to find the models.
      yield* this.report(status)
      yield* context.storage.get(MODELS).pipe(
        Effect.flatMap((models) => (models ? Effect.void : Effect.fail("missing"))),
        Effect.retry({ schedule: Schedule.spaced("50 millis") }),
        Effect.timeoutOption(LONGEST_MODELS),
        Effect.ignore,
      )
    })
}

/** Where OpenCode's parts keep what they know, in the storage of this plan. */
const RECORDS = "sessions/"
const MODELS = "models"
