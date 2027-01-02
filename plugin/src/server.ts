// Requests to the swarm's server. They carry a token, so they only go to the exact
// address that the person entered, and never unencrypted to another computer. Answers are
// only ever shown, and are made safe for that as soon as they arrive.

import { setTimeout as sleep } from "node:timers/promises"

import { CannotCheck, canCheck, fetchFrom, Impostor, isUntrusted, lookAt, type Server } from "./certificate.ts"
import type { OfBot } from "./bots.ts"
import type { Changes } from "./changes.ts"
import type { Finished } from "./chatgpt.ts"
import type { Answer, Message, PromptFile } from "./conversation.ts"
import type { Tool } from "./mcp.ts"
import type { Branches, Checked, Repositories } from "./repositories.ts"
import type { SharedModel } from "./speaks.ts"
import { safe } from "./text.ts"
import type { SessionUsed } from "./used.ts"
import type { Read, Warning } from "./without-asking.ts"

/** What this plugin and its server say to each other, as a number that both send. `VERSION`
 * in `crates/server/src/web/devices.rs` is always the same, and says when to raise it. */
export const VERSION = 13
/** Older servers don't have what this needs: they don't know which machines are set up, and
 * would start every session in a new sandbox. */
const OLDEST_SERVER = 3
/** The first one that takes AI keys from devices. Everything else works with older ones too. */
const TAKES_KEYS = 4
/** The first one that takes the files of prompts. */
const TAKES_FILES = 5
/** The same for ChatGPT accounts. */
const HAS_CHATGPT = 6
/** The same for ports of sandboxes. */
export const HAS_PORTS = 7
/** The first one that names the address of a shared MCP server when it asks. */
export const HAS_ADDRESSES = 8
/** The first one with agents that work without asking. */
const HAS_WITHOUT_ASKING = 9
/** The first one where devices see Claude plans, add them and sign out of them. */
const HAS_CLAUDE = 9
/** The same for accounts at GitHub. */
export const HAS_GITHUB = 10
/** The first one with one list of everything that these accounts reach. It takes names of repositories only in the
 * body, because a proxy in front of the server may write addresses into its log. */
export const HAS_REPOSITORIES = 12
/** The first one that stops nothing which came after a stop that is sent again. */
export const REPEATS_STOPS = 13
/** Since then, a server only knows devices that were approved for what they can do now. */
const APPROVED_SINCE = 7
export const VERSION_HEADER = "swarm-device-version"
const FINGERPRINT_HEADER = "swarm-fingerprint"
const TOO_OLD = 426
const UNAPPROVED = 403

const PATIENCE = 10_000
/** The server asks the AI service first. */
const PATIENCE_FOR_MODELS = 40_000
/** The server may have to start the agent's daemon, and then compares every file. */
const PATIENCE_FOR_CHANGES = 120_000
/** The server asks it for several pages, and gives up earlier. */
const PATIENCE_FOR_GITHUB = 20_000
/** For a file, and how much of it a slow connection takes meanwhile. */
const PATIENCE_FOR_FILES = 40_000
const BYTES_IN_A_MILLISECOND = 50
/** The server answers after 20 seconds if there is nothing to do. */
const PATIENCE_FOR_ORDERS = 30_000
/** With pictures, also over a slow connection. */
const PATIENCE_FOR_RESULTS = 60_000
/** The agent's daemon asks OpenAI, which may take a while. */
const PATIENCE_FOR_SIGN_IN = 60_000
/** Far more than anything in a session. */
const LONGEST_LINE = 4_000_000
/** Leaves OpenCode time to draw and to read keys, however fast entries arrive. */
const PAUSE = 16

/** Where this device is signed in, and as whom. */
export type Access = Server & {
  token: string
  socket?: string
  /** Ends when there is reason to ask for something again instead of waiting for it. */
  renewed?: AbortSignal
}

export type Machine = {
  id: string
  name: string
  system: "linux" | "windows" | "macos"
  state: "online" | "draining" | "offline"
  /** How programs there connect. Missing until an administrator chose, and on older servers. */
  network?: "normal" | "proxy" | null
  /** Whether new sandboxes there run directly on that computer, without a container or virtual
   * machine. Older servers never have that. */
  direct?: boolean
  /** Why nothing new can run there, if so. */
  unavailable: string | null
  /** The person's own sandboxes there, which all their sessions share. Empty until they set
   * the machine up. */
  personal: { id: string; name?: string; direct?: boolean; unavailable: string | null; full?: Full | null }[]
  /** The same for all of the person's machines on one computer. Older servers don't say. */
  computer?: string
  /** Why no agent can work there, if so. Older servers don't say. */
  noAgents?: string | null
  /** Whether the server has a page for setting up all machines. Older ones don't. */
  setUpPage?: boolean
  /** Whether the person's new sessions there work without asking. Older servers don't have that. */
  startsWithoutAsking?: boolean
  /** Why they don't, although the person wants that for new sessions. */
  asksBecause?: string | null
}
/** Why its agent would wait for a place. Older servers don't say. */
type Full = { for: string }
/** One of the person's AI connections or models to choose from. */
export type Choice = {
  id: string
  name: string
  /** The only machines where it works. Missing if that is everywhere. */
  machines?: string[]
  /** Set if the person has to sign in first, on the page of that plan. */
  signInAt?: string
  /** Machines where it doesn't work before their host has an update. */
  outdated?: { machine: string; why: string }[]
  /** What the device chose that added it. Older servers have that as its `id`. */
  chosenId?: string
}
/** Whether signing in to it is for ChatGPT, and otherwise it is for Claude. Nothing else of that address counts. */
export const isChatgpt = ({ signInAt }: Choice) => Boolean(signInAt?.startsWith("/ai/chatgpt/"))
/** One of the person's own ChatGPT accounts, on one computer. It is there again for each other one. */
export type ChatgptPlan = {
  id: string
  name: string
  /** The person's machines where it works. */
  machines: { id: string; name: string }[]
  signedIn: boolean
  /** Whether there is any login, also one that can't be used. Older servers don't say. */
  login?: boolean
  signingOut: boolean
  /** Whether the person can get a link to sign in now. */
  canSignIn: boolean
  /** It can still be asked, and only that shows when the limit is over. */
  limited: boolean
  /** Whether they still have to say that it is the same one as on their other computers. Older servers don't ask. */
  unsure?: boolean
  /** Why it can't be used right now, and what to do. */
  problem: string | null
}
/** The same for one of their Claude plans. */
export type ClaudePlan = {
  id: string
  name: string
  /** The person's machines where it works. */
  machines: { id: string; name: string }[]
  signedIn: boolean
  /** Whether there is any login, also one that can't be used. */
  login: boolean
  /** Whether they still have to say that it is the same one as on their other computers. Older servers don't ask. */
  unsure?: boolean
  signingOut: boolean
  /** Whether the time for signing in still runs, also while something is in the way. */
  signingIn: boolean
  /** How much of Claude Code has arrived, in percent, while the person waits to sign in. */
  preparing: number | null
  /** Whether Claude Code waits for them to sign in, on the server's page. */
  canSignIn: boolean
  /** Why it can't be used right now, and what to do. */
  problem: string | null
  limitedUntil: string | null
}
export type Session = {
  id: string
  /** Empty until the agent chose one. */
  title: string
  machineId: string | null
  machineName: string
  sandboxId: string | null
  aiConnectionId: string | null
  model: string
  /** What to call it. Older servers only have the other one. */
  modelName?: string
  /** What the next prompt uses instead, if someone chose that. Older servers don't say. */
  next?: { aiConnectionId: string; connection: string; model: string; modelName?: string } | null
  /** How often someone chose. Older servers don't say, and only replace a connection that can't be used. */
  choices?: number
  /** What its sandbox clones before the agent starts. */
  repository: string | null
  branch: string | null
  state: "starting" | "cloning" | "notCloned" | "working" | "asking" | "idle"
  stopping: boolean
  /** What keeps the agent from working right now. */
  problem: string | null
  /** What the last prompt waits for. Older servers don't say. */
  waits?: { for: string } | null
  /** Why the agent stopped or can't work, unless the person stopped it, and how to go on. */
  stoppedBecause: string | null
  /** Who stopped it, in words for the person, if someone did. Nothing went wrong then. Older servers don't say. */
  stoppedNote?: string | null
  /** Whether something ended what the agent did or waited for, and the person may not know that. Otherwise,
   * `stoppedBecause` can be about one that was done, and just can't go on right now. Older servers don't say. */
  stoppedBySwarm?: boolean
  /** Whether the person can choose another AI connection to go on. Older servers don't say. */
  needsConnection?: boolean
  /** Whether that is because of a shared model that the person lost. Another one may do. */
  modelGone?: boolean
  /** Why it can never continue, if so. */
  endedBecause: string | null
  /** Its machine is, so nothing new arrives. */
  offline: boolean
  /** The agent may have done more than the server knows about. */
  behind: boolean
  /** Null if its sandbox doesn't sleep. Older servers say nothing about any of these. */
  sandboxState?: "falling-asleep" | "asleep" | "waking" | null
  /** The same in words, unless something else says more. */
  sandboxNote?: string | null
  /** What ended with its sandbox or its agent's daemon since the last prompt, in words. */
  endedPrograms?: string | null
  /** Which commands still run in the background, in words. Older servers don't say. */
  background?: string | null
  /** Whether its agents run everything by themselves, instead of asking first. Older servers never do. */
  withoutAsking?: boolean
  /** Why they ask, if the person didn't choose that. */
  asksBecause?: string | null
  /** Whether the person can choose the other. */
  mayWorkWithoutAsking?: boolean
  activeAt?: string
  /** Set if it belongs to a bot of the person. Then others read what they write there. */
  bot?: OfBot
}
/** The sessions of all bots of the person. */
export type OfBots = {
  /** Whether this device may use them. The person has to approve one from before again. */
  mayUse: boolean
  hasBots: boolean
  sessions: (Session & { bot: OfBot })[]
}
/**
 * Whether the local agent does something by itself. Without this, the server takes it for the person's, and
 * only a person continues an agent that a person stopped.
 */
export type Who = { byAgent?: true }
/** With the prompts and answers that haven't reached the agent yet. */
export type OpenSession = Session & {
  /** Older servers don't say. */
  used?: SessionUsed
  /** Older servers say nothing about files. */
  waiting: { id: string; text: string; message?: Message | null; files?: PromptFile[] }[]
  answered: { id: string; answer: Answer }[]
  /** What it means for this one to work without asking, in short. */
  withoutAskingMeans?: string
}
/** How the person wants their new sessions to work. */
export type NewSessions = {
  withoutAsking: boolean
  /** Whether this device may turn it on. The person has to approve one from before again. */
  mayTurnOn: boolean
}
/** What one agent of a plan does. Names stay after what they belong to is gone. */
export type PlanTask = {
  id: string
  title: string
  /** The first prompt of its session. */
  brief: string
  machineId: string | null
  machineName: string
  /** Missing if it gets a new one. */
  sandboxName: string | null
  /** Whether its sandbox has the person's Git connection right now. */
  git: boolean
  connectionName: string
  model: string
  /** For people, because the `model` of a shared model is only an ID. Older servers don't send it. */
  modelName?: string
  /** What the person chose instead, after that connection or its shared model was gone. */
  replacedBy: string | null
  replacedModel: string | null
  repository: string | null
  branch: string | null
  /** MCP servers on the person's devices. */
  tools: { device: string; name: string }[]
  state: "waiting" | "started" | "failed"
  /** Why it waits, failed or can't be approved. */
  problem: string
  /** Whether the person approved that it works without asking. Its session says how it works now. */
  withoutAsking?: boolean
  /** What they can choose about that while the plan waits for them. Older servers have nothing of this. */
  offer?: { usual: boolean; means: string; warnings: Warning[]; impossible: string | null }
  /** Missing until it started, and after the person deleted it. */
  session: Session | null
}
/** Work for several agents that the person approves as a whole. The server calls it a delegation. */
export type Plan = {
  id: string
  /** The local chat that proposed it, and what its computer called itself. */
  chat: string
  device: string
  /** The one that runs or ran, or the newest. */
  version: number
  hours: number
  messages: number
  messagesSent: number
  approvedAt: string | null
  endsAt: string | null
  endedAt: string | null
  endedBecause: "refused" | "expired" | "owner" | "agent" | "time" | "restored" | null
  tasks: PlanTask[]
}
export type NewPlan = {
  /** Chosen here, so that sending it again proposes nothing else. */
  id: string
  /** The plan that this changes, unless it is a new one. */
  delegationId?: string
  chat: string
  hours?: number
  messages?: number
  tasks: {
    title: string
    brief: string
    machineId: string
    /** Without one, it gets a new sandbox. */
    sandboxId?: string
    aiConnectionId: string
    model: string
    repository?: string
    branch?: string
    /** The shared MCP servers that it may use. */
    tools?: Pick<SharedAt, "device" | "server">[]
  }[]
}
/** An MCP server that one of the person's devices shares. */
export type SharedAt = {
  device: string
  deviceName: string
  server: string
  name: string
  /** OpenCode isn't open there, so it doesn't work now. */
  away: boolean
}
/** Something that an agent waits for the person to answer. */
export type Asking = { id: string; sessionId: string; title: string; machineName: string }
/** An agent that has worked for hours without its owner. `toldAt` is another one each time that they hear of it. */
export type GoesOn = { sessionId: string; title: string; machineName: string; hours: number; toldAt: string; bot?: OfBot }
export type NewSession = {
  machineId: string
  /** The personal sandbox to work in. */
  sandboxId: string
  /** Has it ask first, whatever the person wants for new sessions. Without this, it begins as they want it. */
  withoutAsking?: false
  aiConnectionId: string
  model: string
  text: string
  /** Chosen here, so that sending it again starts nothing else. */
  promptId: string
  /** The IDs of those that the server got already. */
  files?: string[]
  repository?: string
  branch?: string
  /** Which of the person's accounts at GitHub it works with, if they had to choose. */
  gitAccountId?: string
  /** The session's ID here, if this OpenCode serves a phone. */
  appSession?: string
}
/** An AI key that the person copies from OpenCode. */
export type NewConnection = {
  /** Chosen here, so that sending it again adds nothing else. The connection gets another one. */
  id: string
  name: string
  provider: string
  key: string
}
export type NewFile = { id: string; name: string; contents: Uint8Array<ArrayBuffer> }
export type Started = { code: string; secret: string; expiresInSeconds: number; askEverySeconds: number }
export type Progress =
  | { state: "waiting" | "refused" | "gone" | "renewed" }
  | { state: "approved"; token: string; username: string }

/** Something to tell the person, in words they can act on. */
export class Problem extends Error {
  /** What the server answered, or 0 if it didn't. */
  readonly status: number
  /** Whether the swarm's server said that, and not something in front of it. */
  readonly isOfServer: boolean
  constructor(message: string, status = 0, isOfServer = false) {
    super(message)
    this.status = status
    this.isOfServer = isOfServer
  }
  /** Whether the same request may work later. */
  get passes() {
    return this.status === 0 || this.status >= 500
  }
  /** Whether the person has to approve this device again before it can do this. */
  get needsApproval() {
    return this.status === UNAPPROVED
  }
  /** Whether the plugin or the server needs an update first. */
  get needsUpdate() {
    return this.status === TOO_OLD
  }
}

/** Usually only for a moment, but the server may also be gone for good. */
export class Unreachable extends Problem {}

/** The server made its certificate itself, so the person has to say whether it is theirs. */
export class Unknown extends Problem {
  readonly fingerprint: string
  constructor(server: string, fingerprint: string) {
    super(`This computer doesn't know the certificate of ${server}. Run /swarm-sign-out, then /swarm to compare it.`)
    this.fingerprint = fingerprint
  }
}

export const isFingerprint = (text: unknown) => typeof text === "string" && /^[0-9a-f]{64}$/.test(text)

/** Servers on this computer that used plain HTTP before, and where they are now. */
const moved = new Map<string, Server>()

/** Where a server is now, and how to recognize it. */
export const whereIs = (to: Server): Server => moved.get(to.server) ?? to

/** Reads the address that a person typed. */
export function parseAddress(text: string): string {
  const typed = text.trim()
  const complete = typed.includes("://") ? typed : `${isThisComputer(`http://${typed}`) ? "http" : "https"}://${typed}`
  if (!URL.canParse(complete)) throw new Problem("That isn't an address. Enter one like https://swarm.example.")
  const url = new URL(complete)
  if (url.protocol !== "https:" && !(url.protocol === "http:" && isThisComputer(complete)))
    throw new Problem("Use an address that starts with https://, unless the server is on this computer.")
  if (url.username || url.password || url.pathname !== "/" || url.search || url.hash)
    throw new Problem("Leave out everything after the server's name and port.")
  return url.origin
}

export function isThisComputer(address: string) {
  if (!URL.canParse(address)) return false
  const { hostname } = new URL(address)
  return hostname === "localhost" || hostname === "[::1]" || /^127\.\d+\.\d+\.\d+$/.test(hostname)
}

/** With the token of a device that is signed in, the person approves that one again, and it keeps the token. */
export const start = (to: Server & { token?: string }, name: string) => ask<Started>(to, "POST", "/start", { body: { name } })
export const progress = (to: Server, secret: string) => ask<Progress>(to, "POST", "/token", { body: { secret } })
export const signOut = (access: Access) => ask<void>(access, "POST", "/sign-out", { anyVersion: true })

export const machines = (access: Access, signal?: AbortSignal) =>
  ask<Machine[]>(access, "GET", "/machines", { signal })
export const aiConnections = (access: Access) => ask<Choice[]>(access, "GET", "/ai-connections")
/** Also those that need a sign-in, once more for the machines where they do. Older servers leave them out. */
export const connectionChoices = (access: Access) =>
  ask<Choice[]>(access, "GET", "/ai-connections?withSignIns=true&withChatgptSignIns=true")
/** The same, from a server that also takes new ones. A key must never go to one that doesn't. */
export const connectionsToExtend = (access: Access) =>
  ask<Choice[]>(access, "GET", "/ai-connections", { oldest: TAKES_KEYS })
/** Returns the ID to use it by. */
export const addConnection = async (access: Access, body: NewConnection) => {
  const added = await ask<{ id: string } | undefined>(access, "POST", "/ai-connections", { body, oldest: TAKES_KEYS })
  // Older servers keep the one that was chosen, and don't answer with any.
  return added?.id ?? body.id
}
/** The same for one that may have arrived. */
export const addedConnection = async (access: Access, chosen: string) =>
  (await aiConnections(access)).find(({ id, chosenId = id }) => chosenId === chosen)?.id
export const models = (access: Access, connection: string) =>
  ask<Choice[]>(access, "GET", `/ai-connections/${encodeURIComponent(connection)}/models`, {
    patience: PATIENCE_FOR_MODELS,
  })

export const sharedModels = (access: Access, signal: AbortSignal) =>
  ask<SharedModel[]>(access, "GET", "/shared-models", { signal })
/** Passes a request on as it is. The answer has the form that `frame.ts` reads. */
export async function askModel(access: Access, path: string, file: Uint8Array<ArrayBuffer>, headers: Record<string, string>, signal: AbortSignal) {
  const response = await send(access, "POST", `/shared-models${path}`, { file, headers, signal, endless: true })
  if (!response.ok) throw refusal(response, await read(access, response))
  return response
}

export const chatgptPlans = (access: Access) => ask<ChatgptPlan[]>(access, "GET", "/chatgpt-plans?byComputer=true", { oldest: HAS_CHATGPT })
/** Gets the agent's daemon ready for signing in to another account there. */
export const addChatgpt = (access: Access, machineId: string, name: string) =>
  ask<{ id: string }>(access, "POST", "/chatgpt-plans", { body: { machineId, name } })
/** The same for one that they have already, maybe only on another computer. */
export const startChatgpt = (access: Access, id: string, machineId: string) =>
  ask<void>(access, "POST", `${account(id)}/start`, { body: { machineId } })
/** The link to OpenAI's page. Check it before anything opens it. */
export const linkToChatgpt = (access: Access, id: string, machineId: string, port?: number) =>
  ask<{ address: string }>(access, "POST", `${account(id)}/link${on(machineId)}`, { body: { port }, patience: PATIENCE_FOR_SIGN_IN })
/** Takes the address that OpenAI's page led to. */
export const finishChatgpt = (access: Access, id: string, machineId: string, address: string) =>
  ask<Finished>(access, "POST", `${account(id)}/finish${on(machineId)}`, { body: { address }, patience: PATIENCE_FOR_SIGN_IN })
/** Only on that computer. It goes with its last login. */
export const removeChatgpt = (access: Access, id: string, machineId: string) => ask<void>(access, "DELETE", account(id) + on(machineId))
/** The same if they only change their mind. The server keeps it if somebody signed in there since. */
export const forgetChatgpt = (access: Access, id: string, machineId: string) =>
  ask<void>(access, "DELETE", `${account(id)}${on(machineId)}&ifUnused=true`)
/** They say that it is the same account as on their other computers. */
export const sameChatgpt = (access: Access, id: string, machineId: string) => ask<void>(access, "POST", `${account(id)}/same${on(machineId)}`)
/** Makes an account of its own out of the login there, with everything that uses it. */
export const separateChatgpt = (access: Access, id: string, machineId: string, name: string) =>
  ask<{ id: string }>(access, "POST", `${account(id)}/own${on(machineId)}`, { body: { name } })
const account = (id: string) => `/chatgpt-plans/${encodeURIComponent(id)}`
/** Which login of a plan is meant: the one on the computer of this machine. */
const on = (machineId: string) => `?${new URLSearchParams({ machineId })}`

export const claudePlans = (access: Access) => ask<ClaudePlan[]>(access, "GET", "/claude-plans?byComputer=true", { oldest: HAS_CLAUDE })
/** Gets Claude Code ready there. The person signs in on the page of that plan, never here. */
export const addClaude = (access: Access, machineId: string, name: string) =>
  ask<{ id: string }>(access, "POST", "/claude-plans", { body: { machineId, name } })
/** The same for one that the person has already. */
export const startClaude = (access: Access, id: string, machineId: string) =>
  ask<void>(access, "POST", `/claude-plans/${encodeURIComponent(id)}/start`, { body: { machineId } })
export const removeClaude = (access: Access, id: string, machineId: string) =>
  ask<void>(access, "DELETE", `/claude-plans/${encodeURIComponent(id)}${on(machineId)}`)
/** The same if they only change their mind. The server keeps it if somebody signed in there since. */
export const forgetClaude = (access: Access, id: string, machineId: string) =>
  ask<void>(access, "DELETE", `/claude-plans/${encodeURIComponent(id)}${on(machineId)}&ifUnused=true`)

/** An account of the person at GitHub. Only the web page says which sandboxes may use it. */
export type GitAccount = {
  id: string
  /** Older ones have an app of their own at GitHub, and only reach what the person chose there. */
  kind: "app" | "gh"
  account: string | null
  signedIn: boolean
  /** Whether the person said that it is theirs. */
  confirmed: boolean
  /** Whether it counts if nothing says which. */
  usual: boolean
}
/** How far the person is with connecting one, or nothing. */
export type GitConnecting =
  | { state: "waiting"; code: string; until: string }
  | { state: "connected"; id: string; account: string; confirmed: boolean }
  | { state: "failed"; reason: string }
  | null
export const gitAccounts = (access: Access) => ask<GitAccount[]>(access, "GET", "/git-connections", { oldest: HAS_GITHUB })
/** Gets a code, or the one that the person has already. */
export const connectGit = (access: Access) =>
  ask<GitConnecting>(access, "POST", "/git-connections/new", { body: {}, patience: PATIENCE_FOR_SIGN_IN })
export const gitConnecting = (access: Access) => ask<GitConnecting>(access, "GET", "/git-connections/new")
export const stopConnectingGit = (access: Access) => ask<void>(access, "DELETE", "/git-connections/new")
export const confirmGit = (access: Access, id: string, personal: boolean) =>
  ask<{ ended: boolean }>(access, "POST", `${gitAccount(id)}/yes`, { body: { personal } })
export const disconnectGit = (access: Access, id: string) =>
  ask<{ ended: boolean }>(access, "DELETE", gitAccount(id), { patience: PATIENCE_FOR_SIGN_IN })
/** Which accounts fit a repository, and what is in the way there. Several without a chosen one means that the person has
 * to choose. */
export const checkStart = (access: Access, body: { repository: string; sandbox: string; machine: string }) =>
  ask<Checked>(access, "POST", "/git-connections/for", { body, oldest: HAS_REPOSITORIES, patience: PATIENCE_FOR_GITHUB })
/** Everything that a session in this sandbox could start from. */
export const repositories = (access: Access, sandbox: string) =>
  ask<Repositories>(access, "GET", `/git-connections/repositories?${new URLSearchParams({ sandbox })}`, {
    oldest: HAS_REPOSITORIES,
    patience: PATIENCE_FOR_GITHUB,
  })
export const branches = (access: Access, repository: string) =>
  ask<Branches>(access, "POST", "/git-connections/branches", { body: { repository }, oldest: HAS_REPOSITORIES, patience: PATIENCE_FOR_GITHUB })
const gitAccount = (id: string) => `/git-connections/${encodeURIComponent(id)}`

export const sessions = (access: Access) => ask<Session[]>(access, "GET", "/sessions")
/** Older servers have no bots, or don't let devices use their sessions. */
export const sessionsOfBots = (access: Access) =>
  ask<OfBots>(access, "GET", "/bots/sessions").catch((error): OfBots => {
    if (error instanceof Problem && error.status === 404) return { mayUse: true, hasBots: false, sessions: [] }
    throw error
  })
/** Which version of the swarm the server is. Older ones don't say. */
export const swarmVersion = async (access: Access) =>
  (await ask<{ version?: string }>(access, "GET", "/version", { anyVersion: true }).catch(() => undefined))?.version

/** Where people open the swarm in a browser, for the OpenCode of phones. It only has a socket. */
export const inBrowser = async (access: Access) => (await ask<{ address: string }>(access, "GET", "/address")).address

export const session = (access: Access, id: string) => ask<OpenSession>(access, "GET", at(id))
export const create = (access: Access, body: NewSession) => ask<{ id: string }>(access, "POST", "/sessions", { body })
/** The server takes each ID only once, however often it arrives. */
export const prompt = (access: Access, session: string, id: string, text: string, files: string[], who: Who = {}) =>
  ask<void>(access, "POST", `${at(session)}/prompts`, { body: { id, text, ...(files.length ? { files } : {}), ...who } })
/** Sends a file before the prompt that names it. Sending it again replaces it. */
export const sendFile = (access: Access, file: NewFile, signal: AbortSignal) =>
  ask<void>(access, "PUT", `/prompt-files/${file.id}?${new URLSearchParams({ name: file.name })}`, {
    file: file.contents,
    signal,
    patience: PATIENCE_FOR_FILES + Math.ceil(file.contents.length / BYTES_IN_A_MILLISECOND),
  })
/** The session that has the prompt with this ID, if it arrived. */
export const arrived = (access: Access, prompt: string) => whereabouts(access, prompt).then((found) => found?.sessionId)
/** The entry that a prompt has there. Servers from before migration 0054 don't say. */
export const entryOf = (access: Access, prompt: string) =>
  whereabouts(access, prompt).then((found) => found?.entryId ?? undefined)

const whereabouts = (access: Access, prompt: string) =>
  ask<{ sessionId: string; entryId?: string | null } | undefined>(access, "GET", `/prompts/${encodeURIComponent(prompt)}`).catch(
    (error) => {
      if (error instanceof Problem && error.status === 404) return undefined
      throw error
    },
  )

/** The model as people know it. */
export const modelNameOf = ({ model, modelName }: { model: string; modelName?: string }) => modelName ?? model

/** The AI connection and the model for the next prompt, unless the connection is gone. */
export function modelOf({ aiConnectionId, model, next }: Session) {
  const id = next?.aiConnectionId ?? aiConnectionId
  return id ? `${id}/${next?.model ?? model}` : undefined
}

/** Has the next prompt use another model. `seen` is `choices` of the session that the person saw. */
export const choose = (access: Access, id: string, aiConnectionId: string, model: string, seen: number | undefined) =>
  ask<void>(access, "POST", `${at(id)}/ai-connection`, { body: { aiConnectionId, model, choices: seen } })

export const questions = (access: Access, signal?: AbortSignal) =>
  ask<Asking[]>(access, "GET", "/questions", { signal })
/** Older servers don't know this. */
/** Also those of the person's bots, if this device may use them. */
export const longWork = (access: Access, signal?: AbortSignal) => ask<GoesOn[]>(access, "GET", "/long-work?bots=true", { signal })
export const answer = (access: Access, id: string, question: string, answer: Answer, reason: string) =>
  ask<void>(access, "POST", `${at(id)}/questions/${encodeURIComponent(question)}`, { body: { answer, reason } })
/** What became of a stop: which commands in the background end with the agent, in words, or whether it came too `late`,
 * because someone went on since. Older servers don't say. */
export type Stopped = { ends?: string | null; late?: boolean }
/** `ifNothingAfter` is only for one that may have got lost: what the session had here, and the prompts that it sent before. */
export const stop = (
  access: Access,
  id: string,
  how?: Who & { lastPrompt?: string | undefined; ifNothingAfter?: { seen: number; prompts: string[] } },
) => ask<Stopped | undefined>(access, "POST", `${at(id)}/stop`, { body: how })
/** Stops the session that a prompt begins, whether that arrived or is still on its way. Older servers can't. */
export const stopFirst = (access: Access, prompt: string) =>
  ask<Stopped | undefined>(access, "POST", `/prompts/${encodeURIComponent(prompt)}/stop`)
/** Has an agent work without asking, or ask first again. Only for the person: no tool of an agent may use this. What
 * comes back is what they have to read first, and then nothing has changed. */
export const changeHow = (access: Access, id: string, body: { withoutAsking: boolean; read: Read[] }) =>
  ask<{ unread: Warning[] }>(access, "POST", `${at(id)}/without-asking`, { body, oldest: HAS_WITHOUT_ASKING })
export const newSessions = (access: Access) => ask<NewSessions>(access, "GET", "/new-sessions", { oldest: HAS_WITHOUT_ASKING })
export const changeNewSessions = (access: Access, body: { withoutAsking: boolean; read: Read[] }) =>
  ask<{ unread: Warning[] }>(access, "POST", "/new-sessions", { body, oldest: HAS_WITHOUT_ASKING })
/** Tries to clone its repository again. */
export const clone = (access: Access, id: string) => ask<void>(access, "POST", `${at(id)}/clone`)
export const changes = (access: Access, id: string) =>
  ask<Changes>(access, "POST", `${at(id)}/changes`, { patience: PATIENCE_FOR_CHANGES })

/** An MCP server of this device, as agents and the server see it. Has nothing of its settings. */
export type SharedServer = {
  id: string
  name: string
  /** Where it is, if not on this device. Only with a server that has `HAS_ADDRESSES`. */
  address?: string
  tools: Tool[]
}
/** Something that an agent wants to do with one. */
export type Order = {
  id: string
  session: string
  server: string
  tool: string
  input: Record<string, unknown>
  /** What the person answered to allow this. */
  question: string
  /** Whether they answered on this device. */
  onDevice: boolean
}
export type Orders = { calls: Order[]; cancel: string[] }
export type Part = { type: "text"; text: string } | { type: "image"; mime: string; data: string }
export type Returned = { failed: boolean; content: Part[] }

/** Says what this device shares from now on. `window` is this OpenCode, because only one shares. */
export const share = (access: Access, window: string, servers: SharedServer[]) =>
  ask<void>(access, "POST", "/sharing", { body: { window, servers } })
/** Waits for something to do. `running` are the calls whose results the server doesn't have. */
export const orders = (access: Access, window: string, running: string[], signal: AbortSignal) =>
  ask<Orders>(access, "POST", "/sharing/next", { body: { window, running }, signal, patience: PATIENCE_FOR_ORDERS, exact: true })
export const giveBack = (access: Access, call: string, body: Returned, signal: AbortSignal) =>
  ask<void>(access, "POST", `/sharing/results/${encodeURIComponent(call)}`, { body, signal, patience: PATIENCE_FOR_RESULTS })
export const stopSharing = (access: Access, window: string) =>
  ask<void>(access, "POST", "/sharing/leave", { body: { window } })
/** What all devices of the person share. Older servers don't know the address. */
export const sharedTools = (access: Access) => ask<SharedAt[]>(access, "GET", "/shared-tools")

/** Starts nothing. The person has to approve it first. */
export const proposePlan = (access: Access, body: NewPlan) =>
  ask<{ id: string; version: number }>(access, "POST", "/delegations", { body })
export const plan = (access: Access, id: string) => ask<Plan>(access, "GET", planAt(id))
export const plans = (access: Access) => ask<Plan[]>(access, "GET", "/delegations")
/** Which agents of a plan work without asking, and what the person read there about that. Without it, all ask. */
export type Chosen = { withoutAsking?: string[]; read?: Read[] }
/** Only for the person, who has read exactly this version. The server takes no other. */
export const approvePlan = (access: Access, id: string, body: Pick<Plan, "version" | "hours" | "messages"> & Chosen) =>
  ask<void>(access, "POST", `${planAt(id)}/approve`, { body })
/** Stops all of its agents, or takes it back if nobody approved it yet. */
export const endPlan = (access: Access, id: string, who?: Who) => ask<void>(access, "POST", `${planAt(id)}/end`, { body: who })
/** What servers from before plans can't say themselves. */
export const NO_PLANS = "The swarm's server doesn't have plans for several agents yet. Its administrator has to update it first."
const planAt = (id: string) => `/delegations/${encodeURIComponent(id)}`

/** Everything in a session after an entry, and then whatever happens. */
export async function entries(access: Access, id: string, after: number, signal: AbortSignal) {
  const response = await send(access, "GET", `${at(id)}/entries?after=${after}`, { signal })
  if (!response.ok) throw refusal(response, await read(access, response))
  checkVersion(access, response)
  return lines(response)
}

const at = (id: string) => `/sessions/${encodeURIComponent(id)}`

type To = Server & { token?: string; socket?: string; renewed?: AbortSignal | undefined }
type Options = {
  body?: object
  file?: Uint8Array<ArrayBuffer>
  signal?: AbortSignal | undefined
  headers?: Record<string, string>
  /** For an answer in which nothing may come for minutes. */
  endless?: true
}
/** `exact` is for what a program uses and nobody sees. */
type Asked = Options & { patience?: number; anyVersion?: true; oldest?: number; exact?: true }

/** The link ended this request, which only reads something, so that it is sent again. */
export class Renewed extends Error {}

/** Asks the server for something that devices can use. */
export async function ask<T>(to: To, method: string, path: string, options: Asked = {}): Promise<T> {
  try {
    return await askOnce(to, method, path, options)
  } catch (error) {
    if (method === "GET" && to.renewed?.aborted && !options.signal?.aborted) throw new Renewed()
    throw error
  }
}

async function askOnce<T>(to: To, method: string, path: string, options: Asked) {
  const tooLong = AbortSignal.timeout(options.patience ?? PATIENCE)
  const signal = options.signal ? AbortSignal.any([options.signal, tooLong]) : tooLong
  const response = await send(to, method, path, { ...options, signal })
  // A proxy in front of it says nothing about that, such as while the server restarts.
  if (response.ok || response.headers.has(VERSION_HEADER)) versions.set(to.server, versionOf(response))
  if (options.file && [404, 405].includes(response.status) && versionOf(response) < TAKES_FILES)
    throw new Problem(`${to.server} doesn't take files yet. Ask its administrator to update it, or remove the files.`, TOO_OLD)
  const answer = await read(to, response, options.exact && response.ok)
  // An older one doesn't know the address at all, or not this way.
  if (options.oldest && [404, 405].includes(response.status)) checkVersion(to, response, options.oldest)
  if (!response.ok) throw refusal(response, answer)
  if (!options.anyVersion) checkVersion(to, response, options.oldest)
  return answer as T
}

/** The server refuses plugins that are too old for it. This is the other way around. */
function checkVersion({ server }: To, response: Response, oldest = OLDEST_SERVER) {
  if (versionOf(response) >= oldest) return
  const reason = "is too old for the swarm's plugin in this OpenCode. Ask its administrator to update the server."
  throw new Problem(`${server} ${reason}`, TOO_OLD)
}

/** The version that each server had in its last answer. */
const versions = new Map<string, number>()
export const versionAt = (server: string) => versions.get(server)

/** Whether a device was signed out because its server was updated, and lets devices do more. */
export const needsApproval = (server: string, approvedAt = 1) =>
  approvedAt < APPROVED_SINCE && (versionAt(server) ?? 1) >= APPROVED_SINCE

/** Servers from before the first number don't send one. */
const versionOf = ({ headers }: Response) => Number(headers.get(VERSION_HEADER) ?? 1)

async function send(to: To, method: string, path: string, options: Options): Promise<Response> {
  const { body, file, signal, endless } = options
  const { token, socket, renewed } = to
  const { server, fingerprint } = whereIs(to)
  const headers: Record<string, string> = { ...options.headers, [VERSION_HEADER]: String(VERSION) }
  if (token) headers.authorization = `Bearer ${token}`
  if (body) headers["content-type"] = "application/json"
  // Only for reading. Anything else may have arrived already.
  const ends = [signal, method === "GET" ? renewed : undefined].filter((one) => one !== undefined)
  const init: RequestInit = {
    method,
    headers,
    body: file ?? (body && JSON.stringify(body)),
    // Following one could send the token somewhere else.
    redirect: "manual",
    // An older connection may lead nowhere since the computer changed its network, and nobody hears
    // of that. Reading can start over soon, but anything else would wait for its time limit first.
    keepalive: method === "GET",
    signal: AbortSignal.any(ends),
    // Bun gives up after some minutes otherwise.
    ...(endless && { timeout: false }),
  }
  const place = `/api/device${path}`
  // Only Bun's `fetch` knows sockets.
  const asked = socket ? fetch(server + place, { ...init, unix: socket } as RequestInit) : fetchFrom({ server, fingerprint }, place, init)
  const response = await asked.catch(async (error) => {
    if (error instanceof Impostor) throw new Problem(`${server} ${IMPOSTOR}`)
    if (error instanceof CannotCheck) throw new Problem(`${server} ${CANNOT_CHECK}`)
    if (!fingerprint && server.startsWith("https:") && isUntrusted(error)) {
      const shown = await lookAt(server, init.signal!).catch(() => undefined)
      if (shown?.selfMade && !canCheck()) throw new Problem(`${server} ${CANNOT_CHECK}`)
      if (shown?.selfMade) throw new Unknown(server, shown.fingerprint)
      if (shown) throw new Problem(`The certificate of ${server} is too old, for another name, or from someone this computer doesn't know.`)
    }
    throw unreachable(server)
  })
  if (response.status < 300 || response.status >= 400) return response
  const known = response.headers.get(FINGERPRINT_HEADER)
  // Only this computer can answer a plain address, and the server did nothing else with this.
  if (!server.startsWith("http:") || !known || !isFingerprint(known)) throw unreachable(server)
  const { hostname, port } = new URL(server)
  moved.set(server, { server: `https://${hostname}:${port || 80}`, fingerprint: known })
  return send(to, method, path, options)
}

const IMPOSTOR =
  "isn't the server that you signed in to, because its certificate has another key. Nothing was sent to it. You may " +
  "be in another network, or someone pretends to be your server. If its administrator changed the certificate, run " +
  "/swarm-sign-out, then /swarm."

const CANNOT_CHECK =
  "made its certificate itself, and this version of OpenCode can't check that safely. Nothing was sent to it. Use the " +
  "usual version of OpenCode, or ask the server's administrator for a certificate that computers trust."

async function read({ server }: To, response: Response, exact = false): Promise<unknown> {
  try {
    if (response.status === 204) return
    const answer = JSON.parse(await response.text())
    return exact ? answer : safe(answer)
  } catch (error) {
    if (error instanceof SyntaxError) throw new Problem(`${server} doesn't answer like a swarm server. Check the address.`)
    throw unreachable(server)
  }
}

const unreachable = (server: string) => new Unreachable(`Can't reach ${server}. Your local work isn't affected.`)

function refusal(response: Response, answer: unknown) {
  const reason = (answer as { error?: unknown } | null | undefined)?.error
  const text = typeof reason === "string" ? reason : "The server gave an unexpected answer."
  return new Problem(text, response.status, response.headers.has(VERSION_HEADER))
}

/** Reads lines of JSON as they arrive, some at a time. */
async function* lines(response: Response): AsyncGenerator<unknown[]> {
  const reader = response.body?.getReader()
  if (!reader) return
  const decoder = new TextDecoder()
  let rest = ""
  for (;;) {
    const { done, value } = await reader.read()
    if (done) return
    const whole = (rest + decoder.decode(value, { stream: true })).split("\n")
    rest = whole.pop() ?? ""
    if (rest.length > LONGEST_LINE) {
      await reader.cancel()
      throw new Problem("The server gave an unexpected answer.")
    }
    if (whole.length) yield whole.map((line) => safe(JSON.parse(line)))
    await sleep(PAUSE)
  }
}
