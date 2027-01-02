import type { FormState, SessionInfo } from "@opencode/client"
import type { Context, Destination } from "@opencode/plugin/tui/context"
import { randomUUID } from "node:crypto"
import { hostname } from "node:os"
import { setTimeout as sleep } from "node:timers/promises"
import { createSignal } from "solid-js"

import { versionsWith } from "./about.ts"
import { openAccounts, signInThere } from "./accounts.ts"
import type { Repository } from "./address.ts"
import { openGitHub } from "./github.ts"
import { type Account, forget, isMissing, load, prepare, save } from "./account.ts"
import { allow } from "./allowed.ts"
import { type OfBot, ON_ITS_PAGE, pathOfBot, titleWithBot } from "./bots.ts"
import { openInBrowser } from "./browser.ts"
import type { Server } from "./certificate.ts"
import { partsOf, whyFixed } from "./change-model.ts"
import { PRIVACY } from "./chatgpt.ts"
import { openClaudePlans } from "./claude.ts"
import { pageOf } from "./computers.ts"
import { configured } from "./configured.ts"
import type { askForServer } from "./connect.tsx"
import type { askHow, askToRead } from "./how.tsx"
import type { Answer, Question } from "./conversation.ts"
import { detailsOf } from "./details.ts"
import { type Dropped, keepWhole, onDrop } from "./drop.ts"
import { onceSeen } from "./early.ts"
import { readKey, type Saved, savedAccounts } from "./keys.ts"
import { Link, Pace } from "./link.ts"
import { agentOf, type Asks, folderOf, prepareFolder, PROVIDER, type Start, State, stillAsks, UNANSWERED } from "./native-session.ts"
import { aboutStart } from "./new-session.ts"
import { misses } from "./missed.ts"
import { checkPlace } from "./place.ts"
import { choosePlan, waits } from "./planned.ts"
import { Ports } from "./ports.ts"
import { type Whole, wholeIn } from "./reading.ts"
import type { Checked } from "./repositories.ts"
import { type Local, localRepository } from "./repository.ts"
import {
  type Access,
  addConnection,
  addedConnection,
  answer,
  approvePlan,
  type Asking,
  changeHow,
  changeNewSessions,
  chatgptPlans,
  checkStart,
  type Choice,
  type Chosen,
  connectionChoices,
  connectionsToExtend,
  endPlan,
  gitAccounts,
  type GoesOn,
  HAS_REPOSITORIES,
  isChatgpt,
  longWork,
  type Machine,
  machines,
  modelOf,
  models,
  needsApproval,
  newSessions,
  NO_PLANS,
  type OfBots,
  type NewConnection,
  parseAddress,
  type Plan,
  plan,
  plans,
  Problem,
  progress,
  questions,
  Renewed,
  type Session,
  session,
  sessions,
  sessionsOfBots,
  signOut,
  start,
  type Started,
  swarmVersion,
  Unknown,
  Unreachable,
  versionAt,
  whereIs,
} from "./server.ts"
import { chooseStart, EMPTY_FOLDER } from "./start-with.ts"
import { stateOf } from "./state.ts"
import { chooseShared } from "./share.ts"
import { accountOf, type Kept, Sharing } from "./sharing.ts"
import { isSharedId } from "./speaks.ts"
import { inFours, inLine, plain, shortened, titleOf, worked } from "./text.ts"
import { keepUnread } from "./unread.ts"
import type { Helpers } from "./where.ts"
import { ASKS, LET_IT, onceRead, WITHOUT_ASKING } from "./without-asking.ts"

export const ID = "oc-swarm"
/** The list of remote sessions, both as a page and as a panel. */
export const SESSIONS = "oc-swarm.sessions"
/** The panel with the agents of a plan. */
export const AGENTS = "oc-swarm.agents"
/** The command that shows what an agent asks. */
export const ANSWER = "oc-swarm.answer"
/** The command that changes how an agent works, also without OpenCode's key for it. */
export const HOW = { id: "oc-swarm.without-asking", slash: "swarm-without-asking" }

const SYSTEMS = { linux: "Linux", windows: "Windows", macos: "macOS" }
const NETWORKS = { normal: "Normal network", proxy: "Through the proxy" }
const STATES = { online: "Online", draining: "Draining, no new work", offline: "Offline" }
const SLOW = 1_000
/** How long OpenCode may take to start the part of the plugin in its server, in milliseconds. */
const STARTS_WITHIN = 30_000
/** How often to ask whether an agent waits for the person, in milliseconds, and how often at
 * most while the server doesn't answer. */
const OFTEN = 5_000
/** How long a question may take until it opens in OpenCode. */
const OPENS_WITHIN = 8_000
const SELDOM = 60_000
/** How long the server may still name a question after its answer, in milliseconds. That is longer than an answer may take to get
 * there. If it never does, the question waits again. */
const ON_ITS_WAY = 15_000
/** How soon to ask again what waits after an answer, in milliseconds, until the server has it. One answer can be about more than
 * its own question, and only the server says which. */
const CATCHES_UP = 1_000
/** The same while the person waits for something. */
const LONGEST_WAIT = 15_000
/** How often to look for machines that the person could set up, and for agents that work for hours. */
const MACHINES_EVERY = 60_000
/** How many notices of agents that work for hours are remembered. */
const MOST_NOTICES = 500

/** Isn't from the server, and won't pass by itself. */
const NEVER_ARRIVED = 499
const NOT_ANSWERED = "The connection was lost before your answer arrived, so the agent still waits for it."
const NO_MACHINES = ["No machines yet", "You can't use any machine yet. Ask an administrator to add you to one."] as const
const NOT_ADDED = "The connection was lost before the key arrived, so nothing was added."
/** What the server takes as the name of an AI connection. */
const LONGEST_NAME = 60

const LOOKING = "Looking at your local repository…"
/** How much OpenCode's large dialogs have for the text of a row, and how much of a title is always there. */
const ROW = 78
const SHORTEST_TITLE = 20
/** How long OpenCode's terminal may take to hear from its server that a session changed, in milliseconds. */
const HEARS_WITHIN = 5_000
/** While the person searches, OpenCode shows this where the state was. */
const REMOTE = "Remote sessions"
const OF_BOTS = "Sessions of your bots"
/** What a session uses, or used last. The first one is suggested. */
type Used = Pick<Session, "aiConnectionId" | "model">
/** What someone without any other AI connection can choose. */
const NEW_KEY: Choice = { id: "", name: "" }

/** Where a new session can work: one of the person's sandboxes, or a machine without any. */
type Place = { machine: Machine; id?: string; name?: string; direct?: boolean; unavailable?: string | null }

/** The person's own sessions, and those of their bots. */
export type Every = { own: Session[]; ofBots: OfBots }

/** A code that waits for the person to approve it in their browser. */
type Waiting = Started & Server & {
  /** Whether the dialog with the code is open. */
  shown: boolean
  /** What to go on with, if this device is signed in and only has to be approved again. */
  again?: More
}
/** Something that this device can only do once the person has approved it again. */
type More = {
  /** The command for it. */
  slash: string
  /** Such as this, as devices can do more now. */
  such: string
  /** Where they can do it in their browser instead. */
  page: string
  then: () => Promise<void>
}
/** Where a new session begins, and with what. */
type To = { machine: Machine; sandbox: string; name: string; model: string; local: Local | undefined }
/** What our own dialogs ask. They come from outside, because Node runs the tests of this file and can't load a .tsx. */
export type Dialogs = { askForServer: typeof askForServer; askHow: typeof askHow; askToRead: typeof askToRead }

export class Swarm {
  private readonly context: Context
  /** The connection to the server, and whether it was lost for longer than a moment. */
  readonly link: Link
  readonly lost: () => boolean
  private readonly stopped = new AbortController()
  private waiting?: Waiting
  /** Where the person was before one of our pages. */
  private before: Destination = { type: "home" }
  /** The sessions as they were last, to have something to show at once. */
  known: Every | undefined
  /** The remote session that was opened last. */
  latest = ""
  /** Where the person is signed in. */
  server = ""
  /** Whether it is known that nobody is signed in here. */
  readonly isOutside: () => boolean
  private readonly setOutside: (outside: boolean) => void
  /** What was on its way when the connection was lost, until it is known whether it arrived:
   * an answer to a plan or to a question. */
  readonly unsure: () => ReadonlySet<string>
  private readonly setUnsure: (unsure: ReadonlySet<string>) => void
  /** What agents wait for the person to answer. */
  readonly asking: () => Asking[]
  private readonly setAsking: (asking: Asking[]) => void
  /** The agents that have worked for hours, and still do. */
  readonly goingOn: () => GoesOn[]
  private readonly setGoingOn: (all: GoesOn[]) => void
  /** The session whose conversation is on the screen, with everything its agent asks. */
  private readonly onPage: () => string
  readonly setShown: (session: string) => void
  /** The questions that the person was told about. */
  private readonly told = new Set<string>()
  /** Those that opened in a session of OpenCode, which tells the person by itself. */
  private readonly opened = new Set<string>()
  /** The answers on their way, so that no second one can overtake the first. */
  private readonly sending = new Set<string>()
  /** The questions that just got an answer here, and until when a list that still has them is out of date. */
  private readonly answered = new Map<string, { until: number; one: Asking | undefined }>()
  /** Aborted once the server has something new about what waits, or will have it in a moment. */
  private news = new AbortController()
  /** When the person last used the keyboard. */
  private typed = 0
  /** Whether the person heard that something needs an update. */
  private toldUpdate = false
  /** The machines that the person set up or was told about, also by an earlier OpenCode. */
  private seen?: ReturnType<typeof seenIn>
  /** What the person heard about agents that work for hours, in any OpenCode here, and which of those they opened. */
  private heard?: ReturnType<typeof heardIn>
  /** What remote agents may use on this computer. */
  private sharing?: Sharing
  /** Ports of the person's sandboxes that are open on this computer. */
  readonly ports: Ports

  private readonly dialogs: Dialogs
  /** Grows when the person changed here how an agent works. */
  readonly howChanged: () => number
  private readonly setHowChanged: (times: number) => void

  constructor(context: Context, dialogs: Dialogs) {
    this.context = context
    this.dialogs = dialogs
    ;[this.howChanged, this.setHowChanged] = createSignal(0)
    const [lost, setLost] = createSignal(false)
    this.lost = lost
    this.link = new Link(setLost)
    ;[this.isOutside, this.setOutside] = createSignal(false)
    ;[this.unsure, this.setUnsure] = createSignal<ReadonlySet<string>>(new Set())
    ;[this.asking, this.setAsking] = createSignal<Asking[]>([])
    ;[this.goingOn, this.setGoingOn] = createSignal<GoesOn[]>([])
    ;[this.onPage, this.setShown] = createSignal("")
    this.ports = new Ports({
      context,
      link: this.link,
      left: this.stopped.signal,
      load,
      request: (account, ask) => this.request(account, ask),
      ask: (request) => this.ask(request),
      signedIn: (run) => this.signedInFirst(run),
      patiently: (answer) => this.patiently(answer),
      sandboxHere: () => this.sandboxHere(),
    })
  }

  /** Notices from now on what makes it worth trying again: the computer woke up, or the
   * person does something. */
  begins() {
    const { renderer } = this.context
    const { hurry } = this
    const types = () => {
      this.typed = Date.now()
      this.looksAt(this.native()?.remote)
    }
    const comes = () => this.looksAt(this.native()?.remote)
    renderer.keyInput.on("keypress", hurry)
    // First, so that the listeners below still hear of what it keeps.
    this.formsOf = keepUnread(this.context, () => this.native()?.local, () => this.typed, this.stopped.signal)
    // Before all others, because OpenCode keeps the keys to itself that do something there, such as Enter.
    renderer.keyInput.prependListener("keypress", types)
    renderer.keyInput.prependListener("paste", types)
    const session = () => this.native()?.local
    const whole = keepWhole(this.context, session)
    renderer.keyInput.prependListener("keypress", whole)
    const paste = onDrop(this.context, session, this.drop)
    renderer.keyInput.on("paste", paste)
    renderer.on("focus", hurry)
    renderer.on("focus", comes)
    this.stopped.signal.addEventListener("abort", () => {
      renderer.keyInput.off("keypress", hurry)
      renderer.keyInput.off("keypress", types)
      renderer.keyInput.off("keypress", whole)
      renderer.keyInput.off("paste", types)
      renderer.keyInput.off("paste", paste)
      renderer.off("focus", hurry)
      renderer.off("focus", comes)
    })
    this.link.watchClock(this.stopped.signal)
    const forget = this.context.data.on("form.created", ({ data }) => {
      const { asks } = (data.form.metadata?.swarm ?? {}) as { asks?: Asks }
      if (!asks) return
      this.opened.add(`${asks.remote}/${asks.question}`)
      this.asksAgain(asks)
    })
    this.stopped.signal.addEventListener("abort", forget)
    // Also those of sessions that aren't on the screen, whoever answers them there.
    for (const what of ["form.replied", "form.cancelled"] as const) {
      const ended = this.context.data.on(what, ({ data }) => void this.closed(data.sessionID, data.id))
      this.stopped.signal.addEventListener("abort", ended)
    }
    void this.tellProblem()
    void load().then(async (account) => this.setOutside(!account && (await isMissing())))
    this.seen = seenIn(this.context)
    this.heard = heardIn(this.context)
    this.sharing = new Sharing({
      keep: this.context.storage.store<Kept>("sharing", { initial: { choices: [], allowed: [] } }),
      link: this.link,
      load,
      isSignedOut: isMissing,
      configured: () => configured(this.context.client, this.folder()),
      request: (account, ask) => this.request(account, ask),
      tell: (title, message) => this.context.ui.toast.show({ title, message: `${message} Run /swarm-share to see it.`, variant: "warning" }),
    })
    void this.sharing.run(this.stopped.signal)
    void this.watch()
    void checkPlace(this.context, ID, this.folder(), this.stopped.signal).catch(() => {})
  }

  private hurry = () => this.link.hurry()

  /** The questions of a session that OpenCode knows, also those that aren't on the screen while the person types. */
  formsOf: Context["data"]["session"]["form"]["list"] = (...of) => this.context.data.session.form.list(...of)

  /** Leaves nothing of ours on the screen. */
  stop = () => {
    this.stopped.abort()
    if (this.waiting?.shown) this.context.ui.dialog.clear()
    this.leave()
  }

  /** Lets the person choose a machine or a remote session, or signs in first. */
  open = () => this.openWith(() => this.pick())
  /** Shows them in a list that stays next to the chat. */
  openList = () => this.openWith(() => this.showSessions())
  /** What to open, also after the person signed in. */
  private opens = () => this.pick()
  private openWith(open: () => Promise<void>) {
    this.opens = open
    return this.signedInFirst(open)
  }

  /** Lets the person choose a machine or a remote session, and opens it as a session of OpenCode. */
  private async pick(): Promise<void> {
    // The other part of the plugin may still start, or never does.
    const missing = await this.patiently(this.problemHere(), "Looking whether remote sessions can open here…")
    if (missing) return this.openOnWeb("/sessions", missing)
    const [all, { own: earlier, ofBots }] = await this.patiently(Promise.all([this.ask(machines), this.every()]))
    if (!all.length && !earlier.length && !ofBots.hasBots) return this.tell(...NO_MACHINES)
    const waits = (one: Session) => stateOf(one).tone === "warning"
    const { dialog } = this.context.ui
    const row = (one: Session) => {
      const { label } = stateOf(one)
      // Its thread calls people already, so what a bot asks stays with its other sessions.
      const category = one.bot ? OF_BOTS : waits(one) ? "Needs you" : REMOTE
      // OpenCode would cut off what comes after a long title.
      const room = ROW - one.machineName.length - Math.max(label.length, (one.bot ? OF_BOTS : REMOTE).length) - 2
      return {
        title: shortened(titleWithBot(one), Math.max(room, SHORTEST_TITLE)),
        value: { session: one },
        description: one.machineName,
        footer: label,
        category,
      }
    }
    const approve = { title: "Approve this device again", value: "approve" as const, description: "to use them here", category: OF_BOTS }
    const choose = () => dialog.select<{ session: Session } | Place | "approve">({
      title: "Remote agents",
      placeholder: "Search machines and sessions",
      options: [
        ...earlier.filter(waits).map(row),
        ...all.flatMap((machine) => {
          const category = "New session on"
          if (!machine.personal.length)
            return [{ title: machine.unavailable ? machine.name : `Set up ${machine.name}`, value: { machine }, description: aboutMachine(machine), category }]
          return machine.personal.map((one) => {
            const place = { machine, ...one }
            const footer = footerOf(place)
            return { title: nameOf(place), value: place, description: aboutMachine(machine, one.direct), category, footer: footer === STATES.online ? undefined : footer }
          })
        }),
        ...earlier.filter((one) => !waits(one)).map(row),
        ...ofBots.sessions.map(row),
        ...(ofBots.hasBots && !ofBots.mayUse ? [approve] : []),
      ],
    })
    const chosen = await onceSeen(this.context, () => {
      const choice = choose()
      dialog.set({ size: "large" })
      return choice
    })
    if (!chosen) return
    if (chosen === "approve") return this.approveForBots()
    if ("session" in chosen) return this.openNative(chosen.session)
    const { machine, id, unavailable } = chosen
    const problem = machine.unavailable ?? unavailable
    if (problem) return this.tell(`${nameOf(chosen)} can't be used`, problem)
    if (!id) return this.setUp([machine])
    await this.startIn({ machine, sandbox: id, name: nameOf(chosen) }, earlier)
  }

  /** Asks what else a new session needs, and opens it as a session of OpenCode. */
  private async startIn(place: { machine: Machine; sandbox: string; name: string }, earlier: Session[], preferred?: Choice) {
    const { machine, sandbox, name } = place
    // Meanwhile, because it may take a moment.
    const looking = this.lookHere()
    const missing = await this.patiently(this.prepare(machine.name))
    if (missing) return this.openOnWeb("/sessions/new", missing)
    const connection = await this.chooseConnection(earlier, machine.id, preferred)
    const model = connection && (await this.chooseModel(connection, earlier))
    if (!connection || !model) return
    const local = await this.patiently(looking, LOOKING)
    await this.startWith(local?.repository ?? EMPTY_FOLDER, { machine, sandbox, name, model: `${connection.id}/${model}`, local })
  }

  /** Says what the agent starts with and what it won't get, before anything starts. The person can also change it. */
  private async startWith(start: Repository, to: To, isChosen = false): Promise<void> {
    const { machine, sandbox, name, local } = to
    const { dialog } = this.context.ui
    // What they only have open here leaves this computer once they want to start with it, and not before.
    let checked = isChosen ? await this.check(start, to) : undefined
    // Nothing can be in the way of an empty folder, and whoever chose it knows what it is.
    while (!isChosen || start.address) {
      const answer = dialog.confirm({
        title: `New session on ${name}`,
        message: aboutStart(start, local, this.server, machine.startsWithoutAsking, checked),
        label: { confirm: checked?.problem ? "Start anyway" : "Start", cancel: "Change" },
      })
      dialog.set({ size: "large" })
      const isRight = await answer
      if (isRight === undefined) return
      if (!isRight) {
        // Newer versions of OpenCode also say no for Esc, so Esc in the list has to end this.
        const other = await this.chooseStart(to)
        return other && this.startWith(other, to, true)
      }
      if (checked) break
      checked = await this.check(start, to)
      if (!checked?.problem) break
    }
    const gitAccount = await this.whichAccount(checked, start)
    if (gitAccount === undefined) return
    await this.createNative(machine.name, { machine: machine.id, sandbox, ...start, ...(gitAccount && { gitAccount }) }, to.model)
  }

  /** Lets the person choose from their repositories, or anything else. */
  private chooseStart = (to: To): Promise<Repository | undefined> =>
    chooseStart(
      {
        context: this.context,
        ask: (request) => this.ask(request),
        patiently: (answer, message) => this.patiently(answer, message),
        tell: (title, message) => this.tell(title, message),
        sandbox: to.sandbox,
        connect: this.showGitHub,
        approve: () =>
          this.approveAgain({
            slash: "swarm",
            such: "seeing the names of your repositories",
            page: "/sessions/new",
            then: async () => {
              const start = await this.chooseStart(to)
              if (start) await this.startWith(start, to, true)
            },
          }),
      },
      to.local,
    )

  /** What this version of OpenCode can't do with remote sessions. Another folder can have a problem of its own. */
  private problemHere = (directory?: string) =>
    this.inServer((state) => state.problem({}, directory ? { location: { directory } } : undefined)).then(
        (answer) => (answer as { problem: string }).problem,
        () => "The part of the swarm's plugin that shows remote sessions didn't start. Run /restart, and if that doesn't help, update the plugin.",
      )

  /** The machine's session that is on the screen as one of OpenCode's. */
  native = (): { local: string; remote?: string; machine?: string; bot?: OfBot } | undefined => {
    const route = this.context.ui.router.current()
    const session = route.type === "session" ? this.context.data.session.get(route.sessionID) : undefined
    const start = session?.metadata?.swarm as Start | undefined
    return start && session ? { local: session.id, remote: start.remote, machine: start.machine, bot: start.bot } : undefined
  }

  /** The session of OpenCode that is on the screen, also while a page of ours covers it to show a long question. */
  localHere = () => {
    const page = this.context.ui.router.current()
    return (page.type === "plugin" && page.id === ID ? page.data?.local : this.native()?.local) ?? ""
  }

  /** Has OpenCode list what the machine of a session can use now, and returns whether that is anything. Without the
   * server, its list stays as it is. */
  refreshModels = async (local: string) => {
    const directory = this.context.data.session.get(local)?.location.directory
    return ((await this.stateRpc().refresh({}, { location: { directory } })) as { lists: boolean }).lists
  }

  /** Has the session on the screen go on with another model, also with one that its AI service doesn't list. As after
   * `/models`, the next prompt takes it along, and asks first if another service gets the conversation. */
  changeModel = () =>
    this.signedInFirst(async () => {
      const here = this.native()
      const elsewhere = "This works in a remote session. Run /models to change the model here."
      if (!here) return this.context.ui.toast.show({ message: elsewhere })
      if (here.bot) return this.onItsPage("The model of a bot", here.bot)
      const { local, remote } = here
      const [now, earlier] = await this.patiently(
        Promise.all([remote ? this.ask((access) => session(access, remote)) : undefined, this.ask(sessions)]),
      )
      const why = now && (now.endedBecause ?? (await this.patiently(whyFixed(now, () => this.ask(chatgptPlans)))))
      if (why) return this.tell("The model can't be changed", why)
      const { connection: aiConnectionId, model: shown } = partsOf(this.context.ui.model.current()?.modelID ?? "")
      const used = [{ aiConnectionId, model: shown }, ...earlier]
      const connection = await this.chooseConnection(used, now?.machineId ?? here.machine ?? "", undefined, "/swarm-model")
      const model = connection && (await this.chooseModel(connection, used))
      if (connection && model) await this.patiently(this.switchTo(local, `${connection.id}/${model}`))
    })

  /** Has a session show this model as the person's choice, before any prompt can use it. */
  private async switchTo(local: string, model: string) {
    const { client, data, ui } = this.context
    const at = { location: { directory: data.session.get(local)?.location.directory } }
    await this.stateRpc().offer({ model }, at)
    await this.stateRpc().choose({ session: local, model }, at)
    const use = (id: string) => client.session.switchModel({ sessionID: local, model: { providerID: PROVIDER, id } })
    const isUsed = (id: string) => data.session.get(local)?.model?.id === id
    // OpenCode keeps what someone chose in its list until their next prompt, and would use that instead. It only
    // forgets it when someone chooses what the session has already, such as with a variant.
    const before = this.native()?.local === local ? ui.model.current() : undefined
    if (before?.providerID === PROVIDER && !isUsed(before.modelID)) {
      await use(before.modelID)
      for (const end = Date.now() + HEARS_WITHIN; !isUsed(before.modelID) && Date.now() < end; ) await sleep(50)
      if (this.native()?.local === local) ui.model.variant.set(before.variant)
    }
    await use(model)
  }

  /** Has the plugin's part in the folder of the session read files that were dropped on its prompt. */
  private drop = async (what: { session: string; pasted: string; prompt: string }) => {
    const directory = this.context.data.session.get(what.session)?.location.directory
    return (await this.stateRpc().drop(what, { location: { directory } })) as Dropped
  }

  /** Tells the plugin's part in the folder of the session. If that doesn't arrive, OpenCode asks once more. */
  choose = (session: string, model: string) => {
    const directory = this.context.data.session.get(session)?.location.directory
    void this.stateRpc().choose({ session, model }, { location: { directory } }).catch(() => {})
  }

  /** Shows all of a question that is too long for OpenCode's own. */
  read = (local: string, { question, remote }: Whole) => this.show("question", { id: remote, question, local })

  /** Closes that page, once OpenCode has nothing left that would open it again. */
  stopReading = async (local: string, question: string) => {
    const { session } = this.context.data
    const directory = session.get(local)?.location.directory
    // Nothing happens if it has an answer.
    await this.stateRpc().goBack({ question }, { location: { directory } }).catch(() => {})
    for (const end = Date.now() + STARTS_WITHIN; Date.now() < end; await sleep(200)) {
      session.form.invalidate(local)
      await session.form.sync(local).catch(() => {})
      if (wholeIn(session.form.list(local))?.question !== question) break
    }
    const page = this.context.ui.router.current()
    // The person may be somewhere else by now.
    if (page.type === "plugin" && page.data?.question === question) this.leave()
  }

  /** The remote session on the screen, if it shows what its agent asks. OpenCode's own only do while their agent works. */
  shown = () => {
    const { local = "", remote = "" } = this.native() ?? {}
    return this.onPage() || (local && this.context.data.session.status(local) === "running" ? remote : "")
  }

  /** Says where the person chooses what counts for all sessions of a bot. */
  private async onItsPage(title: string, bot: OfBot) {
    this.server = (await load())?.server ?? this.server
    await this.openPage(pathOfBot(bot), { title, why: ON_ITS_PAGE, what: "choose it there", then: "" })
  }

  /** Shows what the agent of the session on the screen changed. */
  showChanges = () => {
    const { remote: id, bot } = this.native() ?? {}
    if (bot) return this.context.ui.toast.show({ message: "What a bot's agent changed doesn't open here. Ask the agent to show it." })
    if (id) return this.show("changes", { id })
    this.context.ui.toast.show({ message: "This opens in a remote session, once its agent has a prompt." })
  }

  /** What the person gave to `opencode plugin add`, if OpenCode has this plugin from there. */
  private installedAs = async () => {
    const { data } = await this.context.client.plugin.list({ location: { directory: this.folder() } })
    const source = data.find((one) => one.id === ID && one.state.status !== "failed")?.source
    return source?.type === "package" ? source.target : undefined
  }

  /** Says in what state the session on the screen is, what it uses, and where it is on the web. */
  details = () =>
    this.signedInFirst(async () => {
      const id = this.native()?.remote
      if (!id) return this.context.ui.toast.show({ message: "This opens in a remote session, once its agent has a prompt." })
      const around = { target: this.installedAs, misses: (plugin: string) => misses(this.context.client, this.folder(), plugin) }
      const [now, swarm] = await this.patiently(
        Promise.all([this.ask((access) => session(access, id)), this.ask(swarmVersion).then((server) => versionsWith(server, around))]),
      )
      const { dialog } = this.context.ui
      const read = dialog.alert({ title: titleOf(now), message: detailsOf(now, this.server, swarm) })
      // Addresses only work in one piece.
      dialog.set({ size: "xlarge" })
      await read
    })

  /** The remote session on the screen, also on one of our pages about it. */
  remoteHere = () => {
    const page = this.context.ui.router.current()
    return page.type === "plugin" && page.id === ID ? page.data?.id : this.native()?.remote
  }

  /** Lets the person choose whether the agent on the screen asks first, or how their new sessions work. */
  how = () =>
    this.signedInFirst(async () => {
      const id = this.remoteHere()
      const [now, usual] = await this.patiently(
        Promise.all([id ? this.ask((access) => session(access, id)) : undefined, this.ask(newSessions)]),
      )
      if (!now || now.endedBecause) return this.changeUsual()
      if (now.bot) return this.onItsPage("When the agents of a bot ask", now.bot)
      const { mayWorkWithoutAsking: may, withoutAskingMeans, asksBecause } = now
      const chosen = await this.dialogs.askHow<"ask" | "without" | "usual">(
        this.context,
        "How should this agent work?",
        now.withoutAsking ? "without" : "ask",
        [
          { value: "ask", title: "Ask first", about: ASKS },
          { value: "without", title: WITHOUT_ASKING, about: (may ? withoutAskingMeans : asksBecause) ?? "", isOff: !may },
          { value: "usual", title: `For new sessions: ${usual.withoutAsking ? WITHOUT_ASKING : "Ask first"}`, about: "Change your default" },
        ],
      )
      if (chosen === "usual") return this.changeUsual()
      if (chosen && (chosen === "without") !== now.withoutAsking) await this.workWithoutAsking(now.id, chosen === "without")
    })

  /** Changes it from the agent's next command on. Turning it on also allows what it asks right now. */
  workWithoutAsking = async (id: string, withoutAsking: boolean) => {
    const done = await onceRead(
      (read) => this.patiently(this.ask((access) => changeHow(access, id, { withoutAsking, read }))),
      (unread) => this.dialogs.askToRead(this.context, LET_IT, unread),
    )
    this.setHowChanged(this.howChanged() + 1)
    this.news.abort()
    return done !== undefined
  }

  /** Changes how all sessions work that the person starts from now on. */
  private changeUsual = async (): Promise<void> => {
    const { withoutAsking: now, mayTurnOn } = await this.patiently(this.ask(newSessions))
    const wanted = await this.dialogs.askHow<"ask" | "without">(this.context, "How should your new sessions work?", now ? "without" : "ask", [
      { value: "ask", title: "Ask first", about: "Each agent asks before each command" },
      { value: "without", title: WITHOUT_ASKING, about: "Each agent runs every command by itself" },
    ])
    const withoutAsking = wanted === "without"
    if (!wanted || withoutAsking === now) return
    if (withoutAsking && !mayTurnOn) {
      return this.approveAgain({ slash: HOW.slash, such: "changing how all your new sessions work", page: "/new-sessions", then: this.changeUsual })
    }
    const done = await onceRead(
      (read) => this.patiently(this.ask((access) => changeNewSessions(access, { withoutAsking, read }))),
      (unread) => this.dialogs.askToRead(this.context, "Let your new agents work without asking?", unread),
    )
    if (done) this.context.ui.toast.show({ message: `Your new sessions ${withoutAsking ? "work without asking" : "ask first"}. Those that you have stay as they are.` })
  }

  /** Has the person allow what devices couldn't do yet when they approved this one. Its sign-in stays. */
  private async approveAgain(more: More) {
    if (this.waiting) return this.showCode(this.waiting)
    const account = await load()
    if (!account) return
    const { server } = account
    const wants = await this.context.ui.dialog.confirm({
      title: "Approve this device again",
      message:
        `Devices can do more now, such as ${more.such}. Nobody allowed that for this device yet. ` +
        `Approve it once more in your browser, or do this at\n\n${server}${more.page}\n\nYou stay signed in meanwhile.`,
      label: { confirm: "Get a code", cancel: "Not now" },
    })
    if (!wants) return
    const started = await this.patiently(start(account, deviceName()))
    this.waiting = { ...started, ...whereIs(account), shown: false, again: more }
    void this.explain(() => this.wait(this.waiting!))
    await this.showCode(this.waiting)
  }

  approveForBots = () => this.approveAgain({ slash: "swarm", such: "using the sessions of your bots", page: "/sessions", then: () => this.pick() })

  /** The person's own sessions, and those of their bots. */
  every = async (): Promise<Every> => {
    const [own, ofBots] = await Promise.all([this.ask(sessions), this.ask(sessionsOfBots)])
    return { own, ofBots }
  }

  /** Asks the plugin's other part, which OpenCode starts for each folder when it is first needed. */
  private async inServer<T>(ask: (state: ReturnType<typeof this.stateRpc>) => Promise<T>): Promise<T> {
    const end = Date.now() + STARTS_WITHIN
    for (;;) {
      try {
        return await ask(this.stateRpc())
      } catch (error) {
        if (this.stopped.signal.aborted || Date.now() > end) throw error
        await sleep(300)
      }
    }
  }
  private stateRpc = () => this.context.client.rpc(State)

  /** Says so when OpenCode starts, and not only once someone needs it. */
  private async tellProblem() {
    if (!(await load())) return
    const message = await this.problemHere()
    // The plugin may have been removed meanwhile.
    if (message && !this.stopped.signal.aborted) this.context.ui.toast.show({ title: "Swarm", message, variant: "warning", duration: 15_000 })
  }

  /** Makes the folder of a machine ready, and says why no session can open there. */
  private async prepare(machine: string) {
    const servers = await configured(this.context.client, this.folder())
    await prepareFolder(machine, servers.map(({ name }) => name))
    return this.problemHere(folderOf(machine))
  }

  /** The session of OpenCode that shows a remote one, if there is one here. */
  private async localOf(remote: string, machine: string) {
    const { data } = await this.context.client.session.list({ directory: folderOf(machine), limit: 200 } as never)
    return (data as SessionInfo[]).find(({ metadata }) => (metadata?.swarm as Start | undefined)?.remote === remote)
  }

  /** Opens a remote session here, with everything that it has already. */
  private async openNative(remote: Session) {
    const missing = await this.patiently(this.prepare(remote.machineName))
    if (missing) return this.openOnWeb(`/sessions/${encodeURIComponent(remote.id)}`, missing)
    const known = await this.localOf(remote.id, remote.machineName)
    const model = modelOf(remote) ?? `none/${remote.model}`
    if (known) {
      // They may have chosen a local agent or model there meanwhile.
      const { session } = this.context.client
      await session.switchAgent({ sessionID: known.id, agent: agentOf(remote.machineName) })
      await session.switchModel({ sessionID: known.id, model: { providerID: PROVIDER, id: model } })
      this.goTo(known.id)
      return this.follow(known.id, remote.machineName)
    }
    const { bot, machineId } = remote
    const start = { remote: remote.id, ...(machineId && { machine: machineId }), ...(bot && { bot }) }
    const id = await this.createNative(remote.machineName, start, model, remote.title.trim() && titleWithBot(remote))
    await this.follow(id, remote.machineName)
  }

  /** Has everything appear here that happened in the remote session, and that still happens. */
  private follow = async (session: string, machine: string) => {
    const at = { location: { directory: folderOf(machine) } }
    await this.patiently(this.inServer((state) => state.follow({ session }, at)))
  }

  private async createNative(machine: string, start: Start, model: string, title?: string) {
    const directory = folderOf(machine)
    // Empty and not the person's project, because OpenCode undoes and compares what changes in
    // the folder of a session, and remote agents don't change anything here.
    await this.patiently(this.inServer((state) => state.offer({ model }, { location: { directory } })))
    const { id } = await this.context.client.session.create({
      location: { directory },
      agent: agentOf(machine),
      model: { providerID: PROVIDER, id: model },
      metadata: { swarm: start },
      ...(title && { title }),
    } as never)
    this.goTo(id)
    return id
  }

  private goTo(sessionID: string) {
    const { router, tabs } = this.context.ui
    if (!tabs.focus(sessionID)) router.navigate({ type: "session", sessionID })
  }

  /** Shows a plan for several agents, which starts nothing before the person approves it there. */
  plans = () =>
    this.signedInFirst(async () => {
      // The one of the chat on the screen, next to that chat. It has to be read on a page of its own first.
      const route = this.context.ui.router.current()
      const here = route.type === "session" && !this.native() ? await this.planOf(route.sessionID).catch(() => undefined) : undefined
      if (here?.plan && waits(here.plan)) return this.readPlan(here.plan.id)
      if (here?.plan && this.context.ui.panel.open(AGENTS)) return
      const all = await this.patiently(this.ask(plans)).catch((error) => {
        throw error instanceof Problem && error.status === 404 ? new Problem(NO_PLANS, error.status) : error
      })
      const id = await choosePlan(this.context, all)
      if (id) this.readPlan(id)
    })

  // Not as `id`, which is a session on all other pages.
  readPlan = (plan: string) => this.show("plan", { plan })

  /** What a chat on this computer proposed, if that waits or runs. */
  planOf = async (chat: string) => {
    const directory = this.context.data.session.get(chat)?.location.directory
    if (!directory) return {}
    return (await this.stateRpc().plan({ chat }, { location: { directory } })) as { plan?: Plan }
  }

  /** Has the server start exactly this version. Only once the person has read it. */
  approve = ({ id, version, hours, messages }: Plan, chosen: Chosen) =>
    this.once(
      id,
      async (access) => (await approvePlan(access, id, { version, hours, messages, ...chosen }), true),
      async (access) => {
        const now = await plan(access, id)
        return (now.approvedAt !== null && now.version === version) || undefined
      },
      "The connection was lost before your approval arrived, so nothing started.",
    )

  endPlan = (id: string) =>
    this.once(
      id,
      async (access) => (await endPlan(access, id), true),
      async (access) => (await plan(access, id)).endedAt !== null || undefined,
      "The connection was lost before that arrived, so nothing changed.",
    )

  /** Opens a remote session as `/swarm` does. */
  openRemote = (remote: Pick<Session, "id">) =>
    this.explain(async () => this.openNative(await this.patiently(this.ask((access) => session(access, remote.id)))))

  /** Says why something can't open here, and offers its page. */
  private openOnWeb = (path: string, why: string) =>
    this.openPage(path, { title: "Remote sessions can't open here", why, what: "go on there", then: "" })

  /** Lets the person choose which of their MCP servers remote agents can use. */
  share = () =>
    this.signedInFirst(async () => {
      const [account, { sharing }] = [await load(), this]
      if (!account || !sharing) return
      const directory = this.folder()
      await chooseShared({
        context: this.context,
        sharing,
        account,
        directory,
        configured: await configured(this.context.client, directory),
        left: this.stopped.signal,
        patiently: (answer, message) => this.patiently(answer, message),
      })
    })

  /** The sandbox of the remote session that is on the screen, if any. */
  private async sandboxHere() {
    const id = this.remoteHere()
    if (!id) return
    const now = await this.ask((access) => session(access, id))
    // Nobody opens ports of a bot's sandbox.
    return now.sandboxId && !now.bot ? { id: now.sandboxId, name: `${titleOf(now)} on ${now.machineName}` } : undefined
  }

  /** Where the person works on this computer. In a remote session, OpenCode names the empty folder of its machine, so
   * this is where they opened OpenCode. */
  private folder = () => {
    const { data, location } = this.context
    return ((!this.native() && location) || data.location.default()).directory
  }

  /** Shows the person's ChatGPT accounts, or signs them in to one. */
  chatgpt = () => this.signedInFirst(() => openAccounts(this.forPlans()))

  private forPlans = (): Helpers => ({
    context: this.context,
    ask: (request) => this.ask(request),
    patiently: (answer, message) => this.patiently(answer, message),
    tell: (title, message) => this.tell(title, message),
    page: () => `${this.server}/ai`,
    privacy: () => `${this.server}${PRIVACY}`,
    signal: this.stopped.signal,
  })

  /** Shows the person's Claude plans, and leads to the page where they sign in to one. */
  claude = () => this.signedInFirst(() => openClaudePlans(this.forPlans()))

  /** Shows the person's accounts at GitHub, or connects one. */
  github = () => this.signedInFirst(this.showGitHub)

  private showGitHub = (): Promise<void> =>
    openGitHub({
      context: this.context,
      ask: (request) => this.ask(request),
      patiently: (answer, message) => this.patiently(answer, message),
      tell: (title, message) => this.tell(title, message),
      page: () => `${this.server}/git`,
      signal: this.stopped.signal,
    }).catch((error) => {
      if (!(error instanceof Problem && error.needsApproval)) throw error
      return this.approveAgain({ slash: "swarm-github", such: "connecting your accounts at GitHub", page: "/git", then: this.showGitHub })
    })

  /** Asks the server which account at GitHub fits a repository, and whether something is in the way. */
  private async check({ address }: Repository, { machine, sandbox }: To): Promise<Checked | undefined> {
    if (!address) return
    const asks = this.ask((access) => checkStart(access, { repository: address, sandbox, machine: machine.id }))
    return this.patiently(asks).catch((error) => {
      // An older server, this device may not ask yet, or it can't say right now. It says so itself if it has to know.
      if (error instanceof Problem && !isSignedOut(error)) return undefined
      throw error
    })
  }

  /** Asks which account at GitHub a session should work with, if several fit its repository equally well. Returns
   * `null` if nobody has to choose, and nothing if the person changed their mind. */
  private async whichAccount(checked: Checked | undefined, { address }: Repository): Promise<string | null | undefined> {
    if (!checked && address.startsWith("https://github.com/") && (versionAt(this.server) ?? 1) < HAS_REPOSITORIES) return this.whichOfAll()
    if (!checked || checked.chosen || checked.accounts.length < 2) return null
    return this.context.ui.dialog.select({
      title: "Which GitHub account should it work with?",
      placeholder: "Several of yours reach this repository",
      options: checked.accounts.map(({ id, account }) => ({ title: inLine(account), value: id })),
    })
  }

  /** The same with an older server. That only says which ones fit if the name of the repository is in the address of a
   * request, where a proxy may write it into its log. So the person chooses from all, or leaves it to the server. */
  private async whichOfAll(): Promise<string | null | undefined> {
    const all = await this.patiently(this.ask(gitAccounts)).catch((error) => {
      if (error instanceof Problem && !isSignedOut(error)) return []
      throw error
    })
    const usable = all.flatMap(({ id, account, confirmed }) => (account && confirmed ? [{ title: inLine(account), value: id }] : []))
    if (usable.length < 2) return null
    const chosen = this.context.ui.dialog.select<string | null>({
      title: "Which GitHub account should it work with?",
      placeholder: "Your server needs an update to know which ones reach this repository",
      options: [{ title: "Let the server choose", value: null, description: "Works if only one of them reaches it" }, ...usable],
    })
    this.context.ui.dialog.set({ size: "large" })
    return chosen
  }

  /** Copies an API key from OpenCode to the server, where it becomes an AI connection. */
  addAccount = () =>
    this.signedInFirst(async () => {
      const added = await this.copyKey()
      if (!added) return
      const { local } = this.native() ?? {}
      if (local) void this.refreshModels(local).catch(() => {})
      const now = await this.context.ui.dialog.confirm({
        title: `${added.name} was added`,
        message: "Your remote agents can use it from now on. Start a remote session with it?",
        label: { confirm: "Start a session", cancel: "Not now" },
      })
      if (!now) return
      const earlier = await this.patiently(this.ask(sessions))
      const place = await this.choosePlace(earlier)
      if (place) await this.startIn(place, earlier, added)
    })

  /** Has the person choose an account and confirm it. Nothing reads or sends a key before. */
  private async copyKey(): Promise<Choice | undefined> {
    const theirs = await this.patiently(this.ask(connectionsToExtend))
    const account = await this.chooseAccount()
    const name = account && (await this.nameFor(account, theirs))
    if (!account || !name || !(await this.confirmCopy(account, name))) return
    try {
      const key = await readKey(this.context, account)
      const sent = this.sendKey({ id: randomUUID(), name, provider: account.provider, key })
      return { id: await this.patiently(sent, "Copying the key…"), name }
    } catch (error) {
      if (!(error instanceof Problem) || isSignedOut(error)) throw error
      const other = `You can also enter a key at ${this.server}/ai.`
      await this.tell(`${name} wasn't added`, `${error.message}\n\n${other}`)
      return
    }
  }

  /** Lists all of them, because people look for one that is missing. */
  private async chooseAccount(): Promise<Saved | undefined> {
    const { dialog } = this.context.ui
    const page = `${this.server}/ai`
    for (;;) {
      const all = await this.patiently(savedAccounts(this.context), "Asking OpenCode for its accounts…")
      if (!all.length) {
        await this.tell("No accounts in OpenCode", `Save one with /connect first, or enter a key at ${page}.`)
        return
      }
      const chosen = await dialog.select({
        title: "Which API key should be copied?",
        placeholder: "Search accounts",
        options: [...all.filter(({ reason }) => !reason), ...all.filter(({ reason }) => reason)].map((one) => ({
          title: one.label === one.service ? one.service : `${one.service}, ${one.label}`,
          value: one,
          category: one.reason?.short ?? "API keys",
        })),
      })
      if (!chosen?.reason) return chosen
      await this.tell(
        `${chosen.label} can't be copied`,
        `${chosen.reason.full}\n\nIf you have an API key for ${chosen.service}, you can enter it at ${page}.`,
      )
    }
  }

  private async nameFor({ label, service }: Saved, theirs: Choice[]) {
    let name = /^(default|api key|)$/i.test(label) ? service : label
    let mistake = ""
    for (;;) {
      const typed = await this.context.ui.dialog.prompt({
        title: "What should it be called?",
        description: `${mistake}This is the name of the new AI connection in the swarm.`,
        value: name,
      })
      name = plain(typed ?? "").replace(/\s+/g, " ").trim()
      if (!name) return
      if (name.length > LONGEST_NAME) mistake = `Use at most ${LONGEST_NAME} characters. `
      else if (theirs.some((one) => one.name.toLowerCase() === name.toLowerCase()))
        mistake = `You already have a connection called ${name}. `
      else return name
    }
  }

  /** They have to type it, so that no key which was meant for something else confirms it. */
  private async confirmCopy({ label, service }: Saved, name: string) {
    const which = label === service ? `Your API key for ${service}` : `Your API key ${label} for ${service}`
    const answer = await this.context.ui.dialog.prompt({
      title: "Copy this key to the swarm?",
      description:
        `${which} goes to\n\n${this.server}\n\nIt becomes the AI connection ${name} and stays there, encrypted, ` +
        "until you disconnect it on the web page. Agents that use it cost you money, also while this computer is off. " +
        "Your account in OpenCode stays as it is.\n\nType yes to copy it.",
    })
    if (answer?.trim().toLowerCase() === "yes") return true
    this.context.ui.toast.show({ message: "Nothing was copied." })
    return false
  }

  /** Returns the ID of the new connection. */
  private sendKey(body: NewConnection) {
    return this.once(
      body.id,
      async (access) => {
        try {
          return await addConnection(access, body)
        } catch (error) {
          if (error instanceof Problem && error.passes)
            this.context.ui.toast.show({ message: "The connection was lost. Finding out whether the key arrived…" })
          throw error
        } finally {
          // Finding out may take long, and doesn't need it.
          body.key = ""
        }
      },
      (access) => addedConnection(access, body.id),
      NOT_ADDED,
    )
  }

  /**
   * Sends something that must not count twice. If the connection breaks meanwhile, nobody
   * knows whether it arrived, so this asks the server once that can be reached. It never
   * sends anything again by itself, because the person may have changed their mind by then.
   */
  private async once<T>(
    what: string,
    send: (access: Access) => Promise<T>,
    /** What it would have answered, or nothing if it didn't arrive. */
    find: (access: Access) => Promise<T | undefined>,
    missing: string,
  ): Promise<T> {
    try {
      return await this.ask(send)
    } catch (error) {
      if (!(error instanceof Problem) || !error.passes) throw error
    }
    this.setUnsure(new Set([...this.unsure(), what]))
    try {
      const found = await this.onceReached(find, this.stopped.signal)
      if (found !== undefined) return found
      throw new Problem(missing, NEVER_ARRIVED)
    } finally {
      this.setUnsure(new Set([...this.unsure()].filter((one) => one !== what)))
    }
  }

  /** Asks for something until the server answers, and less often the longer that takes. */
  private async onceReached<T>(request: (access: Access) => Promise<T>, left: AbortSignal): Promise<T> {
    const pace = new Pace(this.link, 0, LONGEST_WAIT)
    for (;;) {
      await pace.rest(false, left)
      left.throwIfAborted()
      try {
        return await this.ask(request)
      } catch (error) {
        if (!(error instanceof Problem) || !error.passes) throw error
      }
    }
  }

  /** What waits for an answer and isn't on the screen already. */
  elsewhere = () => this.asking().filter(({ sessionId }) => sessionId !== this.shown())

  /** The agents that have worked for hours, until the person looks at their session. One on the screen needs no line. */
  unseen = () => {
    const here = this.native()?.remote
    return this.goingOn().filter((one) => one.sessionId !== here && !this.heard?.[0].opened.includes(noticeOf(one)))
  }

  /** Notes that the person looks at a session, for all windows of OpenCode here. That it is on the screen doesn't say so, because
   * they may work in another window. */
  looksAt(session: string | undefined) {
    const found = this.goingOn().find(({ sessionId }) => sessionId === session)
    if (!found || !this.heard) return
    const [heard, change] = this.heard
    const notice = noticeOf(found)
    if (heard.opened.includes(notice)) return
    void change((draft) => void (draft.opened = [...draft.opened, notice].slice(-MOST_NOTICES))).catch(() => {})
  }

  /** Opens the session of an agent that has worked for hours. */
  openLongest = () => {
    const [first] = this.unseen()
    if (first) void this.openRemote({ id: first.sessionId })
  }

  /** Shows something that an agent waits for, so that the person can answer it. */
  answerNext = () => {
    const known = this.elsewhere()[0] ?? this.asking()[0]
    // At once, because what they type while they wait would end up in the question.
    if (known) return this.openQuestion(known)
    if (this.unseen().length) return this.openLongest()
    return this.signedInFirst(async () => {
      let typed = false
      const notice = () => void (typed = true)
      const { keyInput } = this.context.renderer
      keyInput.on("keypress", notice)
      try {
        const asking = this.stillAsking(await this.patiently(this.ask((access) => this.look(access))))
        this.setAsking(asking)
        const [first] = asking
        if (!first) return this.context.ui.toast.show({ message: "No remote agent waits for your answer." })
        // They went on with something else. The notice says how to get there.
        if (!typed) await this.openQuestion(first)
      } finally {
        keyInput.off("keypress", notice)
      }
    })
  }

  private openQuestion({ sessionId }: Asking) {
    // In a session of OpenCode, the question opens by itself. Opening that again would undo a choice of a model there.
    if (this.native()?.remote !== sessionId) return this.openRemote({ id: sessionId })
  }

  async answer(session: string, { id: question, shared }: Question, decision: Answer, reason: string) {
    const key = `${session}/${question}`
    if (this.sending.has(key)) throw new Problem("Your earlier answer is still on its way.")
    this.sending.add(key)
    try {
      // First, because the agent may go on before this hears that the answer arrived.
      if (shared && decision !== "refuse") await allow(question)
      await this.once(
        key,
        async (access) => (await answer(access, session, question, decision, reason), true),
        async (access) => {
          // If not, the conversation says who answered what.
          return (await stillAsks(access, session, question, this.stopped.signal)) ? undefined : true
        },
        NOT_ANSWERED,
      )
      this.settled({ remote: session, question })
    } finally {
      this.sending.delete(key)
    }
  }

  /** Finds out whether a question got an answer when its form closed. OpenCode keeps that for a while. If it doesn't know, such
   * as after a restart, or if the plugin closed it, only the server knows what waits. */
  async closed(local: string, form: string) {
    const at = { sessionID: local, formID: form } as never
    const found = await this.context.client.session.form.get(at).catch(() => undefined)
    const { asks } = (found?.metadata?.swarm ?? {}) as { asks?: Asks }
    if (!found || !asks || !hasAnswer(found.state)) return
    // It may have come back meanwhile.
    const isBack = this.formsOf(local)?.some(({ id, metadata }) => {
      const other = (metadata?.swarm as { asks?: Asks } | undefined)?.asks
      return id !== form && other?.question === asks.question && other.remote === asks.remote
    })
    if (!isBack) this.settled(asks)
  }

  /** Stops saying that a question waits, before the server knows its answer. */
  private settled({ remote, question }: Asks) {
    const now = Date.now()
    for (const [key, { until }] of this.answered) if (until <= now) this.answered.delete(key)
    const key = `${remote}/${question}`
    const one = this.asking().find((one) => keyOf(one) === key) ?? this.answered.get(key)?.one
    this.answered.set(key, { until: now + ON_ITS_WAY, one })
    this.setAsking(this.stillAsking(this.asking()))
    this.news.abort()
  }

  /** A question is there again, such as because its answer got lost. */
  asksAgain({ remote, question }: Asks) {
    const key = `${remote}/${question}`
    const one = this.answered.get(key)?.one
    this.answered.delete(key)
    if (one && !this.asking().some((other) => keyOf(other) === key)) this.setAsking([...this.asking(), one])
  }

  /** Leaves out what has an answer that may still be on its way to the server. */
  private stillAsking = (asking: Asking[]) =>
    asking.filter((one) => (this.answered.get(keyOf(one))?.until ?? 0) <= Date.now())

  /** Asks what waits. Nothing does for someone who signed out meanwhile. */
  private async look(access: Access, signal?: AbortSignal): Promise<Asking[]> {
    const asking = await questions(access, signal)
    return (await load())?.token === access.token ? asking : []
  }

  /**
   * Notices when an agent waits for the person, also while they work locally, and when there
   * is a machine to set up. Asks for one small list at a time. Nobody asked for this, so it
   * doesn't say when the server is away.
   */
  async watch() {
    const { signal } = this.stopped
    const pace = new Pace(this.link, OFTEN, SELDOM)
    let worked = true
    let refused = ""
    let nextMachines = 0
    while (!signal.aborted) {
      // First, so that OpenCode can start.
      await pace.rest(worked, AbortSignal.any([signal, this.news.signal]))
      if (this.news.signal.aborted) {
        this.news = new AbortController()
        await this.link.rest(CATCHES_UP, signal)
      }
      const account = await load()
      // Another OpenCode may have signed in or out. A file that can't be read says neither.
      const isOutside = !account && (await isMissing())
      if (signal.aborted) return
      this.setOutside(isOutside)
      worked = true
      if (!account || account.token === refused) {
        this.setAsking([])
        this.setGoingOn([])
        continue
      }
      try {
        this.tellAbout(await this.request(account, (access) => this.look(access, signal)))
      } catch (error) {
        worked = false
        if (error instanceof Problem && error.needsUpdate) this.tellUpdate(error)
        if (!isSignedOut(error)) continue
        // The next command says so, and offers to sign in again.
        refused = account.token
        this.setAsking([])
        this.setGoingOn([])
        worked = true
        continue
      }
      if (Date.now() < nextMachines) continue
      nextMachines = Date.now() + MACHINES_EVERY
      // Later is soon enough if this fails. It mustn't delay the questions of agents.
      const all = this.request(account, (access) => machines(access, signal))
      await all.then((all) => this.tellMachines(all)).catch(() => {})
      const long = this.request(account, (access) => longWork(access, signal))
      await long.then((all) => this.tellLongWork(account, all)).catch(() => {})
    }
  }

  /** Once, because nobody hears of waiting agents until then. */
  private tellUpdate({ message }: Problem) {
    if (this.toldUpdate) return
    this.toldUpdate = true
    this.context.ui.toast.show({ title: "The swarm needs an update", message, variant: "warning" })
  }

  /** Once for each question, in the way the person chose for OpenCode's own. */
  private tellAbout(all: Asking[]) {
    const asking = this.stillAsking(all)
    if (asking.length < all.length) this.news.abort()
    this.setAsking(asking)
    const fresh = asking.filter((one) => !this.told.has(keyOf(one)))
    for (const one of fresh) this.told.add(keyOf(one))
    void this.tellFresh(fresh).catch(() => {})
  }

  private async tellFresh(all: Asking[]) {
    const isHere = await Promise.all(all.map((one) => this.localOf(one.sessionId, one.machineName).then(Boolean, () => false)))
    this.notify(all.filter((_, at) => !isHere[at]))
    if (!isHere.includes(true)) return
    // These open in OpenCode at any moment, unless it doesn't look after the folder of the session now.
    await sleep(OPENS_WITHIN, undefined, { signal: this.stopped.signal })
    const waiting = new Set(this.asking().map(keyOf))
    this.notify(all.filter((one, at) => isHere[at] && waiting.has(keyOf(one)) && !this.opened.has(keyOf(one))))
  }

  private notify(fresh: Asking[]) {
    const [first] = fresh
    if (!first) return
    const seen = fresh.every(({ sessionId }) => sessionId === this.shown())
    void this.context.attention.notify({
      title: "OpenCode Swarm",
      message: `${titleOf(first)} needs your answer`,
      notification: { when: "blurred" },
      sound: { name: "permission", when: seen ? "blurred" : "always" },
    })
  }

  /** Once for each time that the server says so, also if OpenCode was closed or is open twice. */
  private async tellLongWork({ server, token }: Account, all: GoesOn[]) {
    if (!this.heard || (await load())?.token !== token) return
    const [heard, change] = this.heard
    this.server = server
    this.setGoingOn(all)
    const fresh = all.filter((one) => !heard.told.includes(noticeOf(one)))
    const [first, ...more] = fresh
    if (!first) return
    await change((draft) => void (draft.told = [...draft.told, ...fresh.map(noticeOf)].slice(-MOST_NOTICES)))
    void this.context.attention.notify({
      title: "OpenCode Swarm",
      message: more.length ? aboutLong(fresh) : `${titleWithBot(first)} has ${worked(first.hours)}`,
      notification: { when: "blurred" },
      sound: { name: "default", when: "blurred" },
    })
  }

  /** Says once for each machine that the person can set it up. */
  private async tellMachines(all: Machine[]) {
    if (!this.seen) return
    const [seen, change] = this.seen
    const isNew = ({ id, personal, unavailable }: Machine) => !personal.length && !unavailable && !seen.ids.includes(id)
    const fresh = all.filter(isNew)
    const ids = all.filter(({ id, personal }) => personal.length || seen.ids.includes(id)).map(({ id }) => id)
    ids.push(...fresh.map(({ id }) => id))
    // Someone who loses a machine and gets it back hears of it again.
    if (ids.join() !== seen.ids.join()) await change((draft) => void (draft.ids = ids))
    if (!fresh.length) return
    this.context.ui.toast.show({
      title: fresh.length === 1 ? "You can use another machine" : "You can use more machines",
      message: `Set up ${fresh.map(({ name }) => name).join(", ")} once to have agents work there. Run /swarm to do that.`,
    })
  }

  /** Goes back to the local work from before. */
  leave = () => {
    const { router, panel } = this.context.ui
    panel.close()
    if (this.here()) router.navigate(this.before)
  }

  /** Asks the server something as this person. */
  async ask<T>(request: (access: Access) => Promise<T>): Promise<T> {
    const account = await load()
    if (!account) throw new Problem("This device isn't signed in to a swarm. Run /swarm to sign in.", 401)
    this.server = account.server
    try {
      return await this.request(account, request)
    } catch (error) {
      if (isSignedOut(error)) void this.explain(() => this.signedOut(account))
      throw error
    }
  }

  /** Has the link learn from what becomes of a request. */
  private async request<T>(account: Account, request: (access: Access) => Promise<T>): Promise<T> {
    const started = Date.now()
    const renewed = new AbortController()
    const stream = this.link.follow(() => renewed.abort())
    try {
      const answer = await request({ ...account, renewed: renewed.signal })
      this.link.reached()
      return answer
    } catch (error) {
      // The person may wait for this answer, such as in a dialog.
      if (error instanceof Renewed) return await this.request(account, request)
      if (!(error instanceof Problem && error.passes)) this.link.reached()
      else if (!stream.ended()) this.link.failed(started)
      throw error
    } finally {
      stream.over()
    }
  }

  signOut = () =>
    this.explain(async () => {
      const account = await load()
      if (!account) return this.context.ui.toast.show({ message: "This device isn't signed in to a swarm." })
      const confirmed = await this.context.ui.dialog.confirm({
        title: "Sign out of the swarm?",
        message: `This device will need a new code to use ${account.server} again.`,
        label: { confirm: "Sign out", cancel: "Cancel" },
      })
      if (!confirmed) return
      let left = false
      this.ports.closeAll()
      try {
        await signOut(account)
      } catch (error) {
        // It may have been signed out from somewhere else already.
        left = !isSignedOut(error)
      }
      await forget(account)
      // This device would only have been approved for more.
      this.waiting = undefined
      this.leave()
      this.forgetAll(account)
      if (!left) return this.context.ui.toast.show({ message: "Signed out of the swarm.", variant: "success" })
      await this.tell(
        "Signed out here only",
        `This device forgot its token, but couldn't reach ${account.server}. Also sign it out there, under "Where you're signed in".`,
      )
    })

  /** Whether one of our pages is open. */
  private here() {
    const now = this.context.ui.router.current()
    return now.type === "plugin" && now.id === ID
  }

  private show(name: string, data?: Record<string, string>) {
    // A copy, because OpenCode changes what it returned when it goes elsewhere.
    if (!this.here()) this.before = { ...this.context.ui.router.current() }
    this.context.ui.router.navigate({ type: "plugin", name, ...(data ? { data } : {}) })
  }

  private async showSessions() {
    // Before anything opens, so that a problem doesn't leave an empty page.
    this.known = await this.patiently(this.every())
    // Next to a local session if there is one.
    const { router, panel } = this.context.ui
    if (router.current().type !== "session" || !panel.open(SESSIONS)) this.show(SESSIONS)
  }

  /** Has the person choose one of their own sandboxes, or set up a machine to get one. */
  private async choosePlace(earlier: Session[]): Promise<{ machine: Machine; sandbox: string; name: string } | undefined> {
    for (;;) {
      const all = await this.patiently(this.ask(machines))
      if (!all.length) {
        await this.tell(...NO_MACHINES)
        return
      }
      const places = all.flatMap((machine) => machine.personal.map((sandbox) => ({ machine, ...sandbox })))
      const others = all.filter(({ personal }) => !personal.length)
      const possible = others.filter(({ unavailable }) => !unavailable)
      if (!places.length && possible.length) return void (await this.setUp(possible))
      const usable = places.filter(({ unavailable }) => !unavailable)
      const chosen = await this.context.ui.dialog.select<Place>({
        title: "Where should the agent work?",
        placeholder: "Search machines",
        current:
          usable.find(({ id }) => id === earlier[0]?.sandboxId) ??
          usable.find(({ machine }) => machine.id === earlier[0]?.machineId) ??
          usable[0],
        options: [...places, ...others.map((machine) => ({ machine, unavailable: machine.unavailable, full: null }))].map((place) => ({
          title: "id" in place ? nameOf(place) : `Set up ${place.machine.name}`,
          value: place,
          description: aboutMachine(place.machine, "id" in place ? place.direct : undefined),
          footer: footerOf(place),
        })),
      })
      if (!chosen) return
      const { machine, id, unavailable } = chosen
      if (unavailable) await this.tell(`${machine.name} can't be used`, unavailable)
      else if (id) return { machine, sandbox: id, name: nameOf(chosen) }
      else return void (await this.setUp([machine]))
    }
  }

  /** Has the person do that on the web page, where they see what it means. */
  private async setUp(all: Machine[]) {
    const [machine, ...more] = all
    if (!machine) return
    const id = encodeURIComponent(machine.id)
    const [one, several] = machine.setUpPage ? [`/set-up?machine=${id}`, "/set-up"] : [`/machines/${id}`, ""]
    await this.openPage(more.length ? several : one, {
      title: more.length ? "Set up a machine first" : `Set up ${machine.name} first`,
      why: "You get a sandbox there that stays, and your sessions work in it. You only do that once, on this page:",
      what: "set up a machine there",
      then: "Then run /swarm again.",
    })
  }

  /** Offers a page of the server for what OpenCode can't do. */
  private async openPage(path: string, say: { title: string; why: string; what: string; then: string }) {
    const page = this.server + path
    const open = await this.context.ui.dialog.confirm({
      title: say.title,
      message: [say.why, page, say.then].filter(Boolean).join("\n\n"),
      label: { confirm: "Open in browser", cancel: "Cancel" },
    })
    if (open && !(await openInBrowser(page)))
      await this.tell("The browser didn't open", `Open ${page} yourself, and ${say.what}. ${say.then}`.trim())
  }

  private async chooseConnection(
    earlier: Used[],
    machine: string,
    preferred?: Choice,
    /** What the person ran, to say what to run again. */
    command = "/swarm",
  ): Promise<Choice | undefined> {
    const everywhere = await this.patiently(this.ask(connectionChoices))
    // Not chosen, but shown, or people would wonder where they are.
    const outdated = everywhere.flatMap((connection) =>
      (connection.outdated ?? [])
        .filter((one) => one.machine === machine)
        .map(({ why }) => ({ title: connection.name, value: { ...connection, why }, footer: "Its host needs an update" })),
    )
    const here = everywhere.filter(
      ({ machines }) => !machines || machines.includes(machine),
    )
    const all = here.filter(({ signInAt }) => !signInAt)
    const signIns = here.filter(({ signInAt }) => signInAt)
    if (!all.length && !signIns.length && !outdated.length) {
      const copy = await this.context.ui.dialog.confirm({
        title: "No AI connections yet",
        message:
          "Agents need an AI service. You can copy an API key that you saved in OpenCode. " +
          `Or enter one at ${this.server}/ai, or run /swarm-claude or /swarm-chatgpt to use a plan of yours, then try again.`,
        label: { confirm: "Choose a key", cancel: "Cancel" },
      })
      return copy ? this.copyKey() : undefined
    }
    const chosen = await this.context.ui.dialog.select<Choice & { why?: string }>({
      title: "Which AI connection should it use?",
      placeholder: "Search AI connections",
      current: all.find(({ id }) => id === (preferred ?? { id: earlier[0]?.aiConnectionId }).id),
      options: [
        ...all.map((connection) => ({ title: connection.name, value: connection })),
        ...signIns.map((connection) => ({ title: connection.name, value: connection, footer: "Sign in first" })),
        ...outdated,
        ...(all.length ? [] : [{ title: "Copy an API key from OpenCode", value: NEW_KEY }]),
      ],
    })
    if (chosen === NEW_KEY) return this.copyKey()
    if (chosen?.why) {
      await this.tell("The host needs an update", chosen.why)
      return this.chooseConnection(earlier, machine, preferred, command)
    }
    if (!chosen?.signInAt) return chosen
    if (isChatgpt(chosen)) return signInThere(this.forPlans(), chosen, machine)
    // Never what the server says, because that could lead to another site.
    await this.openPage(pageOf(chosen.id, machine), {
      title: "Sign in first",
      why: `${chosen.name} needs you to sign in, on this page:`,
      what: "sign in there",
      then: `Then run ${command} again.`,
    })
    return undefined
  }

  private async chooseModel(connection: Choice, earlier: Used[]) {
    const { dialog } = this.context.ui
    const last = earlier.find(({ aiConnectionId }) => aiConnectionId === connection.id)?.model
    const type = async (description: string) =>
      (await dialog.prompt({ title: `Model for ${connection.name}`, description, value: last }))?.trim()
    let all: Choice[]
    try {
      all = await this.patiently(this.ask((access) => models(access, connection.id)))
    } catch (error) {
      if (!(error instanceof Problem) || isSignedOut(error)) throw error
      return type(`${error.message} You can still type a model's name.`)
    }
    if (!all.length) return type("The service doesn't list any. You can still type a model's name.")
    let typing = false
    const chosen = await dialog.select({
      title: `Model for ${connection.name}`,
      placeholder: "Search models",
      current: last,
      options: all.map(({ id, name }) => ({ title: name, value: id, description: name === id || isSharedId(id) ? undefined : id })),
      actions: [
        {
          bind: "ctrl+t",
          title: "Type another name",
          selection: "none",
          onTrigger: () => {
            typing = true
            dialog.clear()
          },
        },
      ],
    })
    return typing ? type("Enter the name that the service uses.") : chosen
  }

  /** Reads the repository of the local session or folder where the person works. */
  private lookHere() {
    const { data, ui } = this.context
    const place = this.here() ? this.before : ui.router.current()
    const session = place.type === "session" ? data.session.get(place.sessionID) : undefined
    const local = session?.metadata?.swarm ? undefined : session
    return localRepository(local?.location.directory ?? this.folder(), this.stopped.signal)
  }

  /** Offers to sign in again, once for all requests that failed because of it. */
  private async signedOut(account: Account) {
    if (!(await forget(account))) return
    this.leave()
    this.forgetAll(account)
    const again = await this.context.ui.dialog.confirm(
      needsApproval(account.server, account.version)
        ? {
            title: "Approve this device again",
            message:
              "The swarm's server was updated, and devices can do more now, such as open ports of your sandboxes on this " +
              "computer. Nobody allowed that for this device yet, so please approve it once more in your browser. " +
              "Nothing is wrong, and your remote sessions go on meanwhile.",
            label: { confirm: "Get a code", cancel: "Not now" },
          }
        : {
            title: "This device was signed out",
            message: "Someone signed it out, your password changed, or it wasn't used for 30 days. Sign in again?",
            label: { confirm: "Sign in", cancel: "Not now" },
          },
    )
    if (again) await this.signIn(account)
  }

  /** Someone else may sign in next. */
  private forgetAll(account: Account) {
    this.setOutside(true)
    this.ports.closeAll()
    void this.sharing?.signIns.endOf(accountOf(account)).catch(() => {})
    this.known = undefined
    this.latest = ""
    this.toldUpdate = false
    this.setAsking([])
    this.setGoingOn([])
    this.told.clear()
    this.opened.clear()
  }

  private signedInFirst(run: () => Promise<void>) {
    return this.explain(async () => {
      // One that is only approved again works as before meanwhile.
      if (this.waiting && !this.waiting.again) return this.showCode(this.waiting)
      await ((await load()) ? run() : this.signIn())
    })
  }

  private async signIn(before: Server = { server: "" }) {
    let { server: address } = before
    let problem: string | undefined
    for (;;) {
      const found = await this.dialogs.askForServer(this.context, this.stopped.signal, {
        address,
        isNew: !before.server,
        problem,
        connect: async (typed) => {
          address = parseAddress(typed)
          // Better to find out now than after the code was used.
          await prepare()
          return this.askForCode(address === before.server ? before : { server: address })
        },
      })
      if (!found) return
      try {
        const waiting = found instanceof Unknown ? await this.compare(address, found) : found
        if (!waiting) return
        this.waiting = { ...waiting, shown: false }
        break
      } catch (error) {
        if (!(error instanceof Problem)) throw error
        problem = error.message
      }
    }
    void this.explain(() => this.wait(this.waiting!))
    await this.showCode(this.waiting)
  }

  /** Asks a server for a code. Returns its fingerprint instead if only that says whose it is. */
  private async askForCode(to: Server): Promise<(Started & Server) | Unknown> {
    try {
      const started = await start(to, deviceName())
      return { ...started, ...whereIs(to) }
    } catch (error) {
      if (error instanceof Unknown) return error
      throw error
    }
  }

  /** Has the person compare the fingerprint of a server before it gets anything. */
  private async compare(server: string, { fingerprint }: Unknown): Promise<(Started & Server) | undefined> {
    const answer = await this.context.ui.dialog.prompt({
      title: "Is this your server?",
      description:
        `Its fingerprint is\n\n${inFours(fingerprint)}\n\n` +
        `Compare it with the one in the terminal where the server was started, or at ${server}/device in a browser ` +
        "where you're signed in. If they differ, someone may be pretending to be your server.\n\n" +
        "Type yes if they're the same.",
    })
    if (answer?.trim().toLowerCase() !== "yes") return
    const started = await this.patiently(this.askForCode({ server, fingerprint }))
    // Its key changed since a moment ago.
    if (started instanceof Unknown) throw started
    return started
  }

  private async showCode(waiting: Waiting) {
    waiting.shown = true
    await this.tell(
      `Your code is ${waiting.code}`,
      `Open ${waiting.server}/device in your browser and enter the code there.\n\n` +
        `It works once, for ten minutes. You can close this and keep working. ${commandFor(waiting)} shows the code again.`,
    )
    waiting.shown = false
  }

  /** Asks the server until the person has decided. */
  private async wait(waiting: Waiting) {
    const deadline = Date.now() + waiting.expiresInSeconds * 1000
    const pace = new Pace(this.link, waiting.askEverySeconds * 1000, LONGEST_WAIT)
    const { signal } = this.stopped
    let worked = true
    try {
      while (Date.now() < deadline) {
        await pace.rest(worked, signal)
        signal.throwIfAborted()
        const answer = await progress(waiting, waiting.secret).catch((error) => {
          if ((error instanceof Problem && error.passes) || this.waiting !== waiting) return undefined
          throw error
        })
        // They signed out meanwhile, so nobody needs this code any more.
        if (this.waiting !== waiting) return
        worked = answer !== undefined
        if (!answer) continue
        if (answer.state === "waiting") continue
        this.waiting = undefined
        if (answer.state === "approved") return await this.signedIn(waiting, answer)
        if (answer.state === "renewed") return await this.renewed(waiting)
        const stays = waiting.again ? " It stays signed in without that." : ""
        if (answer.state === "refused") return await this.announce(waiting, "Refused", `You refused this device in the browser.${stays}`)
        break
      }
      await this.announce(waiting, "That code is too old", `Run ${commandFor(waiting)} to get a new one.`)
    } finally {
      if (this.waiting === waiting) this.waiting = undefined
    }
  }

  /** Goes on with what needed it, unless the person does something else by now. */
  private async renewed({ shown, again }: Waiting) {
    if (!shown) return this.context.ui.toast.show({ message: `This device can do more now. Run /${again?.slash} to go on.`, variant: "success" })
    this.context.ui.dialog.clear()
    await again?.then()
  }

  private async signedIn({ server, fingerprint, shown }: Waiting, { token, username }: { token: string; username: string }) {
    const account = { server, fingerprint, username, token, version: versionAt(server) }
    try {
      await save(account)
    } catch (error) {
      await signOut(account).catch(() => {})
      throw error
    }
    this.setOutside(false)
    if (shown) {
      this.context.ui.dialog.clear()
      return this.opens()
    }
    // Don't get in the way of what the person does now.
    this.context.ui.toast.show({
      message: `Signed in to the swarm as ${username}. Run /swarm to start.`,
      variant: "success",
    })
  }

  private async announce(waiting: Waiting, title: string, message: string) {
    if (waiting.shown) return this.tell(title, message)
    this.context.ui.toast.show({ title, message, variant: "warning" })
  }

  private tell(title: string, message: string) {
    return this.context.ui.dialog.alert({ title, message })
  }

  /** Says so if an answer takes a while. */
  private async patiently<T>(answer: Promise<T>, message = "Asking the swarm's server…") {
    const timer = setTimeout(() => this.context.ui.toast.show({ message }), SLOW)
    try {
      return await answer
    } finally {
      clearTimeout(timer)
    }
  }

  /** Shows what went wrong, instead of leaving it to OpenCode. */
  private async explain(run: () => Promise<void> | void) {
    try {
      await run()
    } catch (error) {
      // The person already sees the question whether to sign in again.
      if (this.stopped.signal.aborted || isSignedOut(error)) return
      const reason = error instanceof Error ? error.message : String(error)
      const isSaved = error instanceof Unreachable && (await load().catch(() => undefined))
      await this.tell("The swarm isn't available", isSaved ? `${reason}\n\n${GONE}` : reason)
    }
  }
}

const heardIn = ({ storage }: Context) => storage.store("long-work", { initial: { told: [] as string[], opened: [] as string[] } })
const noticeOf = ({ sessionId, toldAt }: GoesOn) => `${sessionId}/${toldAt}`
/** Says for how long several agents have worked, all of them. */
export const aboutLong = (all: GoesOn[]) => `${all.length} agents have ${worked(Math.min(...all.map(({ hours }) => hours)))}`

const seenIn = ({ storage }: Context) => storage.store("machines", { initial: { ids: [] as string[] } })

/** The person's sandbox there may be of another kind than new ones. */
export const aboutMachine = ({ system, network, direct: usually }: Machine, direct = usually) => {
  const where = SYSTEMS[system] ?? system
  return [direct ? `${where} directly on the host` : where, network && NETWORKS[network]].filter(Boolean).join(", ")
}

/** Someone with more than one sandbox on a machine needs to tell them apart. */
const nameOf = ({ machine, name }: { machine: Machine; name?: string }) =>
  machine.personal.length > 1 && name ? `${machine.name}, ${name}` : machine.name

const footerOf = ({ machine: { state }, unavailable, full }: Omit<Machine["personal"][number], "id"> & { machine: Machine }) => {
  if (state !== "online") return STATES[state] ?? state
  if (unavailable) return "Can't be used"
  return full ? "Has to wait for a place" : STATES[state]
}

/** Says which repository and branch. */
export const placeOf = ({ address, branch }: Repository) => (branch ? `${address}, branch ${branch}` : address)

/** Nothing else would lead to another server, because this computer keeps the address of the old one. */
const GONE = "If this server is gone for good, run /swarm-sign-out. Then /swarm connects to another one."

const deviceName = () => hostname().replace(/\.local$/, "")
const commandFor = ({ again }: Waiting) => (again ? `/${again.slash}` : "/swarm")

const isSignedOut = (error: unknown) => error instanceof Problem && error.status === 401

/** Whether a form closed with an answer. Closing it is one too, because that refuses. */
const hasAnswer = (state: FormState) =>
  state.status === "answered" ? state.answer.answer !== "read" : state.status === "cancelled" && state.message !== UNANSWERED

/** Names a question among those of all sessions. */
const keyOf = ({ id, sessionId }: Asking) => `${sessionId}/${id}`
