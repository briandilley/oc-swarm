// What the pictures show: Alex runs the swarm, and Riley's agents work on a greenhouse with sensors. All of it is made
// up, but only with states and combinations that the real server has too.

import { createHash } from "node:crypto"

import type { Entry } from "../../plugin/src/conversation.ts"
import type {
  AgentModels,
  AiConnection,
  Changes,
  ChatgptPlan,
  ClaudePlan,
  GitConnection,
  HostPrograms,
  HostWithMachines,
  Machine,
  MachineSettings,
  MachineSetup,
  Model,
  ModelServer,
  OpenAgentPlan,
  OpenSession,
  PartOfCheck,
  Personal,
  PersonOn,
  PlanTask,
  ProgramOnHost,
  Protocol,
  Session,
  SharedModel,
  SlackBotPage,
  SlackChannel,
  Status,
} from "../src/api.ts"
import type { Listening, Opened, Previews } from "../src/pages/ports.tsx"
import type { Warning } from "../../plugin/src/without-asking.ts"
import { agentText, preview } from "./agent-text.ts"
import type { Shared } from "../src/pages/shared-previews.tsx"

/** When all pictures are taken. */
export const NOW = "2026-12-28T14:20:00Z"
/** Some minutes before that. */
export const ago = (minutes: number) => new Date(Date.parse(NOW) - minutes * 60_000).toISOString()
const HOUR = 60
const DAY = 24 * HOUR
const GB = 1024 ** 3

/** The server's IDs look like this. */
export const id = (number: number) => `0b9d7c52-4e1f-4a86-9c3d-${String(number).padStart(12, "0")}`
const TOWER = id(10)
const TEST_VMS = id(11)
const GARAGE = id(12)
const SANDBOX = { tower: id(20), vms: id(21), garage: id(22), import: id(23) }
const CLAUDE = id(30)
export const CHATGPT = id(31)
const WORK_KEY = id(32)
const SHARED = id(33)
const MISTRAL = id(34)
const QWEN = id(40)
const GPT_OSS = id(41)
const GPT_OSS_SMALL = id(42)
const DEVSTRAL = id(43)
export const SESSION = id(50)
/** The one with a site to look at. */
export const CHART = id(51)
const PREVIEW = id(70)
/** Where the site is that Riley's agent works on. */
export const SITE = "/example-site"
export const PLAN = id(60)

const REPOSITORY = "https://github.com/alex/greenhouse"

export const status = (username: string, administrator: boolean): Status => ({
  setUp: true,
  fingerprint: null,
  passkeysAt: null,
  signInProvider: null,
  closed: false,
  backupMadeAt: null,
  user: { username, administrator, mayAddModels: administrator },
})

const machine = (id: string, name: string, share: [taken: number, sandboxes: number, running: number, atOnce: number], personal: Personal[]): Machine => ({
  id,
  name,
  // All of them are on one, because the same login works on each.
  computer: GARAGE,
  system: "linux",
  state: "online",
  unavailable: null,
  full: null,
  noAgents: null,
  room: 6,
  share: { takenSandboxes: share[0], sandboxes: share[1], takenRunning: share[2], running: share[3], exception: false },
  personal,
  direct: false,
  mayWorkWithoutAsking: true,
  withoutAskingMeans: "It runs every command by itself",
  startsWithoutAsking: false,
  asksBecause: null,
  network: "proxy",
  publicInternet: true,
  destinations: [],
})
const personal = (id: string): Personal => ({ id, name: "Personal sandbox", direct: false, unavailable: null, full: null })

const machines = [
  machine(GARAGE, "Garage server", [1, 2, 0, 1], [personal(SANDBOX.garage)]),
  machine(TOWER, "Linux tower", [2, 4, 2, 3], [personal(SANDBOX.tower)]),
  machine(TEST_VMS, "Test VMs", [1, 4, 1, 2], []),
]
const everywhere = machines.map(({ id, name }) => ({ id, name }))

const claudePlans: ClaudePlan[] = [
  {
    id: CLAUDE,
    name: "Claude Max",
    machines: everywhere,
    signedIn: true,
    login: true,
    signingOut: false,
    unsure: false,
    signingIn: false,
    preparing: null,
    canSignIn: false,
    usable: true,
    problem: null,
    limitedUntil: null,
  },
]
const chatgptPlans: ChatgptPlan[] = [
  {
    id: CHATGPT,
    name: "ChatGPT",
    machines: everywhere,
    signedIn: true,
    login: true,
    signingOut: false,
    unsure: false,
    signingIn: false,
    preparing: false,
    canSignIn: false,
    usable: true,
    limited: false,
    problem: null,
  },
]
const aiConnections: AiConnection[] = [
  { id: MISTRAL, name: "Mistral key", provider: "compatible", address: "https://api.mistral.ai/v1", hasKey: true, device: null, createdAt: ago(6 * DAY) },
  { id: WORK_KEY, name: "Work key at OpenRouter", provider: "openrouter", address: null, hasKey: true, device: null, createdAt: ago(20 * DAY) },
]
const agentModels: AgentModels = { id: SHARED, machines: machines.map(({ id }) => id), outdated: [] }
const sharedModels: Model[] = [
  { id: DEVSTRAL, name: "Devstral Small 24B" },
  { id: GPT_OSS, name: "gpt-oss 120B" },
  { id: QWEN, name: "Qwen3 Coder 30B" },
]

const session = (title: string, on: { machine: string; sandbox: string; own?: true }, model: { from: string; model: string; name?: string }, more: Partial<Session>): Session => {
  const number = (more.id ?? id(59)).slice(-2)
  return {
    id: id(59),
    title,
    machineId: on.machine,
    machineName: machines.find(({ id }) => id === on.machine)!.name,
    sandboxId: on.sandbox,
    sharesSandbox: !on.own,
    folder: on.own ? "/workspace" : `/workspace/${id(Number(number))}`,
    aiConnectionId: model.from,
    model: model.model,
    modelName: model.name ?? model.model,
    next: null,
    repository: REPOSITORY,
    branch: null,
    createdAt: ago(12),
    activeAt: ago(1),
    state: "idle",
    stopping: false,
    problem: null,
    waits: null,
    stoppedBecause: null,
    stoppedNote: null,
    needsConnection: false,
    modelGone: false,
    endedBecause: null,
    offline: false,
    behind: false,
    sandboxState: null,
    sandboxNote: null,
    endedPrograms: null,
    delegation: null,
    background: null,
    withoutAsking: false,
    workedHours: null,
    asksBecause: null,
    mayWorkWithoutAsking: true,
    ...more,
  }
}
const asleep = {
  sandboxState: "asleep",
  sandboxNote: "Your sandbox is asleep. Its files are safe. Your next prompt wakes it up.",
} as const

const flaky = session(
  "Fix the flaky readings test",
  { machine: TOWER, sandbox: SANDBOX.tower },
  { from: WORK_KEY, model: "mistralai/devstral-medium" },
  { id: SESSION, state: "asking", createdAt: ago(4), activeAt: ago(1) },
)
const chart = session(
  "Add a chart of the last 24 hours",
  { machine: TEST_VMS, sandbox: SANDBOX.vms, own: true },
  { from: CLAUDE, model: "opus" },
  { id: CHART, state: "working", activeAt: ago(3) },
)
const sessions: Session[] = [
  flaky,
  chart,
  session("Warn when a greenhouse gets too cold", { machine: TOWER, sandbox: SANDBOX.tower }, { from: SHARED, model: QWEN, name: "Qwen3 Coder 30B" }, { id: id(52), activeAt: ago(33) }),
  session("Import old readings from CSV files", { machine: TOWER, sandbox: SANDBOX.import, own: true }, { from: SHARED, model: GPT_OSS, name: "gpt-oss 120B" }, { id: id(53), activeAt: ago(3 * HOUR + 8) }),
  session("Explain how to connect a new sensor", { machine: GARAGE, sandbox: SANDBOX.garage }, { from: CHATGPT, model: "gpt-6.2-sol" }, { id: id(54), activeAt: ago(20 * HOUR + 41), ...asleep }),
  session("Show humidity on the dashboard", { machine: GARAGE, sandbox: SANDBOX.garage }, { from: CLAUDE, model: "sonnet" }, { id: id(55), activeAt: ago(22 * HOUR + 5), ...asleep }),
]

const open: OpenSession = {
  ...flaky,
  used: { input: 29_800, output: 1_240, reasoning: 0, cacheRead: 0, cacheWrite: 0, cost: 0.014, unpriced: false, plan: false },
  waiting: [],
  answered: [],
  phoneFile: null,
  withoutAskingMeans: "It runs every command by itself",
}
const openChart: OpenSession = { ...open, ...chart, used: { ...open.used, input: 41_300, output: 3_900, cost: 0, plan: true } }

const ANSWER = `The code is fine, but the test depends on the clock. The test and \`lastHour\` each read the time. If a millisecond passes in between, the oldest reading is just over an hour old and gets left out.

I'll let \`lastHour\` take the time as an argument, so that both use the same one.`

/** Only the line of a tool is in the pictures, and not what it did in detail. */
const tool = (name: string, path: string, text = ""): Entry[] => {
  const id = `msg_1-${name}-${path}`
  return [
    { type: "tool", id, name },
    { type: "input", id, input: { path } },
    { type: "result", id, failed: false, text },
  ]
}
const TEST = { command: "npm test -- readings" }
const steps: Entry[] = [
  { type: "prompt", id: "prompt", text: "The readings test fails about once in twenty runs. Find out why and fix it." },
  { type: "started" },
  ...tool("read", "src/readings.ts"),
  ...tool("read", "tests/readings.test.ts"),
  { type: "text", id: "text-msg_1-0", text: ANSWER },
  ...tool("edit", "src/readings.ts", "Edited src/readings.ts (1 replacement)"),
  ...tool("edit", "tests/readings.test.ts", "Edited tests/readings.test.ts (1 replacement)"),
  { type: "tool", id: "msg_2-shell", name: "shell" },
  { type: "input", id: "msg_2-shell", input: TEST },
  { type: "asks", id: "per_1", tool: "msg_2-shell", name: "shell", input: TEST, similar: ["npm test *"], subagent: false },
]
const chartSteps: Entry[] = [
  { type: "prompt", id: "prompt", text: "Show the temperature of the last 24 hours as a chart on the dashboard." },
  { type: "started" },
  ...tool("read", "src/dashboard.tsx"),
  ...tool("write", "src/chart.tsx", "Wrote src/chart.tsx"),
  ...tool("edit", "src/dashboard.tsx", "Edited src/dashboard.tsx (1 replacement)"),
  { type: "text", id: "text-msg_1-0", text: "The chart is on the dashboard, below the current readings. The development server runs on port 5173." },
  { type: "ended" },
  { type: "prompt", id: "prompt-2", text: "Nice! Fill the area below the line, and make the line a bit thicker." },
  { type: "started" },
  ...tool("edit", "src/chart.tsx", "Edited src/chart.tsx (1 replacement)"),
]
const all = (steps: Entry[]): Entry[] => [...steps.map((step, index) => ({ number: index + 1, ...step })), { type: "ready" }]
/** Everything that happened in the open sessions, as the server sends it. */
export const entries: Record<string, Entry[]> = { [SESSION]: all(steps), [CHART]: all(chartSteps) }

const changes: Changes = {
  files: [
    {
      path: "src/readings.ts",
      kind: "changed",
      added: 2,
      removed: 2,
      patch: `@@ -3,7 +3,7 @@
 const HOUR = 60 * 60 * 1000
${" "}
 /** The readings of the last hour, oldest first. */
-export function lastHour(readings: Reading[]) {
-  const since = Date.now() - HOUR
+export function lastHour(readings: Reading[], now = Date.now()) {
+  const since = now - HOUR
   return readings.filter(({ at }) => at >= since)
 }`,
      note: null,
    },
    {
      path: "tests/readings.test.ts",
      kind: "changed",
      added: 1,
      removed: 1,
      patch: `@@ -8,5 +8,5 @@
 test("keeps the readings of the last hour", () => {
   const now = Date.now()
   const readings = [now - HOUR - 1, now - HOUR, now].map((at) => ({ at, celsius: 21 }))
-  expect(lastHour(readings)).toHaveLength(2)
+  expect(lastHour(readings, now)).toHaveLength(2)
 })`,
      note: null,
    },
  ],
  more: 0,
  ignored: 0,
}

/** As in `without_asking.rs`. */
const general: Warning = {
  part: "general",
  version: 1,
  text: "It then runs any command in its sandbox by itself, also those of its subagents. It can use everything that the sandbox reaches, change or delete all files there, also those of your other sessions in it, and push with your GitHub account if that is connected. It still asks before it uses tools that you share from your devices.",
}
const task = (number: number, more: Pick<PlanTask, "title" | "brief" | "machineId" | "connectionName" | "model"> & Partial<PlanTask>): PlanTask => ({
  id: id(number),
  machineName: machines.find(({ id }) => id === more.machineId)!.name,
  sandboxName: null,
  git: false,
  modelName: more.model,
  repository: REPOSITORY,
  branch: null,
  tools: [],
  state: "waiting",
  problem: "",
  withoutAsking: false,
  offer: { usual: false, means: "It runs every command by itself", warnings: [general], impossible: null },
  replacedBy: null,
  replacedModel: null,
  session: null,
  ...more,
})
const plan: OpenAgentPlan = {
  id: PLAN,
  version: 1,
  device: "Riley's laptop",
  proposedAt: ago(2),
  hours: 4,
  messages: 30,
  messagesSent: 0,
  approvedAt: null,
  endsAt: null,
  endedAt: null,
  endedBecause: null,
  mostHours: 24,
  mostMessages: 200,
  tasks: [
    task(61, {
      title: "Send warnings from the server",
      brief: "Send a warning when a greenhouse stays below its lowest temperature for ten minutes. Add tests. Tell the other agent what a warning looks like.",
      machineId: TOWER,
      connectionName: "Shared local models",
      model: QWEN,
      modelName: "Qwen3 Coder 30B",
    }),
    task(62, {
      title: "Show warnings on the dashboard",
      brief: "Show open warnings at the top of the dashboard, the newest first. Ask the other agent what a warning looks like before you start.",
      machineId: TEST_VMS,
      connectionName: "Claude Max",
      model: "opus",
    }),
  ],
}

const everyone = [{ holder: "everyone", name: "Everyone" }]
export const model = (id: string, model: string, name: string, protocol: Protocol, context: number): SharedModel => ({
  id,
  model,
  name,
  protocol,
  context,
  longestAnswer: 32_000,
  tools: true,
  pictures: false,
  published: true,
  mostRequests: null,
  access: everyone,
  limits: [],
})
export const server = (number: number, more: Omit<ModelServer, "id" | "hasKey" | "owner" | "createdAt">): ModelServer => ({
  id: id(number),
  hasKey: false,
  owner: "alex",
  createdAt: ago(12 * DAY),
  ...more,
})
const modelServers = [
  server(71, {
    name: "llama.cpp in the attic",
    address: "http://192.168.1.31:8080/",
    hostId: null,
    hostName: null,
    mostRequests: 1,
    models: [model(DEVSTRAL, "devstral-small-24b", "Devstral Small 24B", "chat-completions", 131_072)],
  }),
  server(72, {
    name: "Ollama in the office",
    address: "http://192.168.1.20:11434/",
    hostId: null,
    hostName: null,
    mostRequests: 2,
    models: [model(GPT_OSS_SMALL, "gpt-oss:20b", "gpt-oss 20B", "ollama", 131_072), model(QWEN, "qwen3-coder:30b", "Qwen3 Coder 30B", "ollama", 131_072)],
  }),
  server(73, {
    name: "vLLM on our own GPU",
    address: "http://127.0.0.1:8000/",
    hostId: id(82),
    hostName: "GPU box",
    mostRequests: 16,
    models: [model(GPT_OSS, "openai/gpt-oss-120b", "gpt-oss 120B", "chat-completions", 131_072)],
  }),
]

const noLimits = { maxRunning: null, maxCpuMillis: null, maxMemoryMb: null, maxStorageMb: null }
const nothing = { sandboxes: 0, running: 0, cpuMillis: 0, memoryMb: 0, storageBytes: 0 }
export const machineOn = (hostId: string, id: string, name: string, backend: string): MachineSetup => ({
  id,
  hostId,
  name,
  system: "linux",
  draining: false,
  hostDraining: false,
  mayWorkWithoutAsking: true,
  usage: null,
  taken: nothing,
  stillNormal: 0,
  unknownNetworks: 0,
  root: "auto",
  stillRoot: 0,
  notRootYet: 0,
  noRootByImage: 0,
  backend,
  image: "debian:13",
  cpuMillis: 2000,
  memoryMb: 4096,
  network: "proxy",
  publicInternet: true,
  destinations: [],
  ...noLimits,
  maxSandboxes: null,
  personSandboxes: 4,
  personRunning: 2,
  sandboxAgents: 4,
})
export const host = (number: number, name: string, used: { processors: number; cpu: number; memory: [used: number, all: number]; disk: [used: number, all: number] } | null, machines: MachineSetup[]): HostWithMachines => ({
  id: id(number),
  name,
  joined: true,
  platform: "linux x86_64",
  workerVersion: "0.1.0",
  lastSeenAt: used ? NOW : ago(16 * HOUR),
  mayWorkUntil: used ? null : ago(16 * HOUR - 10),
  needsUpdate: null,
  tellsNetworks: true,
  setupsBytes: null,
  reachesModels: true,
  tellsRoot: true,
  untestedOpenCode: null,
  draining: false,
  revoked: false,
  direct: false,
  besideServer: false,
  outageLimitSeconds: 600,
  backends: [],
  online: used !== null,
  usage: used && {
    processors: used.processors,
    cpuPercent: used.cpu,
    memoryUsedBytes: used.memory[0] * GB,
    memoryBytes: used.memory[1] * GB,
    disks: [{ path: "/", usedBytes: used.disk[0] * GB, bytes: used.disk[1] * GB }],
  },
  ...noLimits,
  agentCpuMillis: 2000,
  agentMemoryMb: 2048,
  idleMinutes: 30,
  mostAwakeHours: 8,
  machines,
  taken: nothing,
})
/** Who has how many sandboxes on a machine, and how many of them run. */
const has = (person: number, username: string, takenSandboxes: number, takenRunning: number): PersonOn => ({
  id: id(person),
  username,
  access: true,
  exception: false,
  sandboxes: 4,
  running: 3,
  takenSandboxes,
  takenRunning,
})
const alexHas = (sandboxes: number, running: number) => has(111, "alex", sandboxes, running)
const rileyHas = (sandboxes: number, running: number) => has(113, "riley", sandboxes, running)
/** Each running sandbox counts with all that it may use. */
const usedBy = (machine: MachineSetup, people: PersonOn[]) => {
  const sum = (of: "takenSandboxes" | "takenRunning") => people.reduce((all, one) => all + one[of], 0)
  const running = sum("takenRunning")
  const taken = { sandboxes: sum("takenSandboxes"), running, cpuMillis: running * machine.cpuMillis, memoryMb: running * machine.memoryMb, storageBytes: null }
  return { machine: { ...machine, taken }, people }
}
const inUse = [
  usedBy(machineOn(id(80), id(13), "Old laptop", "docker"), [alexHas(1, 0)]),
  usedBy(machineOn(id(81), GARAGE, "Garage server", "docker"), [alexHas(1, 1), rileyHas(1, 0)]),
  usedBy(machineOn(id(83), TOWER, "Linux tower", "docker"), [alexHas(1, 1), rileyHas(2, 2)]),
  usedBy(machineOn(id(83), TEST_VMS, "Test VMs", "qemu"), [alexHas(0, 0), rileyHas(1, 1)]),
]
const machinesOf = (host: number) => inUse.map(({ machine }) => machine).filter(({ hostId }) => hostId === id(host))
const hosts = [
  host(80, "Attic", null, machinesOf(80)),
  host(81, "Garage", { processors: 8, cpu: 6, memory: [9, 32], disk: [412, 512] }, machinesOf(81)),
  host(82, "GPU box", { processors: 32, cpu: 38, memory: [71, 128], disk: [930, 2048] }, []),
  host(83, "Tower", { processors: 24, cpu: 57, memory: [41, 64], disk: [350, 1024] }, machinesOf(83)),
]
/** The page of each machine, which also says who has sandboxes there. */
const machinePages = Object.fromEntries(
  inUse.map(({ machine, people }) => [
    `GET /hosts/${machine.hostId}/machines/${machine.id}`,
    {
      ...machine,
      setup: { script: "", standard: { image: "debian:13", script: "" }, standardChanged: false, progress: null, usesEarlier: false, needsUpdate: false },
      host: hosts.find(({ id }) => id === machine.hostId)!,
      access: people.map(({ id, username }) => ({ holder: `person-${id}`, name: username })),
      people,
    } satisfies MachineSettings,
  ]),
)

const PARTS: PartOfCheck["part"][] = ["packages", "fits", "basics", "sandbox", "claude", "chatgpt", "back"]
const runs = ({ id, name, online }: HostWithMachines, more: Partial<ProgramOnHost> = {}): ProgramOnHost => ({
  id,
  name,
  online,
  openCode: "2.6.7",
  state: "current",
  percent: 0,
  problem: "",
  cantStart: "",
  chosen: true,
  change: null,
  goesBackTo: null,
  canRetry: false,
  untested: null,
  ...more,
})
const programs: HostPrograms = {
  openCode: "2.6.7",
  program: "ab12",
  goesBackTo: ["2.6.4"],
  mark: "now",
  hosts: hosts.map((host) =>
    host.name === "Garage"
      ? runs(host, {
          openCode: "2.7.2",
          state: "ready",
          chosen: false,
          goesBackTo: "2.6.7",
          untested: { since: ago(26 * HOUR), failingPlans: [], missesFixes: false, canTakeOwn: true },
        })
      : runs(host),
  ),
  newer: { tested: "2.6.7", looks: true, lookedAt: ago(5 * HOUR), problem: "", newest: { version: "2.7.2", publishedAt: ago(3 * DAY + 4 * HOUR), fitsClaude: true } },
  tries: {
    builder: "ready",
    restarts: false,
    running: null,
    last: { version: "2.7.2", state: "passed", parts: PARTS.map((part) => ({ part, state: "passed" })), problem: "", endedAt: ago(26 * HOUR + 9), program: "cd34", outdated: false },
  },
}

/** What the server answers, by the method and path of a request. */
const both = {
  "GET /ai-connections": aiConnections,
  "GET /claude-plans": claudePlans,
  "GET /chatgpt-plans": chatgptPlans,
  "GET /chatgpt-sign-outs": [],
  "GET /agent-models": agentModels,
  [`GET /ai-connections/${WORK_KEY}/models`]: [{ id: "mistralai/devstral-medium", name: "Mistral: Devstral Medium" }] satisfies Model[],
  [`GET /ai-connections/${SHARED}/models`]: sharedModels,
  "GET /git-connections": [] satisfies GitConnection[],
  "GET /machines": machines,
  "GET /sandboxes": [],
  "GET /sessions": sessions,
  "GET /sessions/missing": [],
  "GET /new-sessions": { withoutAsking: false },
  "GET /long-work-hours": { hours: 4 },
  "POST /new-sessions": { unread: [general] },
  [`POST /sessions/${SESSION}/without-asking`]: { unread: [general] },
  [`GET /sessions/${SESSION}`]: open,
  [`POST /sessions/${SESSION}/changes`]: changes,
  [`GET /sessions/${CHART}`]: openChart,
  "GET /previews": { available: true, open: [{ id: PREVIEW, sandboxId: SANDBOX.vms, port: 5173, arrived: false, embedded: true }] } satisfies Previews,
  [`GET /sandboxes/${SANDBOX.tower}/ports`]: { ports: [], more: false } satisfies Listening,
  [`GET /sandboxes/${SANDBOX.vms}/ports`]: { ports: [{ number: 5173, command: "node" }], more: false } satisfies Listening,
  [`POST /sandboxes/${SANDBOX.vms}/previews`]: { id: PREVIEW, url: SITE } satisfies Opened,
  "GET /shared-previews": [] satisfies Shared[],
  "GET /delegations": [],
  [`GET /delegations/${PLAN}`]: plan,
  "GET /model-servers": modelServers,
  "GET /model-hosts": [],
  "GET /hosts": hosts,
  ...machinePages,
  "GET /programs": programs,
  "GET /agent-text": agentText,
  "POST /agent-text/preview": preview,
}
export const riley: Record<string, unknown> = { ...both, "GET /status": status("riley", false) }

/** Riley in the middle of signing in to ChatGPT. The link looks like a real one, and belongs to nothing. */
const secret = (of: string) => createHash("sha256").update(`example of a ${of}`).digest("base64url")
export const signingIn: Record<string, unknown> = {
  ...riley,
  "GET /chatgpt-plans": chatgptPlans.map((plan) => ({ ...plan, signedIn: false, login: false, signingIn: true, canSignIn: true, usable: false })),
  [`POST /chatgpt-plans/${CHATGPT}/link`]: {
    address: `https://auth.openai.com/api/accounts/authorize?${new URLSearchParams({
      client_id: "dynamic_agent_client",
      agent_name_hint: "OpenCode Swarm",
      ext_agent_host_id: `urn:uuid:${CHATGPT}`,
      response_type: "code",
      redirect_uri: "http://127.0.0.1:51234/auth/callback",
      scope: "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
      resource: "https://api.openai.com/v1",
      state: secret("state"),
      nonce: secret("nonce"),
      code_challenge_method: "S256",
      code_challenge: secret("challenge"),
    })}`,
  },
}
/** Riley with machines on two computers, and a plan that isn't on both yet. */
const onTower = machines.filter(({ id }) => id !== GARAGE)
export const twoComputers: Record<string, unknown> = {
  ...riley,
  "GET /machines": machines.map((one) => (one.id === GARAGE ? one : { ...one, computer: TOWER })),
  "GET /claude-plans": claudePlans.map((plan) => ({ ...plan, machines: onTower.map(({ id, name }) => ({ id, name })) })),
}
const BOT_KEY = id(200)
const GENERAL = { id: "C0GREEN", name: "greenhouse" }
const slackBot: SlackBotPage = {
  manifest: {},
  machines: [{ id: id(201), name: "For the Slack bot", problem: null }],
  bot: {
    userId: id(202),
    teamName: "Greenhouse team",
    hasTokens: true,
    machineId: id(201),
    machineProblem: null,
    aiConnectionId: BOT_KEY,
    model: "mistral-large-latest",
    commands: "listed",
    allowedCommands: ["npm test", "npm run build"],
    workFor: null,
    allowFor: ["U0RILEY"],
    state: { connected: true, problem: null },
    channels: [
      {
        ...GENERAL,
        repositories: ["shop", "sensors", "website"].map((name, at) => ({ id: at + 1, name: `greenhouse-team/${name}`, private: true })),
        chosen: { settings: null, aiConnectionId: null, model: "", tokens: 412_300 },
      },
    ],
    code: "pull_requests",
    dailyTokens: 2_000_000,
    github: {
      name: "swarm-bot-4f21c8",
      owner: "greenhouse-team",
      hasKey: true,
      chooseAt: "https://github.com/apps/swarm-bot-4f21c8/installations/new",
      deleteAt: "https://github.com/organizations/greenhouse-team/settings/apps/swarm-bot-4f21c8/advanced",
    },
  },
}
const slackChannels: SlackChannel[] = [
  { ...GENERAL, on: true, problem: null },
  { id: "C0SENSOR", name: "sensors", on: false, problem: null },
]

export const alex: Record<string, unknown> = {
  ...both,
  "GET /status": status("alex", true),
  "GET /slack-bot": slackBot,
  "GET /slack-bot/channels": slackChannels,
  "GET /slack-bot/people": [
    { id: "U0ALEX", name: "Alex" },
    { id: "U0RILEY", name: "Riley" },
  ],
  "GET /slack-bot/ai-connections": {
    own: [{ id: BOT_KEY, name: "Key for Slack", provider: "compatible", address: "https://api.mistral.ai/v1", hasKey: true, device: null, createdAt: ago(3 * DAY) }],
    shared: null,
  } satisfies { own: AiConnection[]; shared: AgentModels | null },
  [`GET /slack-bot/ai-connections/${BOT_KEY}/models`]: [{ id: "mistral-large-latest", name: "Mistral Large" }],
}
