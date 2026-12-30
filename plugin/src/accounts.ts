// Has the person sign in to their own ChatGPT accounts. Their agent daemon on a machine's host
// makes the link and gets the login. This only opens the link, and passes on what comes back.

import { setTimeout as sleep } from "node:timers/promises"

import { waitForAnswer } from "./answer.ts"
import { listen } from "./callback.ts"
import { afterSignIn, callback, checkLink, RULES, TERMS } from "./chatgpt.ts"
import { type Computer, computersOf, leaving, loginOn, type PlanOf, plansOf } from "./computers.ts"
import { MISTAKES, readPasted } from "./pasted.ts"
import {
  addChatgpt,
  type ChatgptPlan,
  chatgptPlans,
  finishChatgpt,
  linkToChatgpt,
  type Machine,
  machines,
  Problem,
  forgetChatgpt,
  removeChatgpt,
  sameChatgpt,
  separateChatgpt,
  startChatgpt,
} from "./server.ts"
import { chooseComputer, chooseSpot, type Helpers, nameIt, type Place, spotsOf, whereabouts } from "./where.ts"

/** How long the agent daemon may take to start, on a busy host too. */
const LONGEST_START = 3 * 60_000
const EVERY = 1_000
const SIGNED_IN = "Signed in to ChatGPT"

type Account = { id: string; name: string }
/** The computer where someone signs in, whether the account has no login there yet, and whether it has none anywhere. */
type There = Place & { isNew: boolean; isFirst: boolean }

/** Shows the person's accounts, and signs them in to one of those or another one. */
export async function openAccounts(helpers: Helpers) {
  const { context, ask, patiently, tell, page } = helpers
  const { all, computers } = await patiently(look(helpers))
  const chosen = all.length
    ? await context.ui.dialog.select<PlanOf<ChatgptPlan> | "another">({
        title: "Your ChatGPT accounts",
        placeholder: "Search accounts",
        options: [
          ...all.map((plan) => ({ title: plan.name, value: plan, ...shown(plan, computers) })),
          { title: "Sign in to another account", value: "another" as const },
        ],
      })
    : "another"
  if (!chosen) return
  if (chosen === "another") return addAccount(helpers, all.length > 0)
  const spot = await chooseSpot(helpers, chosen, spotsOf(chosen, computers), stateOf)
  if (!spot) return
  const { name } = chosen
  const { login, machine } = spot
  if (login?.signingOut) return tell(`${stateOf(login)}: ${name}`, leaving(login.login !== false))
  if (login?.unsure && machine) {
    const answer = await askWhich(helpers, chosen, { name: spot.name, machine }, null)
    return answer && tell(`You are signed in to ${answer.account.name}`, answer.said)
  }
  if (login?.signedIn) {
    const problem = login.problem ?? (login.limited ? "It has reached a limit of its plan. OpenAI doesn't say until when." : "")
    return tell(`You are signed in to ${name}`, `${problem && `${problem}\n\n`}Agents can use it on ${spot.name}. To rename it or sign out, open ${page()}.`)
  }
  if (!machine) return tell(`You can't sign in to ${name}`, spot.why ?? "")
  if (!(await agrees(helpers))) return
  await patiently(ask((access) => startChatgpt(access, chosen.id, machine.id)))
  const done = await signIn(helpers, chosen, { name: spot.name, machine, isNew: !login, isFirst: false })
  if (done) await tell(SIGNED_IN, done.said)
}

/** Signs in to an account where a new session should work, and returns the one that it can use. */
export async function signInThere(helpers: Helpers, { id, name }: Account, machine: string): Promise<Account | undefined> {
  const { context, ask, patiently } = helpers
  const { all, computers } = await patiently(look(helpers))
  const plan = all.find((one) => one.id === id)
  const where = computers.find(({ machines }) => machines.some((one) => one.id === machine))
  if (!where || !(await agrees(helpers))) return
  await patiently(ask((access) => startChatgpt(access, id, machine)))
  const isNew = !loginOn(plan?.logins ?? [], id, machine)
  const done = await signIn(helpers, { id, name }, { name: where.name, machine: { id: machine }, isNew, isFirst: false })
  if (done) context.ui.toast.show({ title: SIGNED_IN, message: done.said, variant: "success" })
  return done?.account
}

async function look({ ask }: Helpers) {
  const [logins, all] = await Promise.all([ask(chatgptPlans), ask(machines)])
  return { all: plansOf(logins), computers: computersOf(all) }
}

function shown(plan: PlanOf<ChatgptPlan>, computers: Computer<Machine>[]) {
  const spots = spotsOf(plan, computers)
  const [{ name, login }, ...more] = spots as [(typeof spots)[0], ...typeof spots]
  return more.length || !login ? { description: whereabouts(spots) } : { description: name, footer: stateOf(login) }
}

/** Goes through all of the person's computers, and they can stop after each. */
async function addAccount(helpers: Helpers, hasOthers: boolean) {
  const { context, ask, patiently, tell } = helpers
  const place = await chooseComputer(helpers, "Where do you want to sign in first?")
  if (!place || !(await agrees(helpers))) return
  const add = (name: string) => ask((access) => addChatgpt(access, place.machine.id, name))
  const named = await nameIt(helpers, "What should this account be called?", place, hasOthers ? "" : "ChatGPT", add)
  if (!named) return
  const account = { id: named.added.id, name: named.name }
  for (let there: There = { ...place, isNew: true, isFirst: true }; ; ) {
    const done = await signIn(helpers, account, there)
    if (!done) return
    // It got the login of another account, or became one of its own.
    const next = done.account.id === account.id ? await nextFor(helpers, account.id) : undefined
    if (!next) return tell(SIGNED_IN, done.said)
    const goesOn = await context.ui.dialog.confirm({
      title: SIGNED_IN,
      message: `${done.said}\n\nYou sign in once on each computer. On ${next.name}, use the same account as on ${there.name}.`,
      label: { confirm: `Go on with ${next.name}`, cancel: "Finish later" },
    })
    if (!goesOn) return
    await patiently(ask((access) => startChatgpt(access, account.id, next.machine.id)))
    there = next
  }
}

/** The next computer where the person can sign in to an account, if there is one. */
async function nextFor(helpers: Helpers, id: string): Promise<There | undefined> {
  const { all, computers } = await helpers.patiently(look(helpers))
  const plan = all.find((one) => one.id === id)
  for (const { name, login, machine } of plan ? spotsOf(plan, computers) : [])
    if (machine && !login) return { name, machine, isNew: true, isFirst: false }
  return undefined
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

/** Returns the account that agents can use there now, and what to say about it. */
async function signIn(helpers: Helpers, plan: Account, there: There): Promise<{ account: Account; said: string } | undefined> {
  const { ask, patiently, tell, signal } = helpers
  const { isNew, isFirst } = there
  const machine = there.machine.id
  // Nothing of it is needed if they change their mind. Their other computers keep theirs.
  const cancel = async () => {
    if (isNew) await ask((access) => forgetChatgpt(access, plan.id, machine)).catch(() => {})
    return undefined
  }
  if (!(await isReady(helpers, plan.id, machine))) return cancel()
  // Without one, they copy the address from their browser.
  const listener = await listen(callback)
  const close = () => listener?.close()
  signal.addEventListener("abort", close)
  try {
    const port = listener?.port
    const { address } = await patiently(ask((access) => linkToChatgpt(access, plan.id, machine, port)))
    let wrong = ""
    const link = checkLink(address, { isNew: isFirst, port }, (part) => (wrong = part))
    if (!link) {
      await cancel()
      await tell(
        "This link isn't safe",
        "The swarm's server sent a link that doesn't lead only to OpenAI's page and back to this computer. It wasn't " +
          `opened. Tell the server's administrator that this was wrong in it: ${wrong}.`,
      )
      return
    }
    const answer = await waitForAnswer(helpers.context, "Sign in to ChatGPT", link, listener, undefined, (text) => {
      const found = readPasted(text)
      const isEarlier = found.problem === undefined && new URL(found.address).searchParams.get("state") !== link.state
      return isEarlier ? { problem: MISTAKES.earlier } : found
    })
    if (!answer) return await cancel()
    const finished = await patiently(ask((access) => finishChatgpt(access, plan.id, machine, answer)), "Signing you in…")
    if (finished.unsure) return await askWhich(helpers, plan, there, finished.hint)
    return { account: { id: finished.id, name: finished.same ?? plan.name }, said: afterSignIn(plan.name, finished, there.name) }
  } catch (error) {
    if (!(error instanceof Problem) || error.status === 401) throw error
    const again = error.passes ? "Run /swarm-chatgpt to see whether it worked." : `Run /swarm-chatgpt and choose ${plan.name} to try again.`
    await tell("You may not be signed in to ChatGPT", `${error.message}\n\n${again}`)
  } finally {
    signal.removeEventListener("abort", close)
    close()
  }
}

/** Nobody could tell whether they used the same account as on their other computers, so they have to say it. */
async function askWhich(helpers: Helpers, plan: Account, there: Place, hint: string | null) {
  const { context, ask, patiently, tell, page } = helpers
  const machine = there.machine.id
  const can = (name: string) => `Your agents on ${there.name} can use ${name} now.`
  for (;;) {
    const answer = await context.ui.dialog.select<"yes" | "out" | "own">({
      title: `You signed in${hint ? ` as ${hint}` : ""}. Is that the account that you use as ${plan.name}?`,
      options: [
        { title: "Yes", value: "yes" },
        { title: "No, sign out here", value: "out" },
        { title: "Make it an account of its own", value: "own" },
      ],
    })
    if (answer === "yes") {
      await patiently(ask((access) => sameChatgpt(access, plan.id, machine)))
      return { account: plan, said: can(plan.name) }
    }
    if (!answer) {
      await tell("You are signed in", `${can(plan.name)} If that is another account, say so later with /swarm-chatgpt or on ${page()}.`)
      return
    }
    if (answer === "out") {
      await patiently(ask((access) => removeChatgpt(access, plan.id, machine)))
      return
    }
    const separate = (name: string) => ask((access) => separateChatgpt(access, plan.id, machine, name))
    const named = await nameIt(helpers, "What should this account be called?", there, "", separate)
    if (named) return { account: { id: named.added.id, name: named.name }, said: can(named.name) }
  }
}

/** Waits until the agent daemon can make a link. The person can stop that. */
async function isReady({ context, ask, tell }: Helpers, id: string, machine: string) {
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
      (all) => loginOn(all, id, machine),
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

function stateOf({ signedIn, login, signingOut, problem, limited }: ChatgptPlan) {
  if (signingOut) return login === false ? "Removing" : "Signing out"
  if (!signedIn) return "Not signed in"
  if (problem) return "Can't be used"
  return limited ? "Limit reached" : "Signed in"
}
