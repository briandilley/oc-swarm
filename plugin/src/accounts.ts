// Has the person sign in to their own ChatGPT accounts. Their agent daemon on a machine's host
// makes the link and gets the login. This only opens the link, and passes on what comes back.

import type { Context } from "@opencode/plugin/tui/context"
import { setTimeout as sleep } from "node:timers/promises"

import { openInBrowser } from "./browser.ts"
import { listen, type Listener } from "./callback.ts"
import { afterSignIn, checkLink, RULES, type SignInLink, TERMS } from "./chatgpt.ts"
import {
  type Access,
  addChatgpt,
  type ChatgptPlan,
  chatgptPlans,
  finishChatgpt,
  linkToChatgpt,
  type Machine,
  machines,
  Problem,
  removeChatgpt,
  startChatgpt,
} from "./server.ts"

/** How long the agent daemon may take to start, on a busy host too. */
const LONGEST_START = 3 * 60_000
/** How long a link works. */
const LONGEST_SIGN_IN = 15 * 60_000
const EVERY = 1_000

/** What this needs from the rest of the plugin. */
export type Helpers = {
  context: Context
  ask: <T>(request: (access: Access) => Promise<T>) => Promise<T>
  patiently: <T>(answer: Promise<T>, message?: string) => Promise<T>
  tell: (title: string, message: string) => Promise<void>
  /** Where the person's AI connections are. */
  page: () => string
  /** What happens with their data. */
  privacy: () => string
  /** Ends with the plugin. */
  signal: AbortSignal
}

/** Shows the person's accounts, and signs them in to one of those or another one. */
export async function openAccounts(helpers: Helpers) {
  const { context, ask, patiently, tell, page } = helpers
  const all = await patiently(ask(chatgptPlans))
  const chosen = all.length
    ? await context.ui.dialog.select<ChatgptPlan | "another">({
        title: "Your ChatGPT accounts",
        placeholder: "Search accounts",
        options: [
          ...all.map((plan) => ({ title: plan.name, value: plan, description: where(plan), footer: stateOf(plan) })),
          { title: "Sign in to another account", value: "another" as const },
        ],
      })
    : "another"
  if (!chosen) return
  if (chosen === "another") return addAccount(helpers, all)
  const { name } = chosen
  if (chosen.signingOut) return tell(`Signing out of ${name}`, "Your login is deleted as soon as its computer is online and has room to do that.")
  if (chosen.signedIn) {
    const problem = chosen.problem ?? (chosen.limited ? "It has reached a limit of its plan. OpenAI doesn't say until when." : "")
    return tell(`You are signed in to ${name}`, `${problem && `${problem}\n\n`}Agents can use it on ${where(chosen)}. To rename it or sign out, open ${page()}.`)
  }
  const [machine] = chosen.machines
  if (!machine) return tell(`You can't sign in to ${name}`, "You can't use any machine on its computer any more.")
  if (!(await agrees(helpers))) return
  await patiently(ask((access) => startChatgpt(access, chosen.id, machine.id)))
  await signIn(helpers, chosen, false)
}

async function addAccount(helpers: Helpers, known: ChatgptPlan[]) {
  const { context, ask, patiently } = helpers
  const machine = await chooseMachine(helpers)
  if (!machine || !(await agrees(helpers))) return
  let name: string | undefined = known.length ? "" : "ChatGPT"
  let mistake = ""
  for (;;) {
    name = (
      await context.ui.dialog.prompt({
        title: "What should this account be called?",
        description: `${mistake && `${mistake} `}You choose it by this name for your sessions, such as Work or Private.`,
        value: name,
      })
    )?.trim()
    if (!name) return
    const wanted = name
    try {
      const { id } = await patiently(ask((access) => addChatgpt(access, machine.id, wanted)))
      return await signIn(helpers, { id, name }, true)
    } catch (error) {
      // The server says so about names.
      if (!(error instanceof Problem) || error.status !== 422) throw error
      mistake = error.message
    }
  }
}

async function chooseMachine({ context, ask, patiently, tell }: Helpers): Promise<Machine | undefined> {
  const all = await patiently(ask(machines))
  if (!all.length) {
    await tell("No machines yet", "You can't use any machine yet. Ask an administrator to add you to one.")
    return
  }
  for (;;) {
    const machine = await context.ui.dialog.select({
      title: "Where should agents use this account?",
      placeholder: "Search machines",
      options: all.map((machine) => ({
        title: machine.name,
        value: machine,
        ...(machine.unavailable ? { footer: "Can't be used" } : {}),
      })),
    })
    if (!machine?.unavailable) return machine
    await tell(`${machine.name} can't be used`, machine.unavailable)
  }
}

/** Shows OpenAI's rules first, every time. */
async function agrees({ context, privacy }: Helpers) {
  const { dialog } = context.ui
  const answer = dialog.confirm({
    title: "Before you sign in",
    message: `${RULES.map((rule) => `• ${rule}`).join("\n")}\n\nOpenAI's terms: ${TERMS}\nYour data here: ${privacy()}`,
    label: { confirm: "Go on", cancel: "Cancel" },
  })
  dialog.set({ size: "xlarge" })
  return answer
}

async function signIn(helpers: Helpers, plan: { id: string; name: string }, isNew: boolean) {
  const { ask, patiently, tell, signal } = helpers
  // Nothing of it is needed if they change their mind.
  const cancel = async () => {
    if (isNew) await ask((access) => removeChatgpt(access, plan.id)).catch(() => {})
  }
  if (!(await isReady(helpers, plan.id))) return cancel()
  // Without one, they copy the address from their browser.
  const listener = await listen(LONGEST_SIGN_IN)
  const close = () => listener?.close()
  signal.addEventListener("abort", close)
  try {
    const port = listener?.port
    const { address } = await patiently(ask((access) => linkToChatgpt(access, plan.id, port)))
    const link = checkLink(address, { isNew, port })
    if (!link) {
      await cancel()
      return await tell(
        "This link isn't safe",
        "The swarm's server sent a link that doesn't lead only to OpenAI's page and back to this computer. It wasn't " +
          "opened. Tell the server's administrator.",
      )
    }
    const answer = await waitForAnswer(helpers, link, listener)
    if (!answer) return await cancel()
    const finished = await patiently(ask((access) => finishChatgpt(access, plan.id, answer)), "Signing you in…")
    await tell("Signed in to ChatGPT", afterSignIn(plan.name, finished))
  } catch (error) {
    if (!(error instanceof Problem) || error.status === 401) throw error
    const again = error.passes ? "Run /swarm-chatgpt to see whether it worked." : `Run /swarm-chatgpt and choose ${plan.name} to try again.`
    await tell("You may not be signed in to ChatGPT", `${error.message}\n\n${again}`)
  } finally {
    signal.removeEventListener("abort", close)
    close()
  }
}

/** Waits until the agent daemon can make a link. The person can stop that. */
async function isReady({ context, ask, tell }: Helpers, id: string) {
  const { dialog } = context.ui
  let closed = false
  const shown = dialog
    .alert({
      title: "Getting ready",
      message: "Your agent on that machine starts, which can take a moment. Then OpenAI's page opens in your browser.\n\nClosing this stops it.",
    })
    .then(() => void (closed = true))
  const until = Date.now() + LONGEST_START
  let problem = "Your agent on that machine takes too long to start. Try again later."
  while (!closed && Date.now() < until) {
    const plan = await ask(chatgptPlans).then(
      (all) => all.find((one) => one.id === id),
      (error) => {
        if (error instanceof Problem && error.passes) return null
        throw error
      },
    )
    if (closed) return false
    if (plan?.canSignIn) {
      dialog.clear()
      return true
    }
    if (plan === undefined || plan?.problem) {
      problem = plan?.problem ?? "This account was removed meanwhile."
      break
    }
    await Promise.race([shown, sleep(EVERY)])
  }
  if (closed) return false
  dialog.clear()
  await tell("You can't sign in there right now", problem)
  return false
}

/** Opens the link, and returns the address that OpenAI's page then leads to. */
async function waitForAnswer({ context }: Helpers, link: SignInLink, listener: Listener | undefined) {
  const { dialog } = context.ui
  const over = new AbortController()
  const back = listener?.expect(link.state) ?? new Promise<never>(() => {})
  const late = sleep(LONGEST_SIGN_IN, undefined, { signal: over.signal, ref: false }).catch(() => new Promise<never>(() => {}))
  // Over SSH, a browser would open on the other computer, if at all.
  let opened = !process.env.SSH_CONNECTION && (await openInBrowser(link.address))
  let mistake = ""
  let copied = false
  try {
    for (;;) {
      // It is too long to select without a mistake. Terminals also do this over SSH, if they can.
      if (!opened) copied ||= context.renderer.copyToClipboardOSC52(link.address)
      const description = `${mistake}${opened ? OPENED : byHand(link, copied)}`
      const typed = dialog.prompt({ title: "Sign in to ChatGPT", description, placeholder: "http://127.0.0.1:…" })
      if (!opened) dialog.set({ size: "xlarge" })
      const answer = await Promise.race([
        typed,
        back.then((address) => ({ address })),
        late.then(() => ({ address: undefined })),
      ])
      if (typeof answer === "object") {
        dialog.clear()
        if (!answer.address) throw new Problem("This sign-in took too long, so its link doesn't work any more.", 409)
        return answer.address
      }
      if (answer === undefined) return
      const address = answer.trim()
      if (isAnswer(address, link)) return address
      // Nothing opened, although it looked like that.
      opened &&= address !== ""
      mistake = address ? "That isn't the address of the page that opened after signing in. Copy all of it.\n\n" : ""
    }
  } finally {
    over.abort()
  }
}

const PASTE =
  "If your browser says that it can't open the page after that, copy the whole address of that page, and paste it here. " +
  "It starts with http://127.0.0.1."
const OPENED = `Sign in on the page that opened in your browser. This goes on by itself then.\n\n${PASTE}\n\nIf no page opened, press enter to see the link.`
const byHand = ({ address }: SignInLink, copied: boolean) =>
  `Open this link in a browser, on any device, and sign in there${copied ? ". It is in your clipboard too" : ""}:\n\n${address}\n\n${PASTE}`

/** Whether someone copied the right address. Some browsers leave out its start. */
function isAnswer(text: string, link: SignInLink) {
  const url = URL.parse(text.replace(/^(?=127\.0\.0\.1:)/, "http://"))
  return url?.hostname === "127.0.0.1" && url.searchParams.get("state") === link.state
}

const where = ({ machines }: ChatgptPlan) => machines.map(({ name }) => name).join(", ") || "no machine that you can use"

function stateOf({ signedIn, signingOut, problem, limited }: ChatgptPlan) {
  if (signingOut) return "Signing out"
  if (!signedIn) return "Not signed in"
  if (problem) return "Can't be used"
  return limited ? "Limit reached" : "Signed in"
}
