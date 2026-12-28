// The part of the plugin that runs in OpenCode's server, next to local sessions. It has the tools
// for local agents, which also work from OpenCode Mobile, and the sessions on machines. While nobody
// is signed in to a swarm, it adds nothing to local sessions.

import { Plugin } from "@opencode/plugin"

import { forPhones, load } from "./account.ts"
import { placeIn } from "./line.ts"
import { register as registerNative } from "./native.ts"
import { State } from "./native-session.ts"
import { register as registerForPhones } from "./phones.ts"
import { goBack } from "./reading.ts"
import { register as registerShared } from "./shared-models.ts"
import { Tools } from "./tools.ts"

/** How often to look whether the person signed in or out in a terminal, in milliseconds. */
const OFTEN = 3_000

export default Plugin.define({
  // The same as the terminal's part, which looks for it.
  id: "oc-swarm",
  async setup(context) {
    const over = new AbortController()
    if (forPhones) {
      await registerForPhones(context, over.signal)
      return () => over.abort()
    }
    // First, and it never fails. If anything here did, OpenCode would drop all of the plugin's hooks,
    // also those that keep what remote agents wrote away from local ones.
    const { problem, offer, refresh, choose, drop, follow } = await registerNative(context, over.signal)
    await registerShared(context, over.signal)
    let signedIn = Boolean(await load().catch(() => undefined))
    const available = () => signedIn
    const tools = new Tools(context, over.signal)
    await tools.register(available).catch((error) => console.error("swarm: tools", error))
    // Without this, the terminal says that this part is missing.
    const answer = async () =>
      context.rpc.register(State, {
        problem: async () => ({ problem }),
        offer: async (input) => {
          await offer((input as { model: string }).model)
          return {}
        },
        refresh: async () => {
          await refresh()
          return {}
        },
        choose: async (input) => {
          await choose(input as Parameters<typeof choose>[0])
          return {}
        },
        follow: async (input) => {
          await follow((input as { session: string }).session)
          return {}
        },
        drop: async (input) => drop(input as Parameters<typeof drop>[0]),
        plan: async (input) => {
          const plan = await tools.updates.of((input as { chat: string }).chat)
          return (plan ? { plan } : {}) as never
        },
        place: async (input) => placeIn((input as { session: string }).session),
        goBack: async (input) => {
          await goBack((input as { question: string }).question)
          return {}
        },
      })
    await answer().catch((error) => console.error("swarm: rpc", error))
    const timer = setInterval(async () => {
      const now = Boolean(await load().catch(() => undefined))
      if (now === signedIn || over.signal.aborted) return
      signedIn = now
      await context.tool.reload().catch(() => {})
    }, OFTEN)
    return () => {
      clearInterval(timer)
      over.abort()
    }
  },
})
