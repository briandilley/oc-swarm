import { notifications } from "@mantine/notifications"
import { QueryClient, useMutation, useQuery } from "@tanstack/react-query"

import type { OfBot } from "../../plugin/src/bots"
import type { Answer, Message, PromptFile } from "../../plugin/src/conversation"
import type { SessionUsed, Used } from "../../plugin/src/used"
import type { Warning } from "../../plugin/src/without-asking"

export type { Answer }
export type { ChangedFile, Changes } from "../../plugin/src/changes"

export type System = "linux" | "windows" | "macos"

export const SYSTEMS: { value: System; label: string }[] = [
  { value: "linux", label: "Linux" },
  { value: "windows", label: "Windows" },
  { value: "macos", label: "macOS" },
]

export const systemLabel = (system: System) => SYSTEMS.find((one) => one.value === system)?.label ?? system


export type Status = {
  setUp: boolean
  /** What to recognize the server by. Missing if browsers know its certificate. */
  fingerprint: string | null
  /** The only address where passkeys work, if there is one. */
  passkeysAt: string | null
  /** Where people can also sign in, and the only address here from where that works. */
  signInProvider: { name: string; at: string } | null
  /** Whether people can add phones. Missing without the container for them. */
  phones?: true
  /** Only administrators can sign in, because the server was restored from a backup. */
  closed: boolean
  /** Only administrators hear when that backup was made. */
  backupMadeAt: string | null
  /** Which version of the swarm the server is. Missing until someone is signed in. */
  version?: string
  /** `bots` says whether they may have some, or have one. */
  user: { username: string; administrator: boolean; mayAddModels: boolean; bots: boolean } | null
}
/** `computer` is the same for all of the person's machines on one host. `direct` says whether new sandboxes there run
 * directly on the host. */
export type Machine = { id: string; name: string; computer: string; system: System; state: "online" | "draining" | "offline"; unavailable: string | null; full: Full | null; noAgents: string | null; room: number | null; share: OwnShare; personal: Personal[]; direct: boolean; mayWorkWithoutAsking: boolean } & {
  /** What working without asking means there, in short. */
  withoutAskingMeans: string
  /** Whether the person's new sessions there work like that, unless they choose something else. */
  startsWithoutAsking: boolean
  /** Why they don't, although the person wants that for new sessions. */
  asksBecause: string | null
} & NetworkSettings
/** Where all of the person's sessions on a machine work, once they set it up. */
export type Personal = { id: string; name: string; direct: boolean; unavailable: string | null; full: Full | null }
/** What the person may have on a machine, and has. */
export type OwnShare = Share & { exception: boolean; takenSandboxes: number; takenRunning: number; botSandboxes: number }
/** How many sandboxes someone may have on a machine, and run at once. */
export type Share = { sandboxes: number; running: number }
/** Why a sandbox can't run now. A session waits for a place, which may be the person's own. */
export type Full = { for: WaitsFor; reason: string }
export type WaitsFor = "share" | "room" | "draining" | "agents"
/** A session that can't go on without its sandbox. */
export type Affected = {
  id: string
  title: string
  /** What only exists in its folder. Missing if nobody can tell. */
  unsaved: { files: number; commits: number; stashes: number } | null
}
export type Sandbox = {
  id: string
  machineId: string
  name: string
  /** Whether the person's sessions on the machine work in it together. */
  personal: boolean
  createdAt: string
  state: "starting" | "running" | "stopping" | "stopped" | "falling-asleep" | "asleep" | "waking" | "deleting" | "failed"
  problem: string
  /** Why the swarm stopped it, if its owner didn't. */
  stoppedBecause: string | null
  /** Whether it runs directly on its host, without a container or virtual machine. Then it has no image. */
  direct: boolean
  image: string
  cpuMillis: number
  memoryMb: number
  usage: { cpuMillis: number; memoryBytes: number; diskBytes: number | null } | null
  /** What it has, as its host said last. Missing while it doesn't run. */
  network: NetworkKind | null
  /** What it gets the next time it starts. */
  machineNetwork: NetworkKind | null
  /** Whether programs in it run as root, as its host said last. Null until it did. */
  root: boolean | null
  /** Why not, although agents should be root there. */
  rootProblem: string
  /** That would be different after a reset. */
  resetChangesRoot: boolean
  /** Its machine's script had failed when it was made, so it has the tools from before. */
  earlierSetup: boolean
  /** What ran in it before it fell asleep, in words. */
  endedPrograms: string | null
  /** Why it sleeps, if that isn't only because nobody used it. */
  sleptBecause: string | null
  /** When it goes to sleep without use, and until when its owner keeps it running anyway. Null if it only sleeps when
   * another session of theirs needs its place. */
  sleeps: (SleepTimes & { awakeUntil: string | null }) | null
  /** The same for that kind, and null for the other. */
  makesRoom: (Omit<SleepTimes, "idleMinutes"> & { awakeUntil: string | null }) | null
  /** Where commands start, and sessions work or have their folders. */
  workspace: string
  /** Connections that weren't allowed, the latest first. */
  refused: { destination: string; reason: string; count: number; lastAt: string }[]
}
/** What all sandboxes on a machine use together. Missing while its host is offline. */
export type MachineUsage = {
  sandboxes: number
  running: number
  cpuMillis: number
  memoryBytes: number
  diskBytes: number
}
/** What sandboxes may take together. Nothing means no limit. */
export type Limits = {
  maxRunning: number | null
  maxCpuMillis: number | null
  maxMemoryMb: number | null
  maxStorageMb: number | null
}
/** What the agent daemon of each person on a host may use. */
export type AgentSize = { agentCpuMillis: number; agentMemoryMb: number }
/** How a machine is shared. */
export type MachineShares = {
  /** Nothing means no limit. */
  maxSandboxes: number | null
  personSandboxes: number
  personRunning: number
  /** How many agents may work at once in one sandbox. Nothing means no limit. */
  sandboxAgents: number | null
}
/** What someone has of a machine, for administrators. */
export type PersonOn = OwnShare & { id: string; username: string; access: boolean }
/** What sandboxes take now. Running ones count with everything they may use. */
export type Taken = {
  sandboxes: number
  running: number
  cpuMillis: number
  memoryMb: number
  /** Missing while the host is offline. */
  storageBytes: number | null
}
export type NetworkKind = "normal" | "proxy"
/** How sandboxes connect. The rest only counts with the proxy, and the list only without the
 * public internet. */
export type NetworkSettings = {
  /** Nothing can run until an administrator has chosen. */
  network: NetworkKind | null
  publicInternet: boolean
  destinations: string[]
}
/** A way of making sandboxes that a host has. */
/** What makes sandboxes in accounts directly on a host, without a container or virtual machine. */
export const DIRECT = "accounts"
export type Backend = {
  name: string
  label: string
  systems: System[]
  problem: string
  /** Only for `DIRECT` on a Mac: why agents can't run like that, or empty if they can. `problem` is only about sandboxes. */
  agentsProblem?: string | null
  /** What the host can't prevent, although it can be used. */
  warning: string
  images: string[]
  /** Whether it makes containers. All others are virtual machines, apart from `DIRECT`. */
  containers: boolean
  leastMemoryMb: number
  /** Which its sandboxes can have right now. */
  networks: NetworkKind[]
  /** Why they can't have the normal one, and what to do about that. */
  normalNetworkProblem: string
  /** What the normal one opens on this host that it usually doesn't. */
  normalNetworkWarning: string
  /** Images that are too old for the normal one. */
  proxyOnlyImages: string[]
  /** Why programs in some sandboxes can only use the proxy right now. */
  deviceProblem: string
  /** Why agents can't be root in its containers, and what to do about that. */
  rootProblem: string
  /** Why they only are if an administrator chose that, and what could happen then. */
  rootWarning: string
  /** What all its sandboxes may take together, as root on the host decided. Only for `DIRECT`. */
  most?: { sandboxes: number | null; cpuMillis: number | null; memoryMb: number | null }
}
export type SandboxSettings = { backend: string | null; image: string; cpuMillis: number; memoryMb: number }
/** With `auto`, agents are only root where the host has nothing against it. */
export type RootChoice = "auto" | "on" | "off"
/** What a machine's host does with the image before sandboxes are made from it. Only containers have a script. */
export type ImageSetup = {
  script: string
  /** What new machines start with. */
  standard: { image: string; script: string }
  /** Whether a newer version of the swarm brought another one since somebody saved this script. */
  standardChanged: boolean
  /** Null if the host hasn't said anything yet. */
  progress: {
    state: "waiting" | "downloading" | "running" | "saving" | "ready" | "failed"
    since: string
    problem: string
    /** The end of what a script said that failed. Nobody can trust it. */
    output: string
    /** About what new sandboxes are made from now. All null if there is nothing yet. */
    madeAt: string | null
    seconds: number | null
    sizeBytes: number | null
    missing: ("git" | "ca-certificates")[] | null
  } | null
  /** Its script failed, so new sandboxes are made from the last image that worked. */
  usesEarlier: boolean
  needsUpdate: boolean
}
export type MachineSetup = {
  id: string
  hostId: string
  name: string
  system: System
  draining: boolean
  hostDraining: boolean
  usage: MachineUsage | null
  taken: Taken
  /** How many sandboxes still have the normal network, although it was taken away. */
  stillNormal: number
  /** How many may have any network, because their host can't say or hasn't yet. */
  unknownNetworks: number
  /** Whether people can have their agents work without asking there. */
  mayWorkWithoutAsking: boolean
  /** Whether agents are root in its new containers. Virtual machines and accounts never do that. */
  root: RootChoice
  /** How many sandboxes still have root, although new ones wouldn't. */
  stillRoot: number
  /** How many don't have it yet, although new ones do. */
  notRootYet: number
  /** How many have none because of their image, so a reset wouldn't change that. */
  noRootByImage: number
} & SandboxSettings &
  NetworkSettings &
  Limits &
  MachineShares
export type Host = {
  id: string
  name: string
  joined: boolean
  platform: string
  workerVersion: string
  lastSeenAt: string | null
  mayWorkUntil: string | null
  needsUpdate: "worker" | "server" | null
  /** Whether its worker knows the normal network. Null until it first connects. */
  tellsNetworks: boolean | null
  /** The same for requests to model servers. */
  reachesModels: boolean | null
  /** The same for containers where agents are root. */
  tellsRoot: boolean | null
  /** The version of OpenCode that an administrator chose for it, if nobody tested that with the swarm. */
  untestedOpenCode: string | null
  draining: boolean
  revoked: boolean
  /** Whether an administrator lets sandboxes run directly on it. */
  direct: boolean
  /** Whether the swarm's server surely runs on the same computer. If not, nobody knows. */
  besideServer: boolean
  outageLimitSeconds: number
  /** Empty until its worker first connects. */
  backends: Backend[]
  online: boolean
  usage: Usage | null
  /** What scripts of its machines added to their images, on its disk. Null until it says so. */
  setupsBytes: number | null
} & Limits &
  AgentSize &
  SleepTimes
/** The program of this server that agents run in, with OpenCode, and how far each host is with it. */
export type HostPrograms = {
  openCode: string | null
  program: string | null
  goesBackTo: string[]
  mark: string
  hosts: ProgramOnHost[]
  newer: NewerVersion
  tries: {
    /** Whether the server can build other versions now. */
    builder: "missing" | "unfitting" | "ready" | "working"
    /** Whether it is missing only because it starts again after the last try. */
    restarts: boolean
    running: { id: string; version: string; by: string; startedAt: string; parts: PartOfCheck[] } | null
    last: TriedVersion | null
  }
}

/** Whether OpenCode has a newer release than the one that the swarm was tested with. */
export type NewerVersion = {
  tested: string
  /** Whether the server looks once a day. */
  looks: boolean
  /** When it got an answer last. */
  lookedAt: string | null
  /** Why it got none after that. */
  problem: string
  newest: { version: string; publishedAt: string; fitsClaude: boolean } | null
}

export type PartOfCheck = {
  part: "packages" | "fits" | "basics" | "sandbox" | "claude" | "chatgpt" | "back"
  state: "waiting" | "running" | "passed" | "failed"
}

/** A version that nobody tested with the swarm, and what came out when the server checked it. */
export type TriedVersion = {
  version: string
  state: "passed" | "refused" | "unfinished" | "stopped"
  parts: PartOfCheck[]
  problem: string
  endedAt: string | null
  /** What to call it when choosing it for hosts. Null if none may have it. */
  program: string | null
  /** Whether the swarm was updated since. Then it has to be built again first. */
  outdated: boolean
}

export type ProgramOnHost = {
  id: string
  name: string
  online: boolean
  /** What its agents run, or change to. */
  openCode: string | null
  state: "refuses" | "tooOld" | "current" | "waiting" | "fetching" | "checking" | "ready" | "failed" | "changing" | "failedForSome" | null
  /** Whether an administrator chose this server's version for it. */
  chosen: boolean
  /** How far it is with another version that an administrator chose, until all agents run it. */
  change: { state: "waiting" | "fetching" | "checking" | "failed" | "changing" | "failedForSome"; percent: number; problem: string } | null
  /** The version from before, if it can go back to that. */
  goesBackTo: string | null
  /** Why no program can run for some agents there, neither a new one nor the one from before. */
  cantStart: string
  canRetry: boolean
  percent: number
  problem: string
  /** Null if what an administrator chose for it was tested with the swarm. */
  untested: {
    /** When an administrator chose it. */
    since: string | null
    failingPlans: ("claude" | "chatgpt")[]
    /** Whether the swarm was updated since it was built. */
    missesFixes: boolean
    /** Whether its agents can go on with the version of this server. */
    canTakeOwn: boolean
  } | null
}

/** When unused sandboxes on a host go to sleep, and how long people can keep them running anyway. */
export type SleepTimes = { idleMinutes: number; mostAwakeHours: number }
export type Usage = {
  processors: number
  cpuPercent: number
  memoryBytes: number
  memoryUsedBytes: number
  disks: { path: string; bytes: number; usedBytes: number }[]
}
export type HostWithMachines = Host & { machines: MachineSetup[]; taken: Taken }
/** Also what it keeps although nobody here owns it. The mark is another one for any others. */
export type HostDetails = HostWithMachines & { unowned: { count: number; diskBytes: number; mark: string } }
/** What agents are told about where they work, for the swarm or for a machine. */
export type AgentText = {
  text: string
  /** Whether someone wrote it for just this. */
  own: boolean
  /** Whether a newer version of the swarm brought another standard one since. */
  standardChanged: boolean
  standard: string
  placeholders: { name: string; about: string }[]
  /** Those with their own. Only there for the swarm. */
  machines: { id: string; hostId: string; name: string }[]
}
/** What a session's agent was told, or why nothing. */
export type Told = { told: string; why: null } | { told: null; why: string }
export type MachineSettings = MachineSetup & { setup: ImageSetup; host: Host; access: { holder: string; name: string }[]; people: PersonOn[] }
export type Person = {
  id: string
  username: string
  administrator: boolean
  /** Can add model servers without being an administrator. */
  mayAddModels: boolean
  mayHaveBots: boolean
  active: boolean
  linkExpiresAt: string | null
}
export type UsageDay = { day: string; service: string; model: string | null } & Used
/** What administrators see about one person, on days that are over. */
export type UsageTotals = {
  from: string
  to: string
  timeZone: string
  days: UsageDay[]
  /** What each of their bots used in the same days. */
  bots: ({ name: string } & Used)[]
}
/** Someone's own usage, up to today. Times are in milliseconds. */
export type OwnSums = {
  answers: number
  /** Those that ended early, so nobody knows what they used. */
  unfinished: number
  /** Includes the time that agents waited. */
  worked: number
  waited: number
  toolsRan: number
  toolsFailed: number
  toolsRefused: number
} & Used
/** `deleted` as the ID stands for all deleted sessions. */
export type OwnRow = { id: string | null; name: string | null; of: string | null } & OwnSums
export type UsageFact =
  | { kind: "day"; day: string; tokens: number; usual: number }
  | { kind: "session"; id: string; title: string; tokens: number; all: number }
  | { kind: "tools"; failed: number; ran: number }
  | { kind: "waited"; waited: number; worked: number }
  | { kind: "limit"; plan: string; machines: string[]; until: string }
export type OwnUsage = {
  from: string
  to: string
  timeZone: string
  total: OwnSums
  standsOut: UsageFact[]
  days: OwnRow[]
  models: OwnRow[]
  connections: OwnRow[]
  machines: OwnRow[]
  repositories: OwnRow[]
  sessions: OwnRow[]
}
/** `bot` is one of someone's bots, which has no page like a person. */
export type PersonUsage = { id: string; username: string; bot: boolean } & Used
export type Group = { id: string; name: string; members: { id: string; username: string }[] }
export type SignIn = {
  id: string
  current: boolean
  /** What a device calls itself. Missing for browsers. */
  device: string | null
  /** Whether that is OpenCode Mobile. */
  phone: boolean
  /** Whether that phone gets notifications. */
  notified: boolean
  /** Whether that phone connects without encryption. */
  unencrypted: boolean
  userAgent: string
  createdAt: string
  lastUsedAt: string
}
/** Why the person's own phones can't get in right now, if so. */
export type PhonesState = { waits: "full" | "away" | null; certificate: PhoneCertificate | null; unencrypted: boolean }
/** For administrators. Missing if the swarm has a domain. */
export type UnencryptedPhones = { on: boolean; phones: number }
/** What phones have to trust first. Missing if they trust the server's certificate anyway. */
export type PhoneCertificate = {
  /** Where the phone gets it. */
  page: string
  name: string
  fingerprint: string
  /** Whether the person's phones have another one from before. */
  isNew: boolean
}
/** Lets one phone in as whoever made it. */
export type PhoneCode = { id: string; code: string; urls: string[]; name: string }
/** What became of the last code of this browser. */
export type ShownPhoneCode = { id: string; state: "unused" | "asking" | "used" | "expired"; refusedCertificate: boolean }
/** How someone can sign in. */
export type Ways = {
  password: boolean
  passkeys: PasskeySummary[]
  /** Whether they can change any of it now, or have to confirm that it's them. */
  confirmed: boolean
  /** Their account at the sign-in provider. Missing without one. */
  account: OwnAccount | null
}
export type OwnAccount = {
  /** What the provider is called here. */
  provider: string
  /** Not while its client secret is missing. */
  works: boolean
  linked: boolean
  name: string | null
}
/** The account that someone came back with from the sign-in provider. */
export type FoundAccount = { provider: string; name: string | null }
/** The service where people can sign in too, for administrators. The server never sends its client secret back. */
export type SignInProvider = {
  name: string
  address: string
  clientId: string
  /** Missing after the encryption key was replaced. */
  hasSecret: boolean
  /** When the first of its own certificates ends, if it has any. */
  certificateEnds: string | null
  /** Where it still sends people, if that isn't right any more. */
  returnedTo: string | null
  /** Why someone couldn't come through it last. */
  lastProblem: string | null
  lastProblemAt: string | null
  /** Whether it says when it last asked someone who they are. Null until the server knows. */
  saysWhen: boolean | null
  /** Who couldn't sign in without it. */
  onlyWayFor: { id: string; username: string }[]
}
export type PasskeySummary = {
  id: string
  name: string
  serverName: string
  /** The server has another name now if not. */
  works: boolean
  createdAt: string
  lastUsedAt: string | null
}
export type Provider = "anthropic" | "openai" | "openrouter" | "compatible"
/** The person's own. The server never sends the key back. */
export type AiConnection = {
  id: string
  name: string
  provider: Provider
  address: string | null
  /** Only compatible services may need none. */
  hasKey: boolean
  /** What the device called itself that added it, or null for a browser. */
  device: string | null
  createdAt: string
}
/** The person's AI connection to all shared models that agents can use. */
export type AgentModels = {
  id: string
  machines: string[]
  /** Those where agents can't use them before their host has an update. */
  outdated: { machine: string; why: string }[]
}
/** Both with an entry for each computer where someone has a login. */
export const CLAUDE_PLANS = "/claude-plans?byComputer=true"
export const CHATGPT_PLANS = "/chatgpt-plans?byComputer=true"
/** One of the person's own Claude plans, on one computer. It can be used like an AI connection. */
export type ClaudePlan = {
  id: string
  /** The person chose it, to tell their plans apart. */
  name: string
  /** The person's machines where it works. */
  machines: { id: string; name: string }[]
  signedIn: boolean
  /** Whether there is any login, also one that can't be used. */
  login: boolean
  /** Whether the person still has to say that it is the same account as on their other computers. */
  unsure: boolean
  signingOut: boolean
  /** Whether the time for signing in still runs, also while something is in the way. */
  signingIn: boolean
  /** How much of Claude Code has arrived, in percent, while the person waits to sign in. */
  preparing: number | null
  /** Whether Claude Code waits for them to sign in. */
  canSignIn: boolean
  /** Whether sessions can start with it. */
  usable: boolean
  /** Why it can't be used right now, and what to do. */
  problem: string | null
  limitedUntil: string | null
}
export type BotService = "slack" | "discord"
/** How a bot is right now. */
type BotState = {
  connected: boolean
  /** Why it can't connect. */
  problem: string | null
  /** Where its owner can correct that, if there is such a page. */
  link: string | null
  /** What its owner should know, although it is connected. */
  hint: { why: string; link: string | null } | null
  /** What went wrong last, which its threads don't hear. */
  trouble: string | null
  /** Why it may not work, if an administrator doesn't let it. */
  turnedOff: string | null
}
/** One of the person's own bots. */
export type BotListed = {
  id: string
  name: string
  service: BotService
  homeName: string
  /** What its owner has to do next, before it can work. */
  missing: "secrets" | "account" | "machine" | "model" | null
  tokens: number
} & BotState
/** What someone may do besides giving a bot work. */
export type BotRights = {
  mayAllow: boolean
  mayMerge: boolean
  /** Only of a channel, like the next one. */
  dailyTokens: number | null
  ownRepositories: boolean
}
export type BotGuest = { kind: "person" | "channel" | "role"; id: string; name: string; tokens: number | null; repositories: number[] } & BotRights
/** By GitHub's ID, because names can change. */
export type BotRepository = { id: number; name: string; private: boolean }
export type Bot = {
  id: string
  name: string
  instructions: string
  service: BotService
  serviceName: string
  /** The workspace or server that it is in. */
  homeName: string
  hasSecrets: boolean
  secretFields: { name: string; label: string; begins: string }[]
  /** What its service needs to make it. */
  setup: unknown
  ownerAccount: string | null
  ownerAccountName: string
  /** Who sent the code, until the owner says whether that was them. */
  claim: { account: string; name: string } | null
  machineId: string | null
  machineProblem: string | null
  machines: { id: string; name: string; problem: string | null }[]
  aiConnectionId: string | null
  model: string
  commands: "always" | "listed" | "never"
  allowedCommands: string[]
  dailyTokens: number | null
  tokens: number
  guests: BotGuest[]
  /** The bot's own app at GitHub. */
  github: {
    name: string
    owner: string
    isOrganization: boolean
    /** Not after the encryption key was replaced. */
    hasKey: boolean
    /** Who the owner is there, once they have shown it. */
    person: string | null
    chooseAt: string
    deleteAt: string
  } | null
  code: "read" | "pull_requests" | "merge"
  repositories: BotRepository[]
} & BotState
/** One of anyone, as administrators see it. */
export type AnyBot = {
  id: string
  name: string
  service: BotService
  owner: string | null
  machine: string | null
  /** In the last 30 days that are over. */
  tokens: number
  stopped: boolean
  /** Whether its owner is there and may have bots. */
  allowed: boolean
}
export type BotCode = { code: string; expiresAt: string }
/** A channel, with what to know before it is added. */
export type BotChannel = { id: string; name: string; problem: string | null; warnings: string[] }
/** The person's own way to their repositories at a Git host. */
export type GitConnection = {
  id: string
  /** Older ones have an app of their own at GitHub. All others come from a code. */
  kind: "app" | "gh"
  name: string
  /** What they are called there. Missing until they finished connecting. */
  account: string | null
  signedIn: boolean
  /** Whether they said that this account is theirs. No sandbox gets it before. */
  confirmed: boolean
  /** Whether it is the one that counts if nothing says which. */
  usual: boolean
  /** Whether all of their personal sandboxes have it. */
  personal: boolean
  authorName: string
  authorEmail: string
  createdAt: string
  sandboxes: { id: string; name: string; machineName: string; personal: boolean; title: string | null; allowed: boolean }[]
  /** Where they choose repositories, and where they delete the app. Only if it has one. */
  chooseAt: string | null
  deleteAt: string | null
}
/** How far the person is with connecting an account. */
export type GitConnecting =
  | { state: "waiting"; code: string; page: string; until: string }
  | { state: "connected"; id: string; account: string; confirmed: boolean }
  | { state: "failed"; reason: string }
/** What a Git connection reaches right now. */
export type GitReach = {
  accounts: { name: string; all: boolean; workflows: boolean }[]
  repositories: { name: string; address: string; private: boolean }[]
  /** How many aren't listed. */
  more: number
}
/** Whether earlier logins don't work any more, also copies of them. */
export type Ended = { ended: boolean }
/** One of the person's own ChatGPT accounts, on one computer. It can be used like an AI connection. */
export type ChatgptPlan = {
  id: string
  /** The person chose it, to tell their accounts apart. */
  name: string
  /** The person's machines where it works. */
  machines: { id: string; name: string }[]
  signedIn: boolean
  /** Whether there is any login, also one that can't be used. */
  login: boolean
  /** Whether the person still has to say that it is the same account as on their other computers. */
  unsure: boolean
  signingOut: boolean
  /** Whether the time for signing in still runs, also while something is in the way. */
  signingIn: boolean
  /** Whether the agent daemon starts, while the person waits to sign in. */
  preparing: boolean
  /** Whether they can get a link to sign in now. */
  canSignIn: boolean
  /** Whether sessions can start with it. */
  usable: boolean
  /** It can still be asked, and only that shows when the limit is over. */
  limited: boolean
  /** Why it can't be used right now, and what to do. */
  problem: string | null
}
/** An account that they signed out of, although OpenAI didn't confirm that. */
export type UnconfirmedSignOut = { id: string; name: string; at: string }
/** One that an agent could use. */
export type Model = { id: string; name: string }
/** What a model server speaks. */
export type Protocol = "chat-completions" | "messages" | "responses" | "ollama"
/** A model of a server that people can use once it is published. */
export type SharedModel = {
  id: string
  /** What its server calls it. */
  model: string
  name: string
  protocol: Protocol
  /** In tokens, like the next one. */
  context: number
  longestAnswer: number
  tools: boolean
  pictures: boolean
  published: boolean
  /** Whether bots of those who may use it may use it too. */
  forBots: boolean
  /** Fewer at once than its server handles, if set. */
  mostRequests: number | null
  access: { holder: string; name: string }[]
  limits: PersonLimits[]
}
/** How much one person may ask a model. Only one of the numbers may be missing. */
export type PersonLimits = { holder: string; name: string; atOnce: number | null; perMinute: number | null }
/** A self-hosted service that runs AI models. The server never sends its key back. */
export type ModelServer = {
  id: string
  name: string
  address: string
  /** Which one reaches it. Null if the swarm server does. */
  hostId: string | null
  hostName: string | null
  hasKey: boolean
  /** Missing if they were removed. */
  owner: string | null
  mostRequests: number
  createdAt: string
  models: SharedModel[]
}
/** Where a host may send requests to models, and the published ones that need it. */
export type HostAddress = { id: string; address: string; models: string[] }
/** A host that reaches any model servers. */
export type ModelHost = { id: string; name: string; addresses: string[] }
/** What a model server says about its models. Missing parts are unknown. */
export type FoundModels = {
  protocol: Protocol
  models: {
    model: string
    context: number | null
    /** What it could have at most, if the server uses less. */
    mostContext: number | null
    tools: boolean | null
    pictures: boolean | null
    /** Another service that really runs it. */
    runsAt: string | null
  }[]
}
/** The person's own conversation with an agent. */
export type Session = {
  id: string
  /** Empty until the agent chose one. */
  title: string
  machineId: string | null
  machineName: string
  sandboxId: string | null
  /** Whether other sessions work in that too, each in its own folder. */
  sharesSandbox: boolean
  /** Where it works in there. */
  folder: string
  aiConnectionId: string | null
  model: string
  /** What to call it. */
  modelName: string
  /** What its next prompt uses instead, if its owner chose something else in OpenCode. */
  next: { aiConnectionId: string; connection: string; model: string; modelName: string } | null
  /** What it started from, unless that was an empty folder. */
  repository: string | null
  branch: string | null
  createdAt: string
  activeAt: string
  state: "starting" | "cloning" | "notCloned" | "working" | "asking" | "idle"
  /** The agent has to stop, whoever wanted that, and hears it soon. */
  stopping: boolean
  /** What keeps the agent from working right now. */
  problem: string | null
  /** What the last prompt waits for, if it does. */
  waits: { for: WaitsFor; since: string } | null
  /** Why the agent stopped or can't work, unless its owner stopped it, and how to go on. */
  stoppedBecause: string | null
  /** That its owner or their local agent stopped it, and how to go on. No problem. */
  stoppedNote: string | null
  /** Whether its owner can choose another AI connection to go on. */
  needsConnection: boolean
  /** Whether that is because of a shared model that its owner lost. Another one may do. */
  modelGone: boolean
  /** Why it can never continue, if so. */
  endedBecause: string | null
  /** Its machine is, so nothing new arrives. */
  offline: boolean
  /** The agent may have done more than the server knows about. */
  behind: boolean
  /** Null if its sandbox doesn't sleep, or while the machine is offline. */
  sandboxState: "falling-asleep" | "asleep" | "waking" | null
  /** The same in words, unless something else says more. */
  sandboxNote: string | null
  /** What ended with its sandbox or its agent's daemon since the last prompt, in words. */
  endedPrograms: string | null
  /** The plan for several agents that it started from, if any. */
  delegation: string | null
  /** Which commands still run in the background, in words. An agent that waits for them is "working". */
  background: string | null
  /** For how many hours the agent had worked when its owner heard of that last. Only while it goes on. */
  workedHours: number | null
  /** Whether its agents run everything by themselves, instead of asking first. */
  withoutAsking: boolean
  /** Why they ask, if their owner didn't choose that. */
  asksBecause: string | null
  /** Whether their owner can choose the other. */
  mayWorkWithoutAsking: boolean
}
/** The sessions of all bots of the person. */
export type OfBots = { hasBots: boolean; sessions: (Session & { bot: OfBot })[] }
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
  modelName: string
  repository: string | null
  branch: string | null
  /** MCP servers on the person's devices. */
  tools: { device: string; name: string }[]
  state: "waiting" | "started" | "failed"
  /** Why it waits, failed or can't be approved. */
  problem: string
  /** Whether the person approved that it works without asking. Its session says how it works now. */
  withoutAsking: boolean
  /** What they can choose about that, while the plan waits for them. */
  offer?: {
    /** Whether they want it like that for new sessions. */
    usual: boolean
    means: string
    warnings: Warning[]
    /** Why they can't choose it, if so. */
    impossible: string | null
  }
  /** What the person chose after its AI connection or its shared model was gone. */
  replacedBy: string | null
  replacedModel: string | null
  session: Session | null
}
/** Work for several agents that the person approves as a whole. The server calls it a delegation,
 * because AI services have plans too. */
export type AgentPlan = {
  id: string
  /** The one that runs or ran, or the newest. */
  version: number
  device: string
  proposedAt: string
  hours: number
  messages: number
  messagesSent: number
  approvedAt: string | null
  endsAt: string | null
  endedAt: string | null
  endedBecause: "refused" | "expired" | "owner" | "agent" | "time" | "restored" | null
  tasks: PlanTask[]
}
export type OpenAgentPlan = AgentPlan & { mostHours: number; mostMessages: number }
/** With the prompts and answers that haven't reached the agent yet. */
export type OpenSession = Session & {
  used: SessionUsed
  /** Prompts that the agent hasn't got yet. */
  waiting: { id: string; text: string; message: Message | null; files: PromptFile[] }[]
  answered: { id: string; answer: Answer }[]
  /** What it means for this one to work without asking, in short. */
  withoutAskingMeans: string
  /** Why the last file from the person's phone isn't here, if it was for this machine and came after the session began. */
  phoneFile: string | null
  /** For closing that. */
  phoneFileId: string | null
  /** Set if it belongs to a bot of the person. Then others read what they write there. */
  bot?: OfBot
}
/** What a device shares with the agents of its person. */
export type Shares = { id: string; name: string; away: boolean; servers: { name: string; tools: string[] }[] }
/** What an agent did with a shared tool. */
export type SharedCall = {
  id: string
  at: string
  device: string
  server: string
  tool: string
  /** Missing if nobody answered. */
  answer: Answer | "before" | null
  outcome: "asking" | "running" | "done" | "failed" | "refused" | "stopped" | "unknown"
  sessionId: string | null
  title: string | null
}

export type AuditEvent = {
  id: number
  at: string
  label: string
  actor: string | null
  subject: string | null
  detail: string
}

/** A failed request, with the server's explanation. */
export class Problem extends Error {
  constructor(
    readonly status: number,
    message: string,
    /** Where the person can correct that, if there is such a page. */
    readonly link?: string,
  ) {
    super(message)
  }
}

/** Sends a request and returns the answer without reading it. */
export async function open(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<Response> {
  let response: Response
  try {
    response = await fetch(`/api${path}`, {
      method,
      ...(signal ? { signal } : {}),
      ...(body === undefined
        ? {}
        : { headers: { "content-type": "application/json" }, body: JSON.stringify(body) }),
    })
  } catch {
    throw new Problem(0, "Can't reach the server. Check your connection and try again.")
  }
  if (!response.ok) {
    const answer = await response.json().catch(() => undefined)
    // Signed out elsewhere, so show the sign-in page.
    if (response.status === 401 && path !== "/sign-in" && path !== "/sign-in/passkey") client.invalidateQueries({ queryKey: ["/status"] })
    throw new Problem(response.status, answer?.error ?? "The server gave an unexpected answer.", answer?.link)
  }
  return response
}

export async function request<T = void>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await open(method, path, body)
  return response.status === 204 ? (undefined as T) : response.json()
}

export const client = new QueryClient({
  defaultOptions: {
    queries: {
      queryFn: ({ queryKey }) => request("GET", String(queryKey[0])),
      retry: (failures, error) => failures < 2 && !(error instanceof Problem && error.status >= 400 && error.status < 500),
    },
  },
})

/** Loads something and keeps it current while the page is open. Without a path, it waits. */
export const useApi = <T>(path: string | undefined, refreshSeconds = 5, { hidden = false } = {}) =>
  useQuery<T, Error>({
    queryKey: [path],
    refetchInterval: refreshSeconds * 1000,
    /** Also while the person looks at another tab. */
    refetchIntervalInBackground: hidden,
    // There, it would wait with another try until the person comes back, and so would all later ones.
    ...(hidden && { retry: false, networkMode: "always" as const }),
    enabled: path !== undefined,
  })

/** Makes a change, then refreshes everything on the page. */
export function useChange<Input = void, Output = void>(
  change: (input: Input) => Promise<Output>,
  options: { done?: (output: Output, input: Input) => void; quiet?: boolean } = {},
) {
  return useMutation<Output, Error, Input>({
    mutationFn: change,
    onSuccess: async (output, input) => {
      options.done?.(output, input)
      await client.invalidateQueries()
    },
    onError: (error) => {
      if (!options.quiet) notifications.show({ color: "red", title: "That didn't work", message: error.message })
    },
  })
}
