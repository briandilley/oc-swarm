// A swarm that Alex just set up, for the pictures of each step: one host, one machine, and Riley as the second person.
// Codes, links and fingerprints look like real ones, and belong to nothing.

import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"

import type { FoundModels, Group, HostDetails, MachineSettings, ModelServer, Person, PhonesState, Status, UsageTotals } from "../src/api.ts"
import { agentText } from "./agent-text.ts"
import { ago, host, id, machineOn, model, server, status } from "./data.ts"

const URL = "https://192.168.1.20:8080"
const digest = (of: string) => createHash("sha256").update(`example of a ${of}`)
/** As the server makes them. */
const secret = (of: string) => digest(of).digest("base64url")
/** Begins like the one in the guides. */
const FINGERPRINT = `3f9a${digest("fingerprint").digest("hex").slice(4)}`

export const LINK = secret("link for the administrator")
export const HOST = id(90)
export const MACHINE = id(91)
export const RILEY = id(92)
export const MODEL_SERVER = id(93)
export const MODEL = id(94)
/** What OpenCode shows. */
export const DEVICE_CODE = "HKTR-WBNX"
const ALEX = id(95)
const TEAM = id(96)

const person = (id: string, username: string, administrator: boolean): Person => ({
  id,
  username,
  administrator,
  mayAddModels: administrator,
  mayHaveBots: false,
  active: administrator,
  linkExpiresAt: null,
})
const people = [person(ALEX, "alex", true), person(RILEY, "riley", false)]
const groups: Group[] = [{ id: TEAM, name: "Greenhouse team", members: people.map(({ id, username }) => ({ id, username })) }]

const joined: HostDetails = {
  ...host(90, "Linux tower", { processors: 24, cpu: 3, memory: [6, 64], disk: [210, 1024] }, []),
  backends: [
    {
      name: "docker",
      label: "Docker",
      systems: ["linux"],
      problem: "",
      warning: "",
      images: [],
      containers: true,
      leastMemoryMb: 64,
      networks: ["proxy", "normal"],
      normalNetworkProblem: "",
      normalNetworkWarning: "",
      proxyOnlyImages: [],
      deviceProblem: "",
      rootProblem: "",
      rootWarning: "",
    },
  ],
  unowned: { count: 0, diskBytes: 0, mark: "" },
}
/** Before anyone used its code. */
const added: HostDetails = {
  ...joined,
  joined: false,
  platform: "",
  workerVersion: "",
  lastSeenAt: null,
  tellsNetworks: null,
  reachesModels: null,
  tellsRoot: null,
  backends: [],
  online: false,
  usage: null,
}

/** Those that the server gives every new machine. */
const DESTINATIONS = [
  ...["github.com", "api.github.com", "codeload.github.com", "*.githubusercontent.com"],
  ...["gitlab.com", "bitbucket.org", "codeberg.org"],
  ...["github.com:22", "gitlab.com:22", "bitbucket.org:22", "codeberg.org:22"],
  ...["registry.npmjs.org", "registry.yarnpkg.com", "nodejs.org", "mise-versions.jdx.dev", "tuf-repo-cdn.sigstore.dev"],
  ...["pypi.org", "files.pythonhosted.org"],
  ...["crates.io", "index.crates.io", "static.crates.io", "proxy.golang.org", "sum.golang.org"],
  ...["rubygems.org", "index.rubygems.org", "repo.maven.apache.org", "repo1.maven.org"],
  ...["deb.debian.org", "security.debian.org", "archive.ubuntu.com", "security.ubuntu.com", "ports.ubuntu.com"],
  "dl-cdn.alpinelinux.org",
]
const SCRIPT = readFileSync(`${import.meta.dirname}/../../crates/server/src/setups/standard.sh`, "utf8")
/** Nobody has chosen anything for it yet. */
const machine: MachineSettings = {
  ...machineOn(HOST, MACHINE, "Linux containers", "docker"),
  backend: null,
  image: "",
  setup: { script: "", standard: { image: "debian:13", script: SCRIPT }, standardChanged: false, progress: null, usesEarlier: false, needsUpdate: false },
  network: null,
  publicInternet: false,
  destinations: DESTINATIONS,
  personSandboxes: 2,
  personRunning: 1,
  usage: { sandboxes: 0, running: 0, cpuMillis: 0, memoryBytes: 0, diskBytes: 0 },
  host: joined,
  access: [{ holder: `group-${TEAM}`, name: "Greenhouse team" }],
  people: people.map(({ id, username }) => ({ id, username, access: true, exception: false, sandboxes: 2, running: 1, takenSandboxes: 0, takenRunning: 0, botSandboxes: 0 })),
}

const modelServer: ModelServer = {
  ...server(93, {
    name: "Ollama in the office",
    address: "http://192.168.1.30:11434/",
    hostId: null,
    hostName: null,
    mostRequests: 1,
    models: [{ ...model(MODEL, "qwen3-coder:30b", "Qwen3 Coder 30B", "ollama", 131_072), access: people.map(({ id, username }) => ({ holder: `person-${id}`, name: username })) }],
  }),
  createdAt: ago(3),
}

const phones: PhonesState = {
  waits: null,
  certificate: {
    page: "http://192.168.1.20:28088/",
    name: `OpenCode Swarm for phones ${digest("name").digest("hex").slice(0, 8)}`,
    fingerprint: digest("certificate").digest("hex").toUpperCase().match(/../g)!.join(" "),
    isNew: false,
  },
  unencrypted: false,
}

const own = { fingerprint: FINGERPRINT, phones: true } as const
const join = `${URL} --fingerprint ${FINGERPRINT}`

/** Whoever opens the link of a new server. */
export const nobody: Record<string, unknown> = {
  "GET /status": { ...status("alex", true), ...own, setUp: false, user: null } satisfies Status,
  [`GET /setup/${LINK}`]: { username: null, startsOver: false },
}
export const alex: Record<string, unknown> = {
  "GET /status": { ...status("alex", true), ...own } satisfies Status,
  "GET /hosts": [],
  [`GET /hosts/${HOST}`]: added,
  [`GET /hosts/${HOST}/model-addresses`]: [],
  [`POST /hosts/${HOST}/code`]: { code: secret("code for a host"), install: "curl -fsSL https://ocswarm.com/install.sh | sh -s -- 0.1.0", command: `oc-swarm host ${join}`, fromSource: `./deploy/host ${join}`, byHand: `swarm-worker join ${join}` },
  [`GET /hosts/${HOST}/machines/${MACHINE}`]: machine,
  [`GET /hosts/${HOST}/machines/${MACHINE}/agent-text`]: agentText,
  "GET /people": people,
  "GET /groups": groups,
  [`GET /people/${RILEY}`]: people[1],
  [`GET /people/${RILEY}/shares`]: [],
  [`GET /people/${RILEY}/usage`]: { from: "2026-11-28", to: "2026-12-27", timeZone: "UTC", days: [], bots: [] } satisfies UsageTotals,
  [`POST /people/${RILEY}/link`]: { link: `${URL}/setup/${secret("link for riley")}` },
  "GET /model-servers": [],
  "GET /model-hosts": [],
  "GET /model-audiences": [
    ...people.map(({ id, username }) => ({ holder: `person-${id}`, name: username })),
    ...groups.map(({ id, name }) => ({ holder: `group-${id}`, name })),
  ],
  [`GET /model-servers/${MODEL_SERVER}`]: modelServer,
  [`GET /model-servers/${MODEL_SERVER}/found`]: { protocol: "ollama", models: [] } satisfies FoundModels,
}
export const riley: Record<string, unknown> = {
  "GET /status": { ...status("riley", false), ...own } satisfies Status,
  "GET /phones": phones,
}
