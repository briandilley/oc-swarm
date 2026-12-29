// Takes keys and logins out of what the server hears, and nothing else. A key can be an ordinary word,
// because services that need none accept any. Then the names of our own fields, types and IDs have to
// stay as they are, or the server wouldn't understand the message any more.

import type { Changes } from "./changes"
import type { ChatGPTPlan } from "./chatgpt"
import type { Plan } from "./claude"
import type { Known, Line, Stopped } from "./sessions"
import { TOOLS } from "./settings"
import type { Portion } from "./usage"

/** Everything that the server hears. */
export type Said =
  | Line
  | Plan
  | ChatGPTPlan
  | Changes
  | Stopped
  | Portion
  | { type: "alive" }
  | { sessions: Known[] }
  | { claude: boolean; claudePlans: string[]; chatgpt: string[] }
  | { confirmed: boolean }
  | { address: string }
  | { problem?: string }

/** The names of all fields in there, except in what an agent wrote and where the names are IDs. */
type Names<T> = T extends readonly (infer One)[]
  ? Names<One>
  : T extends object
    ? { [K in keyof T]-?: K | (K extends "input" | "counted" ? never : Names<T[K]>) }[keyof T]
    : never
type Types<T> = T extends { type: infer Type extends string } ? Type : never

/** What a field has. Whatever it is, a key in there can only stay if it is one of our own words. */
type Form =
  /** Free text, or something that never looks like a key. Also what holds other fields of ours. */
  | "text"
  /** One of our own words. Any other is cleaned like a text. */
  | "word"
  /** Chosen by OpenCode or the server, and in part by AI services. We put a word before some. */
  | "id"
  /** A model that the server named. Any other is cleaned. */
  | "model"
  /** Everything in it comes from an agent, also the names of fields. */
  | "free"

/**
 * A new field doesn't compile without a form here. If one is missing anyway, it counts as "free", which
 * can damage it but never shows a key.
 */
const FIELDS: Record<Names<Said>, Form> = {
  type: "word",
  name: "word",
  id: "id",
  follows: "id",
  model: "model",
  input: "free",
  ...all("text", [
    "added", "address", "after", "answer", "at", "bytes", "cacheRead", "cacheWrite", "call", "chatgpt", "claude",
    "claudePlans", "command", "commands", "confirmed", "connection", "cost", "counted", "created", "daemon", "device",
    "failed", "files", "folder", "from", "helping", "ids", "ignored", "kind", "last", "limited", "limitedUntil", "login",
    "message", "missing", "models", "more", "n", "note", "onPurpose", "outOfMemory", "output", "patch", "path", "picture",
    "pictures", "plan", "problem", "reason", "reasoning", "removed", "result", "sandbox", "server", "session", "sessions",
    "signedIn", "similar", "stopped", "subagent", "text", "texts", "title", "to", "tool", "tools", "unfinished", "updated",
    "used", "worked", "working",
  ]),
}

function all<Name extends string>(form: Form, names: Name[]) {
  return Object.fromEntries(names.map((name) => [name, form])) as Record<Name, Form>
}

/** The same for types. */
const TYPES: Record<Types<Said>, true> = {
  alive: true, asking: true, asks: true, call: true, "call-over": true, calling: true, commands: true, copied: true,
  dropped: true, ended: true, helping: true, input: true, lost: true, more: true, plan: true, prompt: true,
  restarted: true, result: true, retry: true, settled: true, started: true, synced: true, text: true, thinking: true,
  title: true, tool: true, used: true, writing: true,
}
/** Also the tools that every agent has, because pages show each in its own way. */
const WORDS = new Set([...Object.keys(TYPES), ...TOOLS, "shell"])

/** Before the IDs of texts, see `textID`. */
const OUR_START = /^(?:text|thinking)-(?=msg_)/

export class Cleaning {
  constructor(
    /** Removes keys and logins from a text. */
    private readonly redact: (text: string) => string,
    /** Whether the server named this model. */
    private readonly isModel: (id: string) => boolean,
  ) {}

  /** What to send instead. Models can write half a character, and cutting a text can leave one. The
   * server can't read that, so it is replaced everywhere. */
  clean = (said: Said): unknown => {
    if (!("type" in said) || said.type !== "call") return this.fields(said)
    // These come from the server itself, and it has to find the tool again.
    const { device, server, tool, name } = said
    return { ...(this.fields(said) as object), device, server, tool, name }
  }

  /** Whether something that an agent wrote has a key or a login in it. */
  finds = (input: unknown) => {
    let found = false
    this.free(input, (text) => {
      found ||= this.redact(text) !== text
      return text
    })
    return found
  }

  private text = (text: string) => this.redact(text.toWellFormed())

  private fields = (value: unknown): unknown => {
    if (typeof value === "string") return this.text(value)
    if (Array.isArray(value)) return value.map(this.fields)
    if (typeof value !== "object" || value === null) return value
    const entries = Object.entries(value).map(([name, one]) => {
      const form = Object.hasOwn(FIELDS, name) ? FIELDS[name as keyof typeof FIELDS] : undefined
      return form ? [name, this.field(form, one)] : [this.text(name), this.free(one)]
    })
    return Object.fromEntries(entries)
  }

  private field(form: Form, value: unknown): unknown {
    if (form === "free") return this.free(value)
    if (form === "id" && Array.isArray(value)) return value.map((one) => this.field(form, one))
    if (typeof value !== "string" || form === "text") return this.fields(value)
    if ((form === "word" && WORDS.has(value)) || (form === "model" && this.isModel(value))) return value
    const start = (form === "id" && OUR_START.exec(value)?.[0]) || ""
    return start + this.text(value.slice(start.length))
  }

  /** A key can also be a number, or the name of a field. */
  private free = (value: unknown, clean = this.text): unknown => {
    if (typeof value === "string") return clean(value)
    if (typeof value === "number") return clean(String(value)) === String(value) ? value : clean(String(value))
    if (Array.isArray(value)) return value.map((one) => this.free(one, clean))
    if (typeof value !== "object" || value === null) return value
    return Object.fromEntries(Object.entries(value).map(([name, one]) => [clean(name), this.free(one, clean)]))
  }
}
