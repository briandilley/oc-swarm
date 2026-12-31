// The swarm inside OpenCode's terminal interface. By itself it only asks from time to time
// whether an agent waits for the person, and only once OpenCode runs and they signed in.

import { Plugin } from "@opencode/plugin/tui"
import { Show } from "solid-js"

import { Agents, AgentsPanel } from "./agents.tsx"
import { ChangesPage } from "./changes.tsx"
import { Asleep } from "./asleep.tsx"
import { Banner } from "./banner.tsx"
import { onChoice } from "./choosing.ts"
import { askForServer } from "./connect.tsx"
import { askHow, askToRead } from "./how.tsx"
import { NO_ASIDE } from "./native-session.ts"
import { NotJoined } from "./not-joined.tsx"
import { PlanPage } from "./plan.tsx"
import { QuestionPage } from "./question-page.tsx"
import { Sessions } from "./sessions.tsx"
import { AGENTS, ANSWER, HOW, ID, SESSIONS, Swarm } from "./swarm.ts"
import { Turn } from "./turn.tsx"

const FORMS_EVERY = 1_000

export default Plugin.define({
  id: ID,
  setup(context) {
    const swarm = new Swarm(context, { askForServer, askHow, askToRead })
    const { router, slot } = context.ui
    const added = [
      router.register({ name: SESSIONS, render: () => <Sessions swarm={swarm} /> }),
      router.register({
        name: "question",
        render: ({ data }) => (
          <Show when={data?.question} keyed>
            {(question: string) => (
              <QuestionPage swarm={swarm} id={data!.id!} question={question} local={data!.local!} />
            )}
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
      router.register({
        name: "plan",
        render: ({ data }) => (
          <Show when={data?.plan} keyed>
            {(id: string) => <PlanPage swarm={swarm} id={id} />}
          </Show>
        ),
      }),
      slot({ append: "session.composer.top", render: (session) => <Turn swarm={swarm} session={session.sessionID} /> }),
      slot({ append: "home.footer", render: () => <NotJoined swarm={swarm} /> }),
      slot({ append: "app", render: () => <Banner swarm={swarm} /> }),
      slot({ append: "session.composer.top", render: () => <Asleep swarm={swarm} /> }),
      slot({
        append: "session.composer.top",
        render: ({ sessionID }) => <Agents swarm={swarm} chat={swarm.native() ? "" : sessionID} />,
      }),
      slot({
        append: "session.panel",
        render: (panel) => (
          <Show when={panel.name === AGENTS}>
            <AgentsPanel swarm={swarm} panel={panel} />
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
          title: "Work with a remote agent",
          description: "Choose a machine or a remote session",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm", aliases: ["swarm-new"] },
          run: swarm.open,
        },
        {
          id: "oc-swarm.list",
          title: "List your remote sessions",
          description: "Stays open beside your chat and updates by itself",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-list" },
          run: swarm.openList,
        },
        {
          id: "oc-swarm.details",
          title: "Details of this remote session",
          description: "Its state, repository, model and use, and where it is on the web",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-details" },
          run: swarm.details,
        },
        {
          id: "oc-swarm.model",
          title: "Change the model of this remote session",
          description: "Also to one that isn't in /models, by typing its name",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-model" },
          run: swarm.changeModel,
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
          run: (_input, event) => (event && !swarm.asking().length && !swarm.unseen().length ? false : void swarm.answerNext()),
        },
        {
          id: HOW.id,
          title: "Choose whether this agent asks first",
          description: "Or how all your new sessions work",
          group: "Swarm",
          bind: "<leader>h",
          palette: true,
          slash: { name: "swarm-without-asking" },
          // The key does nothing for someone without a swarm.
          run: (_input, event) => (event && swarm.isOutside() ? false : void swarm.how()),
        },
        {
          id: "oc-swarm.plans",
          title: "Read a plan for several agents",
          description: "Approve what your agent wants remote agents to do",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-plan" },
          run: swarm.plans,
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
        {
          id: "oc-swarm.claude",
          title: "Sign in to Claude for remote agents",
          description: "Let agents on your machines use your own Claude plan",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-claude" },
          run: swarm.claude,
        },
        {
          id: "oc-swarm.github",
          title: "Connect GitHub for remote agents",
          description: "Let git and gh in your sandboxes use your accounts at GitHub",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-github" },
          run: swarm.github,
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
    // What OpenCode would do with a session on this computer. The IDs are OpenCode's own.
    const explain = (id: string, title: string, message: string, slash: string, takesText?: true) => ({
      id,
      title,
      group: "Session",
      palette: true as const,
      // Without this, a command with something after it would go to the remote agent as a prompt.
      slash: { name: slash, ...(takesText && { arguments: takesText }) },
      run: () => context.ui.toast.show({ message, duration: 8_000 }),
    })
    const choice = onChoice(context, swarm.choose)
    // OpenCode would look for the machine's agent on this computer, and say that it isn't there.
    const anew = (id: string, title: string, slash: string, before = () => {}) => ({
      id,
      title,
      group: "Session",
      palette: true as const,
      slash: { name: slash },
      run: () => {
        before()
        router.navigate({ type: "home" })
        context.ui.dialog.clear()
      },
    })
    context.keymap.layer(() => ({
      mode: "global",
      priority: 100,
      commands: swarm.native()
        ? [
            anew("session.new", "New session on this computer", "new"),
            anew("session.clear", "Clear session", "clear", () => void context.ui.tabs.close()),
            explain("session.undo", "Undo", "The remote agent can't undo yet. Ask it to take its change back.", "undo"),
            explain("session.compact", "Compact", "The remote agent shortens its own memory when it has to. Just go on.", "compact"),
            explain("session.aside", "Side question", NO_ASIDE, "btw", true),
            explain("session.fork", "Fork", "A remote session can't be copied yet. Run /swarm to start another one.", "fork"),
            explain("session.cd", "Change folder", "This session stays on its machine. Run /new to work on this computer.", "cd", true),
            explain("session.move", "Worktrees", "This session stays on its machine. Run /new to work on this computer.", "worktrees"),
            explain("session.terminal", "New terminal", "A terminal would open on this computer and not on the machine. Run /new first for one here.", "terminal"),
            {
              id: "model.list",
              title: "Switch model",
              group: "Agent",
              palette: true,
              slash: { name: "models" },
              run: () => {
                const { local, bot } = swarm.native()!
                if (bot) return void swarm.changeModel()
                choice.begin(local)
                void swarm.refreshModels(local).catch(() => {})
                // OpenCode's own list opens then.
                return false
              },
            },
            {
              id: "diff.open",
              title: "What the remote agent changed",
              group: "Session",
              palette: true,
              slash: { name: "diff" },
              run: () => swarm.showChanges(),
            },
          ]
        : [],
    }))
    swarm.begins()
    // OpenCode 2.6.7 doesn't tell an open terminal about a form that a plugin made or closed. Later versions do
    // (anomalyco/opencode#68535).
    const forms = setInterval(() => {
      const route = router.current()
      if (route.type !== "session") return
      const { session } = context.data
      if (!swarm.formsOf(route.sessionID)?.length && session.status(route.sessionID) !== "running") return
      session.form.invalidate(route.sessionID)
      void session.form.sync(route.sessionID).catch(() => {})
    }, FORMS_EVERY)
    return () => {
      clearInterval(forms)
      choice.stop()
      swarm.stop()
      for (const remove of added) remove()
    }
  },
})
