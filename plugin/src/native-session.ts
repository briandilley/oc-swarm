// What both parts of the plugin know about a remote session that is a normal one in OpenCode.

import { createHash } from "node:crypto"
import { mkdir, readdir, readFile, realpath, writeFile } from "node:fs/promises"
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path"

import { Rpc } from "@opencode/plugin/rpc"

import { folder } from "./account.ts"
import type { OfBot } from "./bots.ts"
import { add, EMPTY, type Entry, type Message, wordsOf } from "./conversation.ts"
import { type Access, entries, Problem, questions, session } from "./server.ts"
import { inLine, visible } from "./text.ts"

export const PROVIDER = "swarm"

/** What `/btw` says, also if OpenCode's own command runs because it still starts the plugin. */
export const NO_ASIDE = "A side question can't reach the remote agent yet. Ask it here instead."

/** What a form says about the question that it asks for a remote agent. */
export type Asks = { question: string; remote: string }
/** What OpenCode keeps of a form that the plugin closed although nobody answered it. Without this, it looks like a refusal. */
export const UNANSWERED = "This closed without an answer."

/** What `/swarm` notes in a session: the remote one that it goes on with, or how to start one. With `bot`, that one belongs
 * to a bot of the person. */
export type Start = {
  remote?: string
  machine?: string
  sandbox?: string
  address?: string
  branch?: string
  gitAccount?: string
  bot?: OfBot
}

const ROOT = join(folder, "sessions")
/** Where OpenCode keeps the sessions on a machine. */
export const folderOf = (machine: string) => join(ROOT, agentOf(machine))
/**
 * What a machine is called there, also as an agent. The server keeps names apart that are the same
 * folder once they were made safe, such as `dev.one` and `dev-one`, or that are the same one for macOS,
 * which doesn't tell the ways to write an `é` apart. So any name that isn't plain gets a mark of its
 * own, after a dot, which no plain name has.
 */
export function agentOf(machine: string) {
  const plain = machine.replace(/[^A-Za-z0-9 _-]/g, "-")
  return plain === machine ? plain : `${plain}.${createHash("sha256").update(machine).digest("hex").slice(0, 12)}`
}

/**
 * Makes the folder of a machine, where agents of this computer may do nothing, and none of these MCP
 * servers start. OpenCode starts those in the person's settings before it asks any plugin, but not if
 * the folder has settings that turn them off.
 */
export async function prepareFolder(machine: string, servers: string[]) {
  const file = join(folderOf(machine), "opencode.json")
  await mkdir(folderOf(machine), { recursive: true, mode: 0o700 })
  const before = await readFile(file, "utf8").catch(() => "")
  let known: string[] = []
  try {
    known = Object.keys(JSON.parse(before).mcp.servers)
  } catch {
    // There is none yet, or it isn't ours any more.
  }
  // Only the names are here, because the rest can have secrets.
  const off = { type: "local", command: ["none"], disabled: true }
  const names = [...new Set([...known, ...servers])].sort()
  const settings = {
    // Holds even if this plugin is missing or can't start.
    permissions: [{ action: "*", resource: "*", effect: "deny" }],
    mcp: { servers: Object.fromEntries(names.map((name) => [name, off])) },
  }
  const now = `${JSON.stringify(settings, null, 2)}\n`
  if (now !== before) await writeFile(file, now, { mode: 0o600 })
}

/**
 * Where a path really is: without links, and with the letters that it has there, because macOS takes any. Of one that
 * isn't there yet, this goes for the part that is.
 */
const placeOf = (path: string): Promise<string> =>
  realpath(path).catch(async () => (dirname(path) === path ? path : join(await placeOf(dirname(path)), basename(path))))

/** The name of the machine that a folder belongs to, if it is one of those. */
export async function machineAt(directory: string) {
  const from = relative(await placeOf(ROOT), await placeOf(resolve(directory)))
  return from && !from.startsWith("..") && !isAbsolute(from) ? from.split(sep)[0] : undefined
}

/** Whether anyone opened a session on a machine here. */
export const hasMachines = () =>
  readdir(ROOT).then(
    (names) => names.length > 0,
    (error) => error.code !== "ENOENT",
  )

/** How `/swarm-stop` begins its answer if the agent was at work. */
export const YOU_STOPPED = "You stopped the agent."
/** How everything begins that a session says about a stop that got lost with the connection. */
export const YOUR_STOP = "Your stop"
/** What it says until the server has heard of it. */
export const NOT_YET = `${YOUR_STOP} hasn't reached the server yet, so the agent may still be working. This keeps trying.`

const ELSEWHERE = Buffer.from("This file is on the machine. OpenCode has no copy of it here.").toString("base64")
/** What OpenCode shows and keeps in place of a file. */
export const instead = (name: string, mention?: object) => ({
  name,
  uri: `data:text/plain;base64,${ELSEWHERE}`,
  ...(mention && { mention }),
})

type FromRemote = { id: string; text: string; message?: Message | null; files?: { name: string }[] }
/** OpenCode shows every prompt as the person's, so one from another agent says that it isn't. */
export function sayWho(prompt: Pick<FromRemote, "id" | "text" | "message">) {
  const { text, from } = wordsOf(prompt)
  return from === undefined ? text : `From the agent for “${inLine(from)}”, not from you:\n\n${visible(text)}`
}

/** The ID of a message in OpenCode, which is there only once. */
export const messageId = (from: string) => `msg_${createHash("sha256").update(from).digest("hex").slice(0, 26)}`

/** A prompt from a remote session, for the local one. The ID has it there once. */
export const repeated = (local: string, { id, files, ...prompt }: FromRemote) => ({
  sessionID: local,
  id: messageId(`${local}/${id}`),
  text: sayWho({ id, ...prompt }),
  ...(files?.length && { files: files.map(({ name }) => instead(name)) }),
  metadata: { swarm: { entry: id } },
})

/** What a remote session has after an entry right now. */
export async function entriesAfter(access: Access, remote: string, seen: number, left: AbortSignal): Promise<Entry[]> {
  const over = new AbortController()
  const found: Entry[] = []
  try {
    for await (const lines of await entries(
      access,
      remote,
      seen,
      AbortSignal.any([over.signal, left, AbortSignal.timeout(30_000)]),
    ))
      for (const line of lines as Entry[]) {
        if (line.type === "ready") return found
        found.push(line)
      }
  } finally {
    over.abort()
  }
  return found
}

/** Whether an agent still waits for an answer to this. The server lists everything that waits, but not of bots. Their
 * conversations say it. */
export async function stillAsks(access: Access, remote: string, question: string, left: AbortSignal) {
  if ((await questions(access, left)).some(({ id, sessionId }) => sessionId === remote && id === question)) return true
  const now = await session(access, remote).catch((error) => {
    if (!(error instanceof Problem) || error.status !== 404) throw error
  })
  if (!now?.bot || now.answered.some(({ id }) => id === question)) return false
  const { items } = add(EMPTY, await entriesAfter(access, remote, 0, left))
  return items.some((item) => item.kind === "question" && item.id === question && !item.settled)
}

/** What the terminal's part of the plugin asks the one in OpenCode's server. */
export const State = Rpc.define({
  id: "oc-swarm",
  methods: {
    /** What this version of OpenCode can't do, or nothing. */
    problem: {
      input: { type: "object", additionalProperties: false },
      output: {
        type: "object",
        properties: { problem: { type: "string" } },
        required: ["problem"],
        additionalProperties: false,
      },
    },
    /** Adds a model in the folder of a machine. */
    offer: {
      input: {
        type: "object",
        properties: { model: { type: "string" } },
        required: ["model"],
        additionalProperties: false,
      },
      output: { type: "object", additionalProperties: false },
    },
    /** Asks which models the machine can use now, and says whether `/models` has any of them. */
    refresh: {
      input: { type: "object", additionalProperties: false },
      output: {
        type: "object",
        properties: { lists: { type: "boolean" } },
        required: ["lists"],
        additionalProperties: false,
      },
    },
    /** The plan for several agents that a chat proposed, if one waits or runs. */
    plan: {
      input: {
        type: "object",
        properties: { chat: { type: "string" } },
        required: ["chat"],
        additionalProperties: false,
      },
      output: { type: "object", properties: { plan: { type: "object" } }, additionalProperties: false },
    },
    /** The person chose this model for the next prompt of a session, in OpenCode's own list or with `/swarm-model`. */
    choose: {
      input: {
        type: "object",
        properties: { session: { type: "string" }, model: { type: "string" } },
        required: ["session", "model"],
        additionalProperties: false,
      },
      output: { type: "object", additionalProperties: false },
    },
    /** The person opened a remote session as this one, so it shows everything from now on. */
    follow: {
      input: {
        type: "object",
        properties: { session: { type: "string" } },
        required: ["session"],
        additionalProperties: false,
      },
      output: { type: "object", additionalProperties: false },
    },
    /** Reads files that were dropped on the prompt of a session. */
    drop: {
      input: {
        type: "object",
        properties: { session: { type: "string" }, pasted: { type: "string" }, prompt: { type: "string" } },
        required: ["session", "pasted", "prompt"],
        additionalProperties: false,
      },
      output: {
        type: "object",
        // What stands for them in the prompt, or nothing if these aren't files.
        properties: {
          labels: { type: "string" },
          paths: { type: "array", items: { type: "string" } },
          problem: { type: "string" },
        },
        additionalProperties: false,
      },
    },
    /** Someone closed the page with all of a long question, and didn't answer it. */
    goBack: {
      input: {
        type: "object",
        properties: { question: { type: "string" } },
        required: ["question"],
        additionalProperties: false,
      },
      output: { type: "object", additionalProperties: false },
    },
    /** Where a session is in line for a shared model, or 0 if it doesn't wait, and whether only its
     * owner's own limit is why. */
    place: {
      input: {
        type: "object",
        properties: { session: { type: "string" } },
        required: ["session"],
        additionalProperties: false,
      },
      output: {
        type: "object",
        properties: { place: { type: "number" }, limited: { type: "boolean" } },
        required: ["place", "limited"],
        additionalProperties: false,
      },
    },
  },
  events: {},
})
