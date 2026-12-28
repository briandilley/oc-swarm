// Where the file tools of agents may go without asking. In a sandbox of its own, a session may
// go anywhere, because nothing else is there. In a shared one, its owner decides about
// everything outside the folder of the session.
//
// OpenCode asks about that too, but only compares names. So this also looks where links lead.
// It doesn't make a folder secure: a command can change a link right after that.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Effect } from "effect"
import { posix } from "node:path"

import { foldersOf, resolvePath } from "./helper"
import { folderOf, isIn, sandboxOf } from "./ids"

/** What OpenCode calls leaving the folder. */
export const LEAVE_FOLDER = "external_directory"

/** The paths that a tool is about to use, as it got them. */
function pathsOf({ action, resources, metadata }: { action: string; resources: readonly string[]; metadata?: Record<string, unknown> }) {
  if (action === "read" || action === "edit") return resources
  // Those only name what they look for.
  if (action === "glob" || action === "grep") return [typeof metadata?.path === "string" ? metadata.path : "."]
  return []
}

/** Which place a path names, and where that really is. */
async function follow(sandbox: string, directory: string, path: string) {
  const home = /^~(?=\/|$)/
  const full = home.test(path) ? path.replace(home, (await foldersOf(sandbox)).home) : path
  const named = posix.resolve(directory, full)
  return { named, real: await resolvePath(sandbox, named) }
}

export const borders: Plugin = {
  id: "swarm-borders",
  effect: (context) =>
    Effect.gen(function* () {
      const { directory, workspaceID } = context.location
      const sandbox = sandboxOf(workspaceID)
      if (!sandbox) return
      /** Works where nothing else is. */
      const alone = !folderOf(directory)
      /** Calls of commands. Their owner sees and allows each as a whole. */
      const commands = new Set<string>()
      yield* context.tool.hook("execute.before", ({ tool, messageID, id }) =>
        Effect.sync(() => void (tool === "shell" && commands.add(`${messageID} ${id}`))),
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
            if (alone || isCommand) event.effect = "allow"
            return
          }
          if (alone) return
          for (const path of pathsOf(event)) {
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
