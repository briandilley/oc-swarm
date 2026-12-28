import type { SessionInfo } from "@opencode/client"
import type { Context, Destination } from "@opencode/plugin/tui/context"
import { randomUUID } from "node:crypto"
import { hostname } from "node:os"
import { setTimeout as sleep } from "node:timers/promises"
import { createSignal } from "solid-js"

import { openAccounts } from "./accounts.ts"
import { type Account, forget, isMissing, load, prepare, save } from "./account.ts"
import { allow } from "./allowed.ts"
import { openInBrowser } from "./browser.ts"
import type { Server } from "./certificate.ts"
import { PRIVACY } from "./chatgpt.ts"
import { configured } from "./configured.ts"
import type { Answer, Question } from "./conversation.ts"
import { detailsOf } from "./details.ts"
import { type Dropped, keepWhole, onDrop } from "./drop.ts"
import { AddedFiles, NEVER_ARRIVED } from "./files.ts"
import { readKey, type Saved, savedAccounts } from "./keys.ts"
import { Link, Pace } from "./link.ts"
import { agentOf, type Asks, folderOf, prepareFolder, PROVIDER, type Start, State } from "./native-session.ts"
import { aboutStart } from "./new-session.ts"
import { checkPlace } from "./place.ts"
import { choosePlan, waits } from "./planned.ts"
import { Ports } from "./ports.ts"
import { type Whole, wholeIn } from "./reading.ts"
import { type Local, localRepository, type Repository, webAddress } from "./repository.ts"
import {
  type Access,
  addConnection,
  addedConnection,
  answer,
  approvePlan,
  arrived,
  type Asking,
  type Choice,
  connectionChoices,
  connectionsToExtend,
  create,
  endPlan,
  type Machine,
  machines,
  modelOf,
  models,
  needsApproval,
  NO_PLANS,
  type NewConnection,
  type NewSession,
  parseAddress,
  type Plan,
  plan,
  plans,
  Problem,
  progress,
  prompt,
  questions,
  reconnect,
  Renewed,
  type Session,
  session,
  sessions,
  signOut,
  start,
  type Started,
  Unknown,
  versionAt,
  whereIs,
} from "./server.ts"
import { stateOf } from "./state.ts"
import { chooseShared } from "./share.ts"
import { accountOf, type Kept, Sharing } from "./sharing.ts"
import { isSharedId } from "./speaks.ts"
import { inFours, plain, titleOf } from "./text.ts"
import { keepUnread } from "./unread.ts"

export const ID = "oc-swarm"
/** The list of remote sessions, both as a page and as a panel. */
export const SESSIONS = "oc-swarm.sessions"
/** The panel with the agents of a plan. */
export const AGENTS = "oc-swarm.agents"
/** The command that shows what an agent asks. */
export const ANSWER = "oc-swarm.answer"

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
/** The same while the person waits for something. */
const LONGEST_WAIT = 15_000
/** How often to send a file. If it fails each time although the server answers in between, the
 * connection is too slow for it. */
const MOST_TRIES = 3
/** How long after the person sent it a prompt may still go by itself, if a file had to be sent again. */
const LATEST = 2 * 60_000
/** How often to look for machines that the person could set up. */
const MACHINES_EVERY = 60_000

const NOT_SENT = "The connection was lost before this was sent. Press enter to send it."
const NOT_ANSWERED = "The connection was lost before your answer arrived, so the agent still waits for it."
const NO_MACHINES = ["No machines yet", "You can't use any machine yet. Ask an administrator to add you to one."] as const
const NOT_ADDED = "The connection was lost before the key arrived, so nothing was added."
/** What the server takes as the name of an AI connection. */
const LONGEST_NAME = 60

/** What `unsure` calls the choice of another AI connection. */
export const choiceIn = (session: string) => `${session} connection`

const LOOKING = "Looking at your local repository…"
const EMPTY_FOLDER: Repository = { address: "", branch: "" }
/** What someone without any other AI connection can choose. */
const NEW_KEY: Choice = { id: "", name: "" }

/** What the person chose for a session that has no prompt yet. Without a repository, it
 * starts with an empty folder. */
export type Draft = {
  machine: Machine
  /** Their own one there. */
  sandbox: string
  connection: Choice
  model: string
  /** As people know it. */
  modelName: string
  repository: Repository | undefined
  /** The repository that they work in here. */
  local: Local | undefined
}

/** Where a new session can work: one of the person's sandboxes, or a machine without any. */
type Place = { machine: Machine; id?: string; name?: string; direct?: boolean; unavailable?: string | null }

/** A code that waits for the person to approve it in their browser. */
type Waiting = Started & Server & {
  /** Whether the dialog with the code is open. */
  shown: boolean
}

/** A prompt on its way to the server. */
type Sending = { text: string; done: Promise<void> }

export class Swarm {
  /** Of the models that this offered. */
  private readonly modelNames = new Map<string, string>()
  private readonly context: Context
  /** The connection to the server, and whether it was lost for longer than a moment. */
  readonly link: Link
  readonly lost: () => boolean
  private readonly stopped = new AbortController()
  private waiting?: Waiting
  /** Where the person was before one of our pages. */
  private before: Destination = { type: "home" }
  /** The sessions as they were last, to have something to show at once. */
  known: Session[] = []
  /** The remote session that was opened last. */
  latest = ""
  /** Where the person is signed in. */
  server = ""
  readonly draft: () => Draft | undefined
  private readonly setDraft: (draft: Draft | undefined) => void
  /** Lets the person go on typing on our page. OpenCode returns to where they were a moment
   * after a dialog closed, and forgets the place if the next one opens before that. */
  private refocus = nowhere
  /** What the person typed but didn't send, by session. */
  readonly unsent = new Map<string, string>()
  /** The files that go with that. */
  readonly files: AddedFiles
  /** Prompts on their way, by session. */
  private readonly prompts: () => ReadonlyMap<string, Sending>
  private readonly setPrompts: (prompts: ReadonlyMap<string, Sending>) => void
  /** What was sent last and may not have arrived, with its ID, by session. Sending exactly
   * that again counts once. */
  private readonly tried = new Map<string, { what: string; id: string }>()
  /** What was on its way when the connection was lost, until it is known whether it arrived:
   * a session, a question in one, or a choice for one. */
  readonly unsure: () => ReadonlySet<string>
  private readonly setUnsure: (unsure: ReadonlySet<string>) => void
  /** What agents wait for the person to answer. */
  readonly asking: () => Asking[]
  private readonly setAsking: (asking: Asking[]) => void
  /** The session whose conversation is on the screen, with everything its agent asks. */
  private readonly onPage: () => string
  readonly setShown: (session: string) => void
  /** The questions that the person was told about. */
  private readonly told = new Set<string>()
  /** Those that opened in a session of OpenCode, which tells the person by itself. */
  private readonly opened = new Set<string>()
  /** The answers on their way, so that no second one can overtake the first. */
  private readonly sending = new Set<string>()
  /** Grows when questions were settled here. A list from before that is out of date. */
  private settledTimes = 0
  /** When the person last used the keyboard. */
  private typed = 0
  /** Whether the person heard that something needs an update. */
  private toldUpdate = false
  /** The machines that the person set up or was told about, also by an earlier OpenCode. */
  private seen?: ReturnType<typeof seenIn>
  /** What remote agents may use on this computer. */
  private sharing?: Sharing
  /** Ports of the person's sandboxes that are open on this computer. */
  readonly ports: Ports

  constructor(context: Context) {
    this.context = context
    this.files = new AddedFiles(context)
    const [lost, setLost] = createSignal(false)
    this.lost = lost
    this.link = new Link(setLost)
    ;[this.unsure, this.setUnsure] = createSignal<ReadonlySet<string>>(new Set())
    ;[this.prompts, this.setPrompts] = createSignal<ReadonlyMap<string, Sending>>(new Map())
    ;[this.asking, this.setAsking] = createSignal<Asking[]>([])
    ;[this.onPage, this.setShown] = createSignal("")
    ;[this.draft, this.setDraft] = createSignal<Draft>()
    this.ports = new Ports({
      context,
      link: this.link,
      left: this.stopped.signal,
      load,
      request: (account, ask) => this.request(account, ask),
      ask: (request) => this.ask(request),
      signedIn: (run) => this.signedInFirst(run).finally(() => this.refocus()),
      patiently: (answer) => this.patiently(answer),
      sandboxHere: () => this.sandboxHere(),
    })
  }

  /** Notices from now on what makes it worth trying again: the computer woke up, or the
   * person does something. */
  begins() {
    const { renderer } = this.context
    const { hurry } = this
    const types = () => void (this.typed = Date.now())
    renderer.keyInput.on("keypress", hurry)
    // First, so that the listeners below still hear of what it keeps.
    keepUnread(this.context, () => Boolean(this.native()), this.stopped.signal)
    // Before all others, because OpenCode keeps the keys to itself that do something there, such as Enter.
    renderer.keyInput.prependListener("keypress", types)
    renderer.keyInput.prependListener("paste", types)
    const session = () => this.native()?.local
    const whole = keepWhole(this.context, session)
    renderer.keyInput.prependListener("keypress", whole)
    const paste = onDrop(this.context, session, this.drop)
    renderer.keyInput.on("paste", paste)
    renderer.on("focus", hurry)
    this.stopped.signal.addEventListener("abort", () => {
      renderer.keyInput.off("keypress", hurry)
      renderer.keyInput.off("keypress", types)
      renderer.keyInput.off("keypress", whole)
      renderer.keyInput.off("paste", types)
      renderer.keyInput.off("paste", paste)
      renderer.off("focus", hurry)
    })
    this.link.watchClock(this.stopped.signal)
    const forget = this.context.data.on("form.created", ({ data }) => {
      const { asks } = (data.form.metadata?.swarm ?? {}) as { asks?: Asks }
      if (asks) this.opened.add(`${asks.remote}/${asks.question}`)
    })
    this.stopped.signal.addEventListener("abort", forget)
    void this.tellProblem()
    this.seen = seenIn(this.context)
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

  /** Whether the person used the keyboard a moment ago, in milliseconds. */
  typedWithin = (moment: number) => Date.now() - this.typed < moment

  /** Leaves nothing of ours on the screen. */
  stop = () => {
    this.stopped.abort()
    if (this.waiting?.shown) this.context.ui.dialog.clear()
    this.leave()
  }

  /** Remembers how to go on typing on a page, until that page goes away. The next one may
   * have come before that. */
  typesHere = (focus: () => void) => {
    this.refocus = focus
    return () => {
      if (this.refocus === focus) this.refocus = nowhere
    }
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
  private async pick() {
    // The other part of the plugin may still start, or never does.
    const missing = await this.patiently(this.problemHere(), "Looking whether remote sessions can open here…")
    if (missing) return this.openOnWeb("/sessions", missing)
    const [all, earlier] = await this.patiently(Promise.all([this.ask(machines), this.ask(sessions)]))
    if (!all.length && !earlier.length) return this.tell(...NO_MACHINES)
    const waits = (one: Session) => stateOf(one).tone === "warning"
    const row = (one: Session) => ({
      title: titleOf(one),
      value: { session: one },
      description: one.machineName,
      footer: stateOf(one).label,
      category: waits(one) ? "Needs you" : "Remote sessions",
    })
    const chosen = await this.context.ui.dialog.select<{ session: Session } | Place>({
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
      ],
    })
    if (!chosen) return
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
    const connection = await this.chooseConnection(earlier, machine.id, { preferred })
    const model = connection && (await this.chooseModel(connection, earlier))
    if (!connection || !model) return
    const repository = await this.confirmStart(name, await this.patiently(looking, LOOKING))
    if (!repository) return
    await this.createNative(machine.name, { machine: machine.id, sandbox, ...repository }, `${connection.id}/${model}`)
  }

  /** Says what the agent starts with and what it won't get, before anything starts. */
  private async confirmStart(place: string, local: Local | undefined): Promise<Repository | undefined> {
    const { dialog } = this.context.ui
    const start = local?.repository ?? EMPTY_FOLDER
    const answer = dialog.confirm({
      title: `New session on ${place}`,
      message: aboutStart(start, local, this.server),
      label: { confirm: "Start", cancel: "Change" },
    })
    dialog.set({ size: "large" })
    const isRight = await answer
    // Newer versions of OpenCode also say no for Esc, so Esc in the list has to end this.
    return isRight ? start : isRight === false ? this.chooseRepository(local) : undefined
  }

  /** What this version of OpenCode can't do with remote sessions. Another folder can have a problem of its own. */
  private problemHere = (directory?: string) =>
    this.inServer((state) => state.problem({}, directory ? { location: { directory } } : undefined)).then(
        (answer) => (answer as { problem: string }).problem,
        () => "The part of the swarm's plugin that shows remote sessions didn't start. Run /restart, and if that doesn't help, update the plugin.",
      )

  /** The machine's session that is on the screen as one of OpenCode's. */
  native = (): { local: string; remote?: string } | undefined => {
    const route = this.context.ui.router.current()
    const session = route.type === "session" ? this.context.data.session.get(route.sessionID) : undefined
    const start = session?.metadata?.swarm as Start | undefined
    return start && session ? { local: session.id, remote: start.remote } : undefined
  }

  /** Has OpenCode list what the machine of the open session can use now. Without the server, its list stays as it is. */
  refreshModels = () => {
    const { local = "" } = this.native() ?? {}
    const directory = this.context.data.session.get(local)?.location.directory
    if (directory) void this.stateRpc().refresh({}, { location: { directory } }).catch(() => {})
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

  /** Shows what the agent of the session on the screen changed. */
  showChanges = () => {
    const id = this.native()?.remote
    if (id) return this.show("changes", { id, from: "native" })
    this.context.ui.toast.show({ message: "This opens in a remote session, once its agent has a prompt." })
  }

  /** Says in what state the session on the screen is, what it uses, and where it is on the web. */
  details = () =>
    this.signedInFirst(async () => {
      const id = this.native()?.remote
      if (!id) return this.context.ui.toast.show({ message: "This opens in a remote session, once its agent has a prompt." })
      const now = await this.patiently(this.ask((access) => session(access, id)))
      const { dialog } = this.context.ui
      const read = dialog.alert({ title: titleOf(now), message: detailsOf(now, this.server) })
      // Addresses only work in one piece.
      dialog.set({ size: "xlarge" })
      await read
    })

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
    const id = await this.createNative(remote.machineName, { remote: remote.id, ...(remote.machineId && { machine: remote.machineId }) }, model, titleOf(remote))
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

  /** Asks what a new session needs. Its page then waits for the prompt. */
  start = () => this.signedInFirst(() => this.prepareSession())

  private async prepareSession(preferred?: Choice) {
    // Meanwhile, because it may take a moment.
    const looking = this.lookHere()
    const earlier = await this.patiently(this.ask(sessions))
    const place = await this.choosePlace(earlier)
    const connection = place && (await this.chooseConnection(earlier, place.machine.id, { preferred }))
    const model = connection && (await this.chooseModel(connection, earlier))
    if (!place || !connection || !model) return
    const local = await this.patiently(looking, LOOKING)
    const repository = local?.repository ? await this.chooseRepository(local) : EMPTY_FOLDER
    if (!repository) return
    const modelName = (isSharedId(model) && this.modelNames.get(model)) || model
    const { machine, sandbox } = place
    this.setDraft({ machine, sandbox, connection, model, modelName, local, repository: repository.address ? repository : undefined })
    this.show("new")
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
  approve = ({ id, version, hours, messages }: Plan) =>
    this.once(
      id,
      async (access) => (await approvePlan(access, id, { version, hours, messages }), true),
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
    }).finally(() => this.refocus())

  /** The sandbox of the remote session that is on the screen, if any. */
  private async sandboxHere() {
    const page = this.context.ui.router.current()
    const id = page.type === "plugin" && page.id === ID ? page.data?.id : this.native()?.remote
    if (!id) return
    const now = await this.ask((access) => session(access, id))
    return now.sandboxId ? { id: now.sandboxId, name: `${titleOf(now)} on ${now.machineName}` } : undefined
  }

  /** Where the person works on this computer. In a remote session, OpenCode names the empty folder of its machine, so
   * this is where they opened OpenCode. */
  private folder = () => {
    const { data, location } = this.context
    return ((!this.native() && location) || data.location.default()).directory
  }

  /** Shows the person's ChatGPT accounts, or signs them in to one. */
  chatgpt = () =>
    this.signedInFirst(() =>
      openAccounts({
        context: this.context,
        ask: (request) => this.ask(request),
        patiently: (answer, message) => this.patiently(answer, message),
        tell: (title, message) => this.tell(title, message),
        page: () => `${this.server}/ai`,
        privacy: () => `${this.server}${PRIVACY}`,
        signal: this.stopped.signal,
      }),
    )

  /** Lets the person start from something else than they chose before. */
  changeRepository = () =>
    this.explain(async () => {
      // They may have committed or pushed since then.
      const local = await this.patiently(this.lookHere(), LOOKING)
      const repository = await this.chooseRepository(local, this.draft()?.repository)
      const draft = this.draft()
      if (repository && draft) this.setDraft({ ...draft, local, repository: repository.address ? repository : undefined })
    }).finally(() => this.refocus())

  /** Has the person choose another AI connection for a session that can't use its own. */
  reconnect = (id: string) =>
    this.signedInFirst(async () => {
      const earlier = await this.patiently(this.ask(sessions))
      const before = await this.patiently(this.ask((access) => session(access, id)))
      const connection = await this.chooseConnection(earlier, before.machineId, {
        except: before.modelGone ? null : before.aiConnectionId,
      })
      const model = connection && (await this.chooseModel(connection, earlier))
      if (!model) return
      try {
        // Another device may have chosen one too. The server takes the first.
        const now = await this.once(
          choiceIn(id),
          async (access) => (await reconnect(access, id, connection.id, model), connection.id),
          async (access) => {
            const { aiConnectionId, modelGone } = await session(access, id)
            // All shared models have the same connection.
            const isNew = aiConnectionId !== before.aiConnectionId || (before.modelGone && !modelGone)
            return aiConnectionId && isNew ? aiConnectionId : undefined
          },
          "The connection was lost before your choice arrived, so nothing changed.",
        )
        if (now !== connection.id) throw new Problem("Another one was chosen for this session meanwhile.", NEVER_ARRIVED)
      } catch (error) {
        if (!(error instanceof Problem) || isSignedOut(error)) throw error
        this.context.ui.toast.show({ title: `${connection.name} wasn't chosen`, message: error.message, variant: "error" })
      }
    }).finally(() => this.refocus())

  /** Copies an API key from OpenCode to the server, where it becomes an AI connection. */
  addAccount = () =>
    this.signedInFirst(async () => {
      const added = await this.copyKey()
      if (!added) return
      this.refreshModels()
      const now = await this.context.ui.dialog.confirm({
        title: `${added.name} was added`,
        message: "Your remote agents can use it from now on. Start a remote session with it?",
        label: { confirm: "Start a session", cancel: "Not now" },
      })
      if (!now) return
      if (await this.problemHere()) return this.prepareSession(added)
      const earlier = await this.patiently(this.ask(sessions))
      const place = await this.choosePlace(earlier)
      if (place) await this.startIn(place, earlier, added)
    }).finally(() => this.refocus())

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

  /** Starts the session that was prepared, and shows it. */
  async begin({ machine, sandbox, connection, model, repository }: Draft, text: string) {
    const place = { machineId: machine.id, sandboxId: sandbox }
    const files = await this.sendFiles("")
    const asked: Omit<NewSession, "promptId"> = { ...place, aiConnectionId: connection.id, model, text }
    if (files.length) asked.files = files
    if (repository) Object.assign(asked, { repository: repository.address, branch: repository.branch })
    // Sending it twice must not start two agents.
    const promptId = this.idFor("", JSON.stringify(asked))
    const id = await this.once(
      "",
      async (access) => (await create(access, { ...asked, promptId })).id,
      (access) => arrived(access, promptId),
      "The connection was lost before the session started. Press enter to start it.",
    ).catch((error) => this.refused("", files, error))
    this.tried.delete("")
    this.files.arrived("", files)
    if (this.here()) return this.openSession(id)
    // The person went back to local work meanwhile, so leave them there.
    this.latest = id
    this.context.ui.toast.show({ message: "The remote session started. Run /swarm to see it.", variant: "success" })
  }

  /** Sends a prompt to a session. Goes on if the person leaves its page. */
  prompt(session: string, text: string) {
    const send = async () => {
      try {
        const files = await this.sendFiles(session)
        const id = this.idFor(session, JSON.stringify([text, files]))
        await this.once(
          session,
          async (access) => (await prompt(access, session, id, text, files), true),
          async (access) => (await arrived(access, id)) !== undefined || undefined,
          NOT_SENT,
        ).catch((error) => this.refused(session, files, error))
        this.tried.delete(session)
        this.files.arrived(session, files)
        if (this.unsent.get(session) === text) this.unsent.delete(session)
      } catch (error) {
        if (this.shown() !== session && !this.stopped.signal.aborted)
          this.context.ui.toast.show({ message: "A prompt to a remote agent wasn't sent. Run /swarm to see it.", variant: "warning" })
        throw error
      } finally {
        this.setPrompts(new Map([...this.prompts()].filter(([one]) => one !== session)))
      }
    }
    const done = send()
    this.setPrompts(new Map(this.prompts()).set(session, { text, done }))
    return done
  }

  /** Sends the files that go with a prompt, before the prompt itself. Unlike a prompt, a file
   * that arrives twice does no harm, so this goes on by itself after the connection was lost. */
  private async sendFiles(session: string) {
    const began = Date.now()
    let again = false
    // By the clock, because timers stand still while the computer sleeps.
    const inTime = () => {
      if (again && Date.now() - began > LATEST) throw new Problem(NOT_SENT, NEVER_ARRIVED)
    }
    try {
      const files = await this.files.send(session, async (request, stop) => {
        for (let tries = 1; ; tries++) {
          try {
            return await this.ask(request)
          } catch (error) {
            if (!(error instanceof Problem) || !error.passes || tries === MOST_TRIES) throw error
          }
          again = true
          const left = AbortSignal.any([stop, this.stopped.signal])
          const reached = this.onceReached((access) => questions(access, left), left, inTime).then(inTime)
          await reached.catch((error) => {
            // The next try says that the person stopped it.
            if (!stop.aborted) throw error
          })
        }
      })
      inTime()
      return files
    } catch (error) {
      if (error instanceof Problem && error.status === 0) throw new Problem(NOT_SENT, NEVER_ARRIVED)
      throw error
    }
  }

  /** The server may have refused a prompt because it doesn't have its files any more. */
  private refused(session: string, files: string[], error: unknown): never {
    if (error instanceof Problem && error.status < NEVER_ARRIVED) this.files.sendAgain(session, files)
    throw error
  }

  /** The prompt that is on its way to a session, if any. */
  onItsWay = (session: string) => this.prompts().get(session)

  /** The ID that this had when it was sent before, or a new one. */
  private idFor(session: string, what: string) {
    const before = this.tried.get(session)
    if (before?.what === what) return before.id
    const id = randomUUID()
    this.tried.set(session, { what, id })
    return id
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

  /** Asks for something until the server answers, and less often the longer that takes. `check`
   * throws once it isn't wanted any more. */
  private async onceReached<T>(request: (access: Access) => Promise<T>, left: AbortSignal, check = nowhere): Promise<T> {
    const pace = new Pace(this.link, 0, LONGEST_WAIT)
    for (;;) {
      await pace.rest(false, left)
      left.throwIfAborted()
      check()
      try {
        return await this.ask(request)
      } catch (error) {
        if (!(error instanceof Problem) || !error.passes) throw error
      }
    }
  }

  /** Shows a session, or something that its agent asks. */
  openSession(id: string, question = "") {
    this.latest = id
    // The time makes it another visit, in case this question was opened before.
    this.show("session", { id, question, time: String(Date.now()) })
  }

  openChanges(id: string) {
    this.show("changes", { id })
  }

  /** What waits for an answer and isn't on the screen already. */
  elsewhere = () => this.asking().filter(({ sessionId }) => sessionId !== this.shown())

  /** Shows something that an agent waits for, so that the person can answer it. */
  answerNext = () => {
    const known = this.elsewhere()[0] ?? this.asking()[0]
    // At once, because what they type while they wait would end up in the question.
    if (known) return this.openQuestion(known)
    return this.signedInFirst(async () => {
      let typed = false
      const notice = () => void (typed = true)
      const { keyInput } = this.context.renderer
      keyInput.on("keypress", notice)
      try {
        const asking = await this.patiently(this.ask((access) => this.look(access)))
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

  private openQuestion({ sessionId, id }: Asking) {
    if (this.onPage()) return this.openSession(sessionId, id)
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
          const waits = (await questions(access)).some((one) => one.sessionId === session && one.id === question)
          // Otherwise the conversation says who answered what.
          return waits ? undefined : true
        },
        NOT_ANSWERED,
      )
      this.settled(session, (id) => id === question)
    } finally {
      this.sending.delete(key)
    }
  }

  /** Stops saying that these questions wait, without asking the server first. */
  settled(session: string, which: (question: string) => boolean) {
    this.settledTimes += 1
    this.setAsking(this.asking().filter(({ id, sessionId }) => sessionId !== session || !which(id)))
  }

  /** Asks what waits. Nothing does for someone who signed out meanwhile. */
  private async look(access: Access, signal?: AbortSignal): Promise<Asking[]> {
    const before = this.settledTimes
    const asking = await questions(access, signal)
    if ((await load())?.token !== access.token) return []
    return before === this.settledTimes ? asking : this.look(access, signal)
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
      await pace.rest(worked, signal)
      const account = await load()
      if (signal.aborted) return
      worked = true
      if (!account || account.token === refused) {
        this.setAsking([])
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
        worked = true
        continue
      }
      if (Date.now() < nextMachines) continue
      nextMachines = Date.now() + MACHINES_EVERY
      // Later is soon enough if this fails. It mustn't delay the questions of agents.
      const all = this.request(account, (access) => machines(access, signal))
      await all.then((all) => this.tellMachines(all)).catch(() => {})
    }
  }

  /** Once, because nobody hears of waiting agents until then. */
  private tellUpdate({ message }: Problem) {
    if (this.toldUpdate) return
    this.toldUpdate = true
    this.context.ui.toast.show({ title: "The swarm needs an update", message, variant: "warning" })
  }

  /** Once for each question, in the way the person chose for OpenCode's own. */
  private tellAbout(asking: Asking[]) {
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
    this.known = await this.patiently(this.ask(sessions))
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
    earlier: Session[],
    machine: string | null,
    { preferred, except }: { preferred?: Choice; except?: string | null } = {},
  ): Promise<Choice | undefined> {
    const everywhere = await this.patiently(this.ask(connectionChoices))
    // Not chosen, but shown, or people would wonder where they are.
    const outdated = everywhere.flatMap((connection) =>
      (connection.outdated ?? [])
        .filter((one) => one.machine === machine)
        .map(({ why }) => ({ title: connection.name, value: { ...connection, why }, footer: "Its host needs an update" })),
    )
    const here = everywhere.filter(
      ({ machines }) => !machines || (machine && machines.includes(machine)),
    )
    const all = here.filter(({ id, signInAt }) => !signInAt && id !== except)
    // Also the one that this session has, because signing in again is a way to go on.
    const signIns = here.filter(({ signInAt }) => signInAt)
    if (!all.length && !signIns.length && !outdated.length) {
      const copy = await this.context.ui.dialog.confirm({
        title: except ? "No other AI connection" : "No AI connections yet",
        message:
          `${except ? "This session needs another one to go on" : "Agents need an AI service"}. You can copy an API key that you saved in OpenCode. ` +
          `Or enter one at ${this.server}/ai${except ? "" : ", or run /swarm-chatgpt to use your ChatGPT plan"}, then try again.`,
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
      return this.chooseConnection(earlier, machine, { preferred, except })
    }
    if (!chosen?.signInAt) return chosen
    // Never what the server says, because that could lead to another site.
    await this.openPage(`/ai/claude/${encodeURIComponent(chosen.id)}`, {
      title: "Sign in first",
      why: `${chosen.name} needs you to sign in, on this page:`,
      what: "sign in there",
      then: except === undefined ? "Then run /swarm again." : "Then come back here and go on.",
    })
    return undefined
  }

  private async chooseModel(connection: Choice, earlier: Session[]) {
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
    for (const { id, name } of all) this.modelNames.set(id, name)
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

  /** Has no address if the person wants an empty folder. */
  private async chooseRepository(local: Local | undefined, now?: Repository): Promise<Repository | undefined> {
    const { dialog } = this.context.ui
    const here = local?.repository
    const other: Repository = { address: "", branch: "" }
    const chosen = await dialog.select({
      title: "What should the agent start with?",
      placeholder: "Search",
      options: [
        ...(here ? [{ title: "This repository", value: here, description: here.address.replace("https://", "") }] : []),
        { title: "Another repository or branch", value: other },
        { title: "An empty folder", value: EMPTY_FOLDER },
      ],
    })
    if (chosen !== other) return chosen

    const start = now ?? here
    let typed: string | undefined = start?.address
    let mistake = ""
    for (;;) {
      typed = await dialog.prompt({
        title: "Which repository?",
        description: `${mistake}Enter the full address of a public Git repository.`,
        placeholder: "https://github.com/alex/shop",
        value: typed,
      })
      if (!typed?.trim()) return
      const read = webAddress(typed)
      if ("address" in read) {
        const branch = await dialog.prompt({
          title: "Which branch?",
          description: "Leave this empty for the repository's usual one.",
          value: read.address === start?.address ? start.branch : "",
        })
        return branch === undefined ? undefined : { address: read.address, branch: branch.trim() }
      }
      mistake = `That address ${read.problem}. `
    }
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
    this.ports.closeAll()
    void this.sharing?.signIns.endOf(accountOf(account)).catch(() => {})
    this.known = []
    this.latest = ""
    this.setDraft(undefined)
    this.unsent.clear()
    this.files.forgetAll()
    this.tried.clear()
    this.toldUpdate = false
    this.setAsking([])
    this.told.clear()
    this.opened.clear()
  }

  private signedInFirst(run: () => Promise<void>) {
    return this.explain(async () => {
      if (this.waiting) return this.showCode(this.waiting)
      await ((await load()) ? run() : this.signIn())
    })
  }

  private async signIn(before: Server = { server: "" }) {
    const { dialog } = this.context.ui
    let { server } = before
    let mistake: string | undefined
    for (;;) {
      const typed = await dialog.prompt({
        title: "Connect to your swarm",
        description: mistake ?? "Enter the address of the server.",
        placeholder: "https://swarm.example",
        value: server,
      })
      if (!typed?.trim()) return
      server = typed
      try {
        const address = parseAddress(typed)
        // Better to find out now than after the code was used.
        await prepare()
        const found = await this.ownServer(address === before.server ? before : { server: address })
        if (!found) return
        this.waiting = { ...found, shown: false }
        break
      } catch (error) {
        if (!(error instanceof Problem)) throw error
        mistake = error.message
      }
    }
    void this.explain(() => this.wait(this.waiting!))
    await this.showCode(this.waiting)
  }

  /** Asks a server for a code. If only its fingerprint says whose it is, the person has to
   * compare that first. */
  private async ownServer(to: Server): Promise<(Started & Server) | undefined> {
    try {
      const started = await this.patiently(start(to, hostname().replace(/\.local$/, "")))
      return { ...started, ...whereIs(to) }
    } catch (error) {
      if (!(error instanceof Unknown)) throw error
      const answer = await this.context.ui.dialog.prompt({
        title: "Is this your server?",
        description:
          `Its fingerprint is\n\n${inFours(error.fingerprint)}\n\n` +
          `Compare it with the one in the terminal where the server was started, or at ${to.server}/device in a browser ` +
          "where you're signed in. If they differ, someone may be pretending to be your server.\n\n" +
          "Type yes if they're the same.",
      })
      if (answer?.trim().toLowerCase() !== "yes") return
      return this.ownServer({ server: to.server, fingerprint: error.fingerprint })
    }
  }

  private async showCode(waiting: Waiting) {
    waiting.shown = true
    await this.tell(
      `Your code is ${waiting.code}`,
      `Open ${waiting.server}/device in your browser and enter the code there.\n\n` +
        "It works once, for ten minutes. You can close this and keep working. /swarm shows the code again.",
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
          if (error instanceof Problem && error.passes) return undefined
          throw error
        })
        worked = answer !== undefined
        if (!answer) continue
        if (answer.state === "waiting") continue
        this.waiting = undefined
        if (answer.state === "approved") return await this.signedIn(waiting, answer)
        if (answer.state === "refused") return await this.announce(waiting, "Refused", "You refused this device in the browser.")
        break
      }
      await this.announce(waiting, "That code is too old", "Run /swarm to get a new one.")
    } finally {
      if (this.waiting === waiting) this.waiting = undefined
    }
  }

  private async signedIn({ server, fingerprint, shown }: Waiting, { token, username }: { token: string; username: string }) {
    const account = { server, fingerprint, username, token, version: versionAt(server) }
    try {
      await save(account)
    } catch (error) {
      await signOut(account).catch(() => {})
      throw error
    }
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
      await this.tell("The swarm isn't available", reason)
    }
  }
}

const seenIn = ({ storage }: Context) => storage.store("machines", { initial: { ids: [] as string[] } })

/** OpenCode looks after its own prompt. */
const nowhere = () => {}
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

const isSignedOut = (error: unknown) => error instanceof Problem && error.status === 401

/** Names a question among those of all sessions. */
const keyOf = ({ id, sessionId }: Asking) => `${sessionId}/${id}`
