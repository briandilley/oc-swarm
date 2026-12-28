// The swarm inside OpenCode's terminal interface. By itself it only asks from time to time
// whether an agent waits for the person, and only once OpenCode runs and they signed in.

import { Plugin } from "@opencode/plugin/tui"
import { Show } from "solid-js"

import { ChangesPage } from "./changes.tsx"
import { Banner } from "./banner.tsx"
import { NewSessionPage, SessionPage } from "./session.tsx"
import { Sessions } from "./sessions.tsx"
import { ANSWER, ID, SESSIONS, Swarm } from "./swarm.ts"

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
            {(id: string) => <SessionPage swarm={swarm} id={id} question={data?.question ?? ""} time={data?.time} />}
          </Show>
        ),
      }),
      router.register({
        name: "changes",
        render: ({ data }) => (
          <Show when={data?.id} keyed>
            {(id: string) => <ChangesPage swarm={swarm} id={id} />}
          </Show>
        ),
      }),
      slot({ append: "app", render: () => <Banner swarm={swarm} /> }),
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
          id: "oc-swarm.add-account",
          title: "Copy an API key to the swarm",
          description: "Let remote agents use an account that you saved here",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-add-account" },
          run: swarm.addAccount,
        },
        {
          id: ANSWER,
          title: "Answer a remote agent",
          description: "See what an agent asks before it does it",
          group: "Swarm",
          bind: "ctrl+y",
          palette: true,
          slash: { name: "swarm-answer" },
          // The key belongs to others while nothing waits.
          run: (_input, event) => (event && !swarm.asking().length ? false : void swarm.answerNext()),
        },
        {
          id: "oc-swarm.share",
          title: "Share MCP servers with remote agents",
          description: "Let them use tools on this computer, such as a browser",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-share" },
          run: swarm.share,
        },
        {
          id: "oc-swarm.chatgpt",
          title: "Sign in to ChatGPT for remote agents",
          description: "Let agents on your machines use your own ChatGPT plan",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-chatgpt" },
          run: swarm.chatgpt,
        },
        swarm.ports.command,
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
    swarm.begins()
    return () => {
      swarm.stop()
      for (const remove of added) remove()
    }
  },
})
