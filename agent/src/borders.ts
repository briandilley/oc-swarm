// Where the file tools of agents may go without asking. In a sandbox of its own, a session may
// go anywhere, because nothing else is there. In a shared one, its owner decides about
// everything outside the folder of the session.
//
// OpenCode asks about that too, but only compares names. So this also looks where links lead.
// It doesn't make a folder secure: a command can change a link right after that.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Effect, Schedule } from "effect"
import { posix } from "node:path"

import { foldersOf, resolvePath } from "./helper"
import { isIn, sandboxOf } from "./ids"
import { LONGEST_ABSENCE, LOOK_EVERY } from "./present"

/** What OpenCode calls leaving the folder. */
export const LEAVE_FOLDER = "external_directory"

/** The paths that a tool is about to use, as it got them. */
function pathsOf({ action, resources, metadata }: { action: string; resources: readonly string[]; metadata?: Record<string, unknown> }) {
  if (action === "read" || action === "edit") return resources
  // Those only name what they look for.
  if (action === "glob" || action === "grep") return [typeof metadata?.path === "string" ? metadata.path : "."]
  return []
}

const HOME = /^~(?=\/|$)/

/** The same path without the short name for the home folder. */
const withHome = async (sandbox: string, path: string) =>
  HOME.test(path) ? path.replace(HOME, (await foldersOf(sandbox)).home) : path

/**
 * What a tool gets, with the full names of home folders. OpenCode knows some of these only while
 * it is connected, so not after a restart, or after another session started in the sandbox.
 */
async function withHomes(sandbox: string, input: unknown) {
  if (typeof input !== "object" || input === null) return input
  const isShort = ([name, path]: [string, unknown]) =>
    ["path", "workdir"].includes(name) && typeof path === "string" && HOME.test(path)
  const short = Object.entries(input).filter(isShort)
  // OpenCode remembers things about this very object.
  if (!short.length) return input
  const full = short.map(async ([name, path]) => [name, await withHome(sandbox, path)] as const)
  return { ...input, ...Object.fromEntries(await Promise.all(full)) }
}

/** Which place a path names, and where that really is. */
async function follow(sandbox: string, directory: string, path: string) {
  const named = posix.resolve(directory, await withHome(sandbox, path))
  return { named, real: await resolvePath(sandbox, named) }
}

export const borders: Plugin = {
  id: "swarm-borders",
  effect: (context) =>
    Effect.gen(function* () {
      const { directory, workspaceID } = context.location
      const sandbox = sandboxOf(workspaceID)
      if (!sandbox) return
      /**
       * Works where nothing else is, which is only certain for the workspace itself. The sandbox may
       * have crashed since the agent's last request, and then this waits until it is back.
       */
      const isAlone = Effect.tryPromise(() => foldersOf(sandbox)).pipe(
        Effect.retry(Schedule.spaced(LOOK_EVERY)),
        Effect.timeout(LONGEST_ABSENCE),
        Effect.match({ onSuccess: ({ workspace }) => directory === workspace, onFailure: () => false }),
      )
      /** Calls of commands. Their owner sees and allows each as a whole. */
      const commands = new Set<string>()
      yield* context.tool.hook("execute.before", (event) =>
        Effect.promise(async () => {
          if (event.tool === "shell") commands.add(`${event.messageID} ${event.id}`)
          // Without an answer, the tool fails too, and says why.
          event.input = await withHomes(sandbox, event.input).catch(() => event.input)
        }),
      )
      yield* context.tool.hook("execute.after", ({ messageID, id }) =>
        Effect.sync(() => void commands.delete(`${messageID} ${id}`)),
      )
      yield* context.permission.hook("evaluate", (event) =>
        Effect.gen(function* () {
          const { sessionID, agent, action, source } = event
          if (event.effect === "deny") return
          if (action === LEAVE_FOLDER) {
            const isCommand = source && commands.has(`${source.messageID} ${source.id}`)
            if (isCommand || (yield* isAlone)) event.effect = "allow"
            return
          }
          const paths = pathsOf(event)
          if (!paths.length || (yield* isAlone)) return
          for (const path of paths) {
            const found = yield* Effect.promise(() => follow(sandbox, directory, path).catch(() => undefined))
            if (!found) {
              event.effect = "deny"
              event.message = `Nobody can tell where ${path} leads.`
              return
            }
            const { named, real } = found
            // OpenCode has asked about the name itself.
            if (real.path === named || isIn(directory, real.path)) continue
            const all = posix.join(real.folder ? real.path : posix.dirname(real.path), "*")
            const refused = yield* context.permission
              .assert({
                sessionID,
                ...(agent ? { agent } : {}),
                action: LEAVE_FOLDER,
                resources: [all],
                save: [all],
                ...(source ? { source } : {}),
              })
              .pipe(
                Effect.as(undefined),
                Effect.catch((error) => Effect.succeed(error.message)),
              )
            if (refused === undefined) continue
            event.effect = "deny"
            event.message = refused
            return
          }
        }),
      )
    }),
}
