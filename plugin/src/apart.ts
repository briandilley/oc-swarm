// Keeps the agents of this computer out of remote sessions. OpenCode has tools with which an agent can work with other
// sessions, and lets scripts of an agent call its API. Both ask a plugin first. What the person does in a terminal, on
// a phone or in another client doesn't, and neither do our own tools.

import type { Plugin } from "@opencode/plugin"
import { homedir } from "node:os"
import { resolve } from "node:path"

import { hasMachines, machineAt } from "./native-session.ts"

type Context = Plugin.Context

export const NOT_YOURS =
  "Agents of this computer can't use a remote session this way: use the remote_… tools if you have them, or let the person do it themselves."
export const UNSURE =
  "OpenCode Swarm can't tell whether this reaches a remote session, so it's refused: use one of OpenCode's own tools for it, or let the person do it themselves."

/** The permission for calls of OpenCode's API. OpenCode 2.6.7 doesn't have it. */
const API = "opencode_api"
const ONE = "[^/]+"
const any = (...routes: string[]) => new RegExp(`^/api/(${routes.join("|")})$`)
/** What OpenCode 2.7.0 has in its API for agents that is about no session, whatever is sent there. */
const NO_SESSION = any(
  `info|agent|agent/${ONE}|command|skill|model|model/default|provider|provider/${ONE}|reference|mcp|mcp/resource`,
  `plugin|plugin/check|project|project/${ONE}|worktree|worktree/refresh|vcs|vcs/(base|branch|diff|init|status)`,
  `location|location/reload|experimental/usage/limits|experimental/mcp/${ONE}/(connect|disconnect)`,
  `experimental/job|experimental/job/${ONE}/cancel|experimental/blob|experimental/blob/${ONE}|experimental/blob/${ONE}/content`,
  `experimental/generate/(decisions|image|speech|text|transcription|video)|experimental/generate/video/${ONE}`,
)
/** Lists, which only have what the call itself names. The list of sessions also has the titles of remote ones. */
const LISTS = any(`session|session/active|form|permission/request|experimental/automation|experimental/automation/${ONE}`)
/** These can be about a session that only what is sent there names. */
const NAMES_ONE = any("session|experimental/automation")
/** What one session has. What is sent there is about no other, so it may be too long to see all of it. */
const OF_ONE = any(
  `session/${ONE}|session/${ONE}/(agent|command|compact|context|diff|fork|form|generate|inbox|interrupt|message|model|permission|prompt|synthetic)`,
  `session/${ONE}/(form|inbox|message|permission)/${ONE}|session/${ONE}/form/${ONE}/reply|experimental/session/${ONE}/wait`,
)

/**
 * What can be the ID of a session that OpenCode made: `ses_` and 26 letters. A program can choose any other for its own,
 * so all texts that begin like one are looked up, also the whole content of a file. But if that fails for one that isn't
 * like this, it's no reason to refuse the file.
 */
const LIKE_AN_ID = /^ses\S{0,200}$/

/** Every text in what a tool was given, or in what it asks for. */
const textsIn = (value: unknown): string[] => {
  if (typeof value === "string") return [value]
  if (!value || typeof value !== "object" || ArrayBuffer.isView(value)) return []
  return Object.values(value).flatMap(textsIn)
}

/** What a call of the API says about itself. OpenCode shows only the beginning of what is sent there. */
export function callOf(resource: string, input: { url?: string; directory?: string; body?: string }) {
  const [, method = "", path = ""] = /^([A-Z]+) (\/.*)$/.exec(resource) ?? []
  const { searchParams } = new URL(input.url ?? "", "opencode:///")
  let sent: unknown
  try {
    sent = JSON.parse(input.body ?? "")
  } catch {
    // It isn't JSON, or there is more of it.
  }
  const parts = path.split("/").map(decodeURIComponent)
  const isWhole = input.body === undefined || sent !== undefined
  return {
    parts,
    texts: [...parts, ...searchParams.values(), ...textsIn(sent), ...textsIn(input.directory)],
    /** Whether `texts` has every session that this can be about. */
    isPlain: NO_SESSION.test(path) || (method === "GET" ? LISTS.test(path) : NAMES_ONE.test(path) && sent !== undefined),
    /** The same, if `parts` names one. */
    isPlainForOne: isWhole || OF_ONE.test(path),
  }
}

/** `isRemote` says it for one session, and rejects if there is none with this ID. */
export function keepApart({ location, tool }: Context, isRemote: (id: string) => Promise<boolean>) {
  /** Which of these texts are sessions. Without an answer, what can be one counts as remote. */
  const sessionsIn = async (texts: string[]) => {
    const [remote, others] = [new Set<string>(), new Set<string>()]
    // Any text that begins like this can be the ID of one.
    const ids = new Set(texts.map((text) => text.trim()).filter((text) => text.startsWith("ses") && text !== "session"))
    for (const id of ids)
      try {
        ;((await isRemote(id)) ? remote : others).add(id)
      } catch (error) {
        const isGone = (error as { _tag?: string } | undefined)?._tag === "SessionNotFoundError"
        if (!isGone) {
          if (LIKE_AN_ID.test(id)) remote.add(id)
        }
        // Then OpenCode says so itself.
        else if (id.startsWith("ses_")) others.add(id)
      }
    return { remote, others }
  }
  /** Whether one of these is the folder of a machine, where only remote sessions are. */
  const hasMachine = async (texts: readonly string[]) => {
    const paths = texts.map((text) => text.trim().replace(/^~(?=\/|$)/, homedir())).filter((text) => text.length < LONGEST_PATH)
    return (await Promise.all(paths.map((path) => machineAt(resolve(location.directory, path))))).some((name) => name !== undefined)
  }

  /** Why a call of the API can't go on, if it can't. */
  const whyNot = async (resources: readonly string[], input: object) => {
    const calls = resources.map((resource) => callOf(resource, input))
    for (const { parts, texts, isPlain, isPlainForOne } of calls) {
      const { remote, others } = await sessionsIn(texts)
      if (remote.size || (await hasMachine(texts))) return NOT_YOURS
      if (!isPlain && !(isPlainForOne && parts.some((part) => others.has(part)))) return UNSURE
    }
    return calls.length ? undefined : UNSURE
  }

  return {
    /** Every tool of an agent, also those that its scripts use. */
    before: () =>
      tool.hook("execute.before", async ({ info, input }) => {
        const texts = textsIn(input)
        if ((await sessionsIn(texts)).remote.size || (isOwn(info) && (await hasMachine(texts)))) throw new Error(NOT_YOURS)
      }),
    /** OpenCode can search all sessions, if someone turned that on. */
    after: () =>
      tool.hook("execute.after", async (event) => {
        if (event.status !== "completed" || !isOwn(event.info)) return
        const { output, content } = event.result
        const { remote } = await sessionsIn(textsIn(output === undefined ? textsOf(content) : output))
        if (!remote.size) return
        const left = without(output ?? {}, remote) ?? {}
        event.result = { ...event.result, output: left, content: [{ type: "text", text: JSON.stringify(left) }] } as typeof event.result
      }),
    /** Why something that an agent asks for can't be, if it can't. */
    refusal: async ({ action, resources, metadata }: Asked) => {
      if (action === API) {
        const why = await whyNot(resources, (metadata?.input ?? {}) as object).catch(() => UNSURE)
        // Whoever never opened a remote session has none that this could be about.
        return why === UNSURE && !(await hasMachines()) ? undefined : why
      }
      const isThere = action.startsWith("opencode_session_") && (await hasMachine(resources))
      return isThere || (await sessionsIn([...resources, ...textsIn(metadata?.input)])).remote.size ? NOT_YOURS : undefined
    },
  }
}

type Asked = { action: string; resources: readonly string[]; metadata?: Record<string, unknown> }
const LONGEST_PATH = 4_096

/** Whether it is one of the tools with which OpenCode manages itself. */
const isOwn = (info: { options?: { namespace?: string } } | undefined) => info?.options?.namespace?.startsWith("opencode") ?? false

/** What a tool says as text, where a session can be anywhere in it. */
const textsOf = (content: unknown) => textsIn(content).flatMap((text) => text.match(/ses_\w+/g) ?? [])

/** Leaves out everything that is about one of these sessions. */
function without(value: unknown, sessions: Set<string>): unknown {
  if (typeof value === "string") return sessions.has(value) ? undefined : value
  if (!value || typeof value !== "object") return value
  if (Array.isArray(value)) return value.map((one) => without(one, sessions)).filter((one) => one !== undefined)
  if (Object.values(value).some((one) => typeof one === "string" && sessions.has(one))) return undefined
  return Object.fromEntries(Object.entries(value).map(([key, one]) => [key, without(one, sessions)]))
}
