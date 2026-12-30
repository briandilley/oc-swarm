// Has the person sign in to their own ChatGPT accounts. Their agent daemon on a machine's host
// makes the link and gets the login. This only opens the link, and passes on what comes back.

import { setTimeout as sleep } from "node:timers/promises"

import { waitForAnswer } from "./answer.ts"
import { listen } from "./callback.ts"
import { afterSignIn, callback, checkLink, RULES, TERMS } from "./chatgpt.ts"
import { inList, leaving } from "./computers.ts"
import { MISTAKES, readPasted } from "./pasted.ts"
import {
  addChatgpt,
  type ChatgptPlan,
  chatgptPlans,
  finishChatgpt,
  linkToChatgpt,
  Problem,
  removeChatgpt,
  startChatgpt,
} from "./server.ts"
import { chooseComputer, type Helpers, nameIt } from "./where.ts"

/** How long the agent daemon may take to start, on a busy host too. */
const LONGEST_START = 3 * 60_000
const EVERY = 1_000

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
  if (chosen.signingOut) return tell(`${stateOf(chosen)}: ${name}`, leaving(chosen.login !== false))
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
  const place = await chooseComputer(helpers, "Where should agents use this account?")
  if (!place || !(await agrees(helpers))) return
  const add = (name: string) => helpers.ask((access) => addChatgpt(access, place.machine.id, name))
  const named = await nameIt(helpers, "What should this account be called?", place, known.length ? "" : "ChatGPT", add)
  if (named) await signIn(helpers, { id: named.added.id, name: named.name }, true)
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
  const listener = await listen(callback)
  const close = () => listener?.close()
  signal.addEventListener("abort", close)
  try {
    const port = listener?.port
    const { address } = await patiently(ask((access) => linkToChatgpt(access, plan.id, port)))
    let wrong = ""
    const link = checkLink(address, { isNew, port }, (part) => (wrong = part))
    if (!link) {
      await cancel()
      return await tell(
        "This link isn't safe",
        "The swarm's server sent a link that doesn't lead only to OpenAI's page and back to this computer. It wasn't " +
          `opened. Tell the server's administrator that this was wrong in it: ${wrong}.`,
      )
    }
    const answer = await waitForAnswer(helpers.context, "Sign in to ChatGPT", link, listener, undefined, (text) => {
      const found = readPasted(text)
      const isEarlier = found.problem === undefined && new URL(found.address).searchParams.get("state") !== link.state
      return isEarlier ? { problem: MISTAKES.earlier } : found
    })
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

const where = ({ machines }: ChatgptPlan) => inList(machines.map(({ name }) => name)) || "no machine that you can use"

function stateOf({ signedIn, login, signingOut, problem, limited }: ChatgptPlan) {
  if (signingOut) return login === false ? "Removing" : "Signing out"
  if (!signedIn) return "Not signed in"
  if (problem) return "Can't be used"
  return limited ? "Limit reached" : "Signed in"
}
