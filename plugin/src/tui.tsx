// The swarm inside OpenCode's terminal interface. It only does something when asked:
// starting OpenCode reads no files and contacts no server.

import { Plugin } from "@opencode/plugin/tui"
import { Show } from "solid-js"

import { NewSessionPage, SessionPage } from "./session.tsx"
import { Sessions } from "./sessions.tsx"
import { ID, SESSIONS, Swarm } from "./swarm.ts"

export default Plugin.define({
  id: ID,
  setup(context) {
    const swarm = new Swarm(context)
    const { router, slot } = context.ui
    const added = [
      router.register({ name: SESSIONS, render: () => <Sessions swarm={swarm} /> }),
      router.register({ name: "new", render: () => <NewSessionPage swarm={swarm} /> }),
      router.register({
        name: "session",
        // Another session is another page, and shares nothing with the one before.
        render: ({ data }) => (
          <Show when={data?.id} keyed>
            {(id: string) => <SessionPage swarm={swarm} id={id} />}
          </Show>
        ),
      }),
      slot({
        append: "session.panel",
        render: (panel) => (
          <Show when={panel.name === SESSIONS}>
            <Sessions swarm={swarm} panel={panel} />
          </Show>
        ),
      }),
    ]
    context.keymap.layer(() => ({
      mode: "global",
      commands: [
        {
          id: "oc-swarm.open",
          title: "Open the swarm",
          description: "Your remote sessions",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm" },
          run: swarm.open,
        },
        {
          id: "oc-swarm.start",
          title: "Start a remote session",
          description: "Have an agent work on one of your machines",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-new" },
          run: swarm.start,
        },
        {
          id: "oc-swarm.sign-out",
          title: "Sign out of the swarm",
          description: "End this device's access to the swarm",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-sign-out" },
          run: swarm.signOut,
        },
      ],
    }))
    return () => {
      swarm.stop()
      for (const remove of added) remove()
    }
  },
})
