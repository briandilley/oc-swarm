// An agent asks its AI service nothing while its sandbox is gone. When someone loses access,
// their sandbox stops at once, and the server's word to stop the agent may take longer. The end
// of a command would look to the agent like any other, and it would go on.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Effect } from "effect"

import { resolvePath } from "./helper"
import { sandboxOf, WORKSPACE } from "./ids"

const LOOK_EVERY = 500
/** Someone who doesn't answer for this long counts as gone too. */
const LONGEST_LOOK = 20_000
/** The worker starts a sandbox again that crashed, which takes seconds. */
const LONGEST_ABSENCE = 120_000
const NOT_BACK = "Its sandbox can't start again: it wasn't back after two minutes. Send a prompt to try again."

/**
 * Comes before each request, also for titles, for summaries and after a failed one. The worker
 * lets nobody in from the moment it stops a sandbox, so before anything ends there.
 */
export const present: Plugin = {
  id: "swarm-present",
  effect: (context) => {
    const sandbox = sandboxOf(context.location.workspaceID)
    if (!sandbox) return Effect.void
    /** Shared by an agent and its subagents, or each would wait that long after the other. */
    let absent: { since: number; seen: number } | undefined
    const look = Effect.tryPromise((signal) => resolvePath(sandbox, WORKSPACE, signal)).pipe(
      Effect.timeout(LONGEST_LOOK),
      Effect.match({ onSuccess: () => true, onFailure: () => false }),
    )
    // Stopping the agent ends this as well.
    const wait = Effect.gen(function* () {
      while (true) {
        const begun = Date.now()
        if (yield* look) {
          absent = undefined
          return
        }
        // Nobody waited in between, so this is another time.
        if (!absent || begun - absent.seen > 10 * LOOK_EVERY) absent = { since: begun, seen: begun }
        absent.seen = Date.now()
        if (absent.seen - absent.since > LONGEST_ABSENCE) return yield* Effect.die(new Error(NOT_BACK))
        yield* Effect.sleep(LOOK_EVERY)
      }
    })
    return context.session.hook("model.request", () => wait)
  },
}
