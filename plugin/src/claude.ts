// Shows the person's Claude plans, and leads to the page where they sign in to one. That needs Claude
// Code's own sign-in in a browser, so nothing here ever sees any of it. See ADR 0037.

import { setTimeout as sleep } from "node:timers/promises"

import { openInBrowser } from "./browser.ts"
import { inList } from "./computers.ts"
import { addClaude, type ClaudePlan, claudePlans, Problem, removeClaude, startClaude } from "./server.ts"
import { chooseComputer, type Helpers, nameIt } from "./where.ts"

const EVERY = 2_000
/** Claude Code may have to arrive first, which the server gives an hour. */
const LONGEST = 80 * 60_000
/** How long something may be in the way before it counts. A computer that was away can take half a
 * minute to come back. */
const LONGEST_OBSTACLE = 60_000

type Plan = { id: string; name: string }

export async function openClaudePlans(helpers: Helpers) {
  const { context, ask, patiently, tell } = helpers
  const all = await patiently(ask(claudePlans))
  const chosen = all.length
    ? await context.ui.dialog.select<ClaudePlan | "another">({
        title: "Your Claude plans",
        placeholder: "Search plans",
        options: [
          ...all.map((plan) => ({ title: plan.name, value: plan, description: where(plan), footer: stateOf(plan) })),
          { title: "Sign in to another plan", value: "another" as const },
        ],
      })
    : "another"
  if (!chosen) return
  if (chosen === "another") return addPlan(helpers, all)
  if (chosen.signingOut) return tell(`Signing out of ${chosen.name}`, "Your login is deleted as soon as its computer is online and has room to do that.")
  if (chosen.signedIn) return signedIn(helpers, chosen)
  const { name, login } = chosen
  const [end, about] = login ? ["Sign out", "Deletes everything that Claude Code kept for it"] : ["Remove", "Nobody has signed in to it"]
  const what = await context.ui.dialog.select<"in" | "out">({
    title: `You aren't signed in to ${name}`,
    options: [
      { title: isGoingOn(chosen) ? "Go on signing in" : "Sign in", value: "in", description: where(chosen) },
      { title: end!, value: "out", description: about! },
    ],
  })
  if (what === "in") await signIn(helpers, chosen)
  if (what === "out") await patiently(ask((access) => removeClaude(access, chosen.id)))
}

async function addPlan(helpers: Helpers, known: ClaudePlan[]) {
  const place = await chooseComputer(helpers, "Where should agents use this plan?")
  if (!place) return
  const add = (name: string) => helpers.ask((access) => addClaude(access, place.machine.id, name))
  const named = await nameIt(helpers, "What should this plan be called?", place, known.length ? "" : "Your Claude plan", add)
  if (!named) return
  const plan = { id: named.added.id, name: named.name }
  if (await openPage(helpers, plan)) await wait(helpers, plan, true)
  else await changedMind(helpers, plan)
}

/** Nothing of a new plan is needed then. But they may have signed in already, such as on a phone. */
async function changedMind({ context, ask }: Helpers, { id }: Plan) {
  const plan = (await ask(claudePlans)).find((one) => one.id === id)
  if (plan?.signedIn) return context.ui.toast.show({ title: "Signed in to Claude", message: isReady(plan), variant: "success" })
  if (plan && !plan.login) await ask((access) => removeClaude(access, id))
}

async function signedIn(helpers: Helpers, plan: ClaudePlan) {
  const { context, ask, patiently, page } = helpers
  const { name, limitedUntil } = plan
  const problem = plan.problem ?? (limitedUntil ? `It has reached its limit until ${new Date(limitedUntil).toLocaleString()}.` : "")
  const leaves = await context.ui.dialog.confirm({
    title: `You are signed in to ${name}`,
    message: `${problem && `${problem}\n\n`}Agents can use it on ${where(plan)}. To rename it, open ${page()}.`,
    label: { confirm: "Sign out", cancel: "Close" },
  })
  if (!leaves) return
  const sure = await context.ui.dialog.confirm({
    title: `Sign out of ${name}?`,
    message:
      "Agents that use this plan stop, and what they were doing isn't finished. You can choose another AI connection for their " +
      "sessions. This also deletes its login and everything else that Claude Code kept for it. Your other plans stay signed in.",
    label: { confirm: "Sign out", cancel: "Cancel" },
  })
  if (!sure) return
  await patiently(ask((access) => removeClaude(access, plan.id)))
  context.ui.toast.show({ title: `Signing out of ${name}`, message: "Your login is deleted as soon as its computer is online.", variant: "success" })
}

/** For a plan that they have already. It stays as it is if they change their mind. */
async function signIn(helpers: Helpers, plan: ClaudePlan, isNew = false) {
  const { ask, patiently, tell } = helpers
  const [machine] = plan.machines
  if (!machine) return tell(`You can't sign in to ${plan.name}`, "You can't use any machine on its computer any more.")
  const start = () => patiently(ask((access) => startClaude(access, plan.id, machine.id)))
  if (await openPage(helpers, plan, isGoingOn(plan) ? undefined : start)) await wait(helpers, plan, isNew)
}

/** Returns whether they went on. */
async function openPage({ context, page, tell }: Helpers, { id, name }: Plan, start?: () => Promise<void>) {
  // Never what the server says, because that could lead to another site.
  const address = `${page()}/claude/${encodeURIComponent(id)}`
  // Over SSH, a browser would open on the other computer, if at all.
  const hasBrowser = !process.env.SSH_CONNECTION
  const goesOn = await context.ui.dialog.confirm({
    title: `Sign in to ${name}`,
    message:
      `You sign in on this page of your swarm, on any device:\n\n${address}\n\n` +
      "The plan has to be your own, and only you may use it. Everything that an agent reads for its work goes to Anthropic. " +
      "The first time on a computer, Claude Code is downloaded, which takes a few minutes.",
    label: { confirm: hasBrowser ? "Open in browser" : "I opened it", cancel: "Cancel" },
  })
  if (goesOn) await start?.()
  if (goesOn && hasBrowser && !(await openInBrowser(address))) await tell("The browser didn't open", `Open ${address} yourself, on any device, and sign in there.`)
  return goesOn
}

/** Says once they are signed in, also if they closed this and went on with something else. */
async function wait(helpers: Helpers, plan: Plan, isNew: boolean): Promise<void> {
  const { context, ask, tell, signal } = helpers
  const { dialog, toast } = context.ui
  let closed = false
  const shown = dialog
    .alert({
      title: `Waiting for you to sign in to ${plan.name}`,
      message: "Sign in on that page in your browser. This says when it worked.\n\nYou can close this and go on working. You hear of it anyway.",
    })
    .then(() => void (closed = true))
  const done = watch(helpers, plan)
  await Promise.race([shown, done])
  const finish = async () => {
    const { works, message } = await done
    if (signal.aborted) return
    const title = works ? "Signed in to Claude" : `You aren't signed in to ${plan.name}`
    if (closed) return toast.show({ title, message: works ? message : `${message} Run /swarm-claude to try again.`, variant: works ? "success" : "warning" })
    dialog.clear()
    if (works) return tell(title, message)
    const again = await dialog.confirm({ title, message, label: { confirm: "Try again", cancel: "Close" } })
    if (!again) return isNew ? changedMind(helpers, plan) : undefined
    const now = (await helpers.patiently(ask(claudePlans))).find(({ id }) => id === plan.id)
    // They cancelled it on the page, so nothing is left of it.
    if (!now || now.signingOut) return openClaudePlans(helpers)
    await signIn(helpers, now, isNew)
  }
  // Whoever closed it can use OpenCode meanwhile.
  if (closed) return void finish().catch(() => {})
  await finish()
}

/** Looks until the sign-in is over, one way or the other. */
async function watch({ ask, signal }: Helpers, { id, name }: Plan): Promise<{ works: boolean; message: string }> {
  const until = Date.now() + LONGEST
  let wasReady = false
  for (let was = Date.now(); Date.now() < until && !signal.aborted; ) {
    const all = await ask(claudePlans).catch((error) => {
      if (error instanceof Problem && error.passes) return undefined
      throw error
    })
    const plan = all?.find((one) => one.id === id)
    if (all && (!plan || plan.signingOut)) return { works: false, message: "This sign-in was cancelled." }
    if (plan?.signedIn) return { works: true, message: isReady(plan) }
    wasReady ||= !!plan?.canSignIn
    // Before that, only something such as the download can have failed.
    if (plan && !plan.signingIn) return { works: false, message: (!wasReady && plan.problem) || "This sign-in took too long, or you cancelled it." }
    if (plan && isGoingOn(plan)) was = Date.now()
    if (plan?.problem && Date.now() - was > LONGEST_OBSTACLE) return { works: false, message: plan.problem }
    await sleep(EVERY, undefined, { signal }).catch(() => {})
  }
  return { works: false, message: `Signing in to ${name} took too long.` }
}

const isReady = (plan: ClaudePlan) => `Your agents on ${where(plan)} can use ${plan.name} now.`

const isGoingOn = ({ preparing, canSignIn }: ClaudePlan) => preparing !== null || canSignIn

const where = ({ machines }: ClaudePlan) => inList(machines.map(({ name }) => name)) || "no machine that you can use"

function stateOf(plan: ClaudePlan) {
  if (plan.signingOut) return "Signing out"
  if (!plan.signedIn) return isGoingOn(plan) ? "Not finished" : "Not signed in"
  if (plan.problem) return "Can't be used"
  return plan.limitedUntil ? "Limit reached" : "Signed in"
}
