// All Claude plans of a person here. Each has a folder, a provider and a state of its own, and
// nothing ever moves from one to another by itself. The plan from before people could have
// several has no ID here, and stays as it was.

import type { Context, Plugin } from "@opencode/plugin/effect/plugin"
import type { Session } from "@opencode/sdk/effect"
import { Effect, type Scope } from "effect"

import { Claude, type Plan } from "./claude"
import { withHooks } from "./claude-context"
import { savedPlans } from "./claude-files"

/** A sandbox that is open, and how to add a plan to it. */
type Open = { add: (plan: Claude) => Promise<void> }

/** How long one plan waits for another to answer. One that hangs must not hold up the others. */
const LONGEST_TURN = 5_000

export class ClaudePlans {
  private readonly first: Claude
  /** Also those that were signed out, because OpenCode may still know them. */
  private readonly others = new Map<string, Claude>()
  private readonly open = new Set<Open>()
  private readonly anyContext = Promise.withResolvers<Context>()
  private tell: ((plan: Plan) => void) | undefined
  /** Ends once the last one that asks Claude Code about its login is done, or takes too long. */
  private turn: Promise<unknown> = Promise.resolve()

  constructor(
    private readonly say: (message: string) => void,
    private readonly refusedRequest: (session: Session.ID) => void,
  ) {
    this.first = this.make()
  }

  private make = (id?: string) => {
    const plan = new Claude(id, this.anyContext.promise, this.inTurn, this.say, this.refusedRequest)
    plan.follow(this.pass)
    return plan
  }

  private pass = (plan: Plan) => this.tell?.(plan)

  /** Claude Code needs a lot of memory for that. A daemon that starts could run out with all at once. */
  private inTurn = async <T>(ask: () => Promise<T>): Promise<T> => {
    const before = this.turn
    const { promise, resolve } = Promise.withResolvers<void>()
    this.turn = promise
    await before
    const late = setTimeout(resolve, LONGEST_TURN)
    try {
      return await ask()
    } finally {
      clearTimeout(late)
      resolve()
    }
  }

  private all = () => [this.first, ...this.others.values()]
  private of = (id: string | undefined) => (id === undefined ? this.first : this.others.get(id))

  /** Which plans may be used here. All others stay unused, whatever is here of them. */
  allow = async (first: boolean, ids: string[]) => {
    this.first.allow(first)
    for (const [id, plan] of this.others) if (!ids.includes(id)) plan.allow(false)
    for (const id of ids) (await this.add(id)).allow(true)
  }

  private add = async (id: string) => {
    const known = this.others.get(id)
    if (known) return known
    const plan = this.make(id)
    this.others.set(id, plan)
    for (const sandbox of this.open) await sandbox.add(plan)
    return plan
  }

  /** Whether prompts for it can't start yet. Without an ID, this is the plan from before. */
  isPending = (id?: string) => {
    const plan = this.of(id)
    return !!plan && (id === undefined || plan.isAllowed()) && !plan.isReady()
  }

  /** Whether this is one that the server wants here. */
  has = (id: string) => !!this.others.get(id)?.isAllowed()

  /** Says how each plan is now, and again after each change. */
  follow = (tell: (plan: Plan) => void) => {
    this.tell = tell
    for (const plan of this.all()) plan.follow(this.pass)
    return () => {
      if (this.tell === tell) this.tell = undefined
    }
  }

  /** What is saved here, also of plans that the server doesn't want. */
  saved = async () => ({ claude: this.first.isSaved(), claudePlans: await savedPlans() })

  /** For a daemon that is about to stop. Returns once every login that Claude Code renews is saved. */
  end = () => Promise.all(this.all().map((plan) => plan.renewed()))

  /** Returns whether it is done. The server asks until it is. */
  signOut = async (id?: string) => {
    // After a restore, the server may not know it, and then this doesn't either.
    const plan = id === undefined ? this.first : await this.add(id)
    return plan.signOut()
  }

  /** Forgets sessions and deletes Claude Code's copies of them. */
  forget = async (sessions: Session.ID[]) => {
    // Any of them may have worked in it once. A daemon that just started may hear of this before it
    // hears which plans there are.
    for (const id of await savedPlans()) await this.add(id)
    for (const plan of this.all()) await plan.forget(sessions)
  }

  /** If that fails, only this plan can't be used there. */
  private attach = (context: Context, plans: Set<Claude>, plan: Claude) =>
    Effect.suspend(() => {
      if (plans.has(plan)) return Effect.void
      plans.add(plan)
      return plan.attach(context)
    }).pipe(Effect.catch((error) => Effect.sync(() => this.say(`can't use a Claude plan in a sandbox: ${error}`))))

  readonly plugin: Plugin = {
    id: "swarm-claude",
    effect: (original) =>
      Effect.gen({ self: this }, function* () {
        this.anyContext.resolve(original)
        if (!original.location.workspaceID) return
        const context = yield* withHooks(original)
        const run = Effect.runPromiseWith(yield* Effect.context<Scope.Scope>())
        const plans = new Set<Claude>()
        const sandbox: Open = { add: (plan) => run(this.attach(context, plans, plan)) }
        yield* Effect.acquireRelease(
          Effect.sync(() => this.open.add(sandbox)),
          () => Effect.sync(() => this.open.delete(sandbox)),
        )
        for (const plan of this.all()) yield* this.attach(context, plans, plan)
      }),
  }
}
