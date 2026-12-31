// Shows the person's Claude plans, and leads to the page where they sign in to one. That needs Claude
// Code's own sign-in in a browser, so nothing here ever sees any of it. See ADR 0037.

import { setTimeout as sleep } from "node:timers/promises"

import { openInBrowser } from "./browser.ts"
import { computersOf, inList, leaving, loginOn, type PlanOf, plansOf } from "./computers.ts"
import { addClaude, type ClaudePlan, claudePlans, forgetClaude, machines, Problem, removeClaude, startClaude } from "./server.ts"
import { chooseComputer, chooseSpot, type Helpers, nameIt, namesOf, type Place, type Spot, spotsOf, whereabouts } from "./where.ts"

const EVERY = 2_000
/** Claude Code may have to arrive first, which the server gives an hour. */
const LONGEST = 80 * 60_000
/** How long something may be in the way before it counts. A computer that was away can take half a
 * minute to come back. */
const LONGEST_OBSTACLE = 60_000
/** How often nothing may go on before that counts. The page may only just have begun with the next computer. */
const MOST_IDLE = 3
const SIGNED_IN = "Signed in to Claude"

/** What someone signs in to: a plan, on this computer, and then on the others. */
type Plan = { id: string; name: string; first: Place; others: Place[] }

/** The page where people sign in to a plan on the computer of a machine. With others, it goes on with those after
 * that. Older servers ignore the machines. */
export function pageOf(id: string, machine: string, others: string[] = []) {
  const all = others.length ? [machine, ...others].map((one) => ["also", one]) : []
  return `/ai/claude/${encodeURIComponent(id)}?${new URLSearchParams([["machine", machine], ...all])}`
}

export async function openClaudePlans(helpers: Helpers) {
  const { context, ask, patiently, tell } = helpers
  const [logins, own] = await patiently(Promise.all([ask(claudePlans), ask(machines)]))
  const [all, computers] = [plansOf(logins), computersOf(own)]
  const about = (plan: PlanOf<ClaudePlan>) => {
    const [spot, ...more] = spotsOf(plan, computers)
    if (more.length) return { description: whereabouts([spot!, ...more]) }
    return { description: spot!.name, footer: stateOf(spot!.login!) }
  }
  const chosen = all.length
    ? await context.ui.dialog.select<PlanOf<ClaudePlan> | "another">({
        title: "Your Claude plans",
        placeholder: "Search plans",
        options: [
          ...all.map((plan) => ({ title: plan.name, value: plan, ...about(plan) })),
          { title: "Sign in to another plan", value: "another" as const },
        ],
      })
    : "another"
  if (!chosen) return
  if (chosen === "another") return addPlan(helpers, all.length > 0)
  const spot = await chooseSpot(helpers, chosen, spotsOf(chosen, computers), stateOf)
  if (!spot) return
  const { name } = chosen
  const there = spot.login
  if (!there) return signIn(helpers, chosen, spot, true)
  if (there.signingOut) return tell(`${stateOf(there)}: ${name}`, leaving(there.login))
  if (there.signedIn) return signedIn(helpers, there)
  const [end, what] = there.login ? ["Sign out", "Deletes everything that Claude Code kept for it"] : ["Remove", "Nobody has signed in to it"]
  const answer = await context.ui.dialog.select<"in" | "out">({
    title: `You aren't signed in to ${name}`,
    options: [
      { title: isGoingOn(there) ? "Go on signing in" : "Sign in", value: "in", description: spot.name },
      { title: end!, value: "out", description: what! },
    ],
  })
  if (answer === "in") await signIn(helpers, chosen, spot)
  if (answer === "out") await remove(helpers, there)
}

/** Only on that computer. */
async function remove({ ask, patiently }: Helpers, { id, machines: [machine] }: ClaudePlan) {
  if (machine) await patiently(ask((access) => removeClaude(access, id, machine.id)))
}

/** The page leads through all of their computers. */
async function addPlan(helpers: Helpers, hasOthers: boolean) {
  const place = await chooseComputer(helpers, "Where do you want to sign in first?")
  if (!place) return
  const add = (name: string) => helpers.ask((access) => addClaude(access, place.machine.id, name))
  const named = await nameIt(helpers, "What should this plan be called?", place, hasOthers ? "" : "Your Claude plan", add)
  if (!named) return
  const plan = { id: named.added.id, name: named.name, first: place, others: place.others }
  if (await openPage(helpers, plan)) await wait(helpers, plan, true)
  else await changedMind(helpers, plan)
}

/** Nothing of a new plan is needed then. But they may have signed in already, such as on a phone. */
async function changedMind({ context, ask }: Helpers, { id, first }: Plan) {
  const plan = loginOn(await ask(claudePlans), id, first.machine.id)
  if (plan?.signedIn) return context.ui.toast.show({ title: SIGNED_IN, message: areReady([plan]), variant: "success" })
  if (plan && !plan.login) await ask((access) => forgetClaude(access, id, first.machine.id))
}

async function signedIn(helpers: Helpers, plan: ClaudePlan) {
  const { context, page } = helpers
  const { name, limitedUntil } = plan
  const limit = limitedUntil ? `It has reached its limit until ${new Date(limitedUntil).toLocaleString()}.` : ""
  const unsure = plan.unsure ? `Nobody can see whether this is the same account as on your other computers. Say so on ${page()}.` : ""
  const problem = [plan.problem ?? limit, unsure].filter(Boolean).join(" ")
  const leaves = await context.ui.dialog.confirm({
    title: `You are signed in to ${name}`,
    message: `${problem && `${problem}\n\n`}Agents can use it on ${namesOf(plan)}. To rename it, open ${page()}.`,
    label: { confirm: "Sign out", cancel: "Close" },
  })
  if (!leaves) return
  const sure = await context.ui.dialog.confirm({
    title: `Sign out of ${name}?`,
    message:
      `Agents that use this plan on ${namesOf(plan)} stop, and what they were doing isn't finished. You can choose another AI connection for their ` +
      "sessions. This also deletes its login there and everything else that Claude Code kept for it. Your other plans stay signed in.",
    label: { confirm: "Sign out", cancel: "Cancel" },
  })
  if (!sure) return
  await remove(helpers, plan)
  context.ui.toast.show({ title: `Signing out of ${name}`, message: "Your login is deleted as soon as its computer is online.", variant: "success" })
}

/** For a plan that they have already. If they change their mind, it only stays where it was before. */
async function signIn(helpers: Helpers, { id, name }: { id: string; name: string }, spot: Spot<ClaudePlan>, isNew = false, others: Place[] = []) {
  const { ask, patiently, tell } = helpers
  const { login, machine, why } = spot
  if (!machine) return tell(`You can't sign in to ${name}`, why ?? "")
  const plan = { id, name, first: { name: spot.name, machine }, others }
  const start = () => patiently(ask((access) => startClaude(access, id, machine.id)))
  if (await openPage(helpers, plan, login && isGoingOn(login) ? undefined : start)) await wait(helpers, plan, isNew)
}

/** Returns whether they went on. */
async function openPage({ context, page, tell }: Helpers, { id, name, first, others }: Plan, start?: () => Promise<void>) {
  // Never what the server says, because that could lead to another site.
  const address = new URL(pageOf(id, first.machine.id, others.map(({ machine }) => machine.id)), page()).href
  // Over SSH, a browser would open on the other computer, if at all.
  const hasBrowser = !process.env.SSH_CONNECTION
  const goesOn = await context.ui.dialog.confirm({
    title: `Sign in to ${name}`,
    message:
      `You sign in on this page of your swarm, on any device:\n\n${address}\n\n` +
      "The plan has to be your own, and only you may use it. Everything that an agent reads for its work goes to Anthropic. " +
      "The first time on a computer, Claude Code is downloaded, which takes a few minutes." +
      (others.length ? `\n\nYou sign in once on each computer. The page then goes on with ${namesIn(others)}, and you can stop at any point.` : ""),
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
  let shown = 0
  let close = () => {}
  const closing = new Promise<void>((done) => (close = done))
  const show = (title: string, message: string) => {
    const own = ++shown
    const text = `${message}\n\nYou can close this and go on working. You hear of it anyway.`
    void dialog.alert({ title, message: text }).then(() => {
      // Not if the next one took its place.
      if (own !== shown) return
      closed = true
      close()
    })
  }
  show(`Waiting for you to sign in to ${plan.name}`, "Sign in on that page in your browser. This says when it worked.")
  const done = watch(helpers, plan, (message) => {
    if (closed) return toast.show({ title: SIGNED_IN, message, variant: "success" })
    dialog.clear()
    show(SIGNED_IN, message)
  })
  await Promise.race([closing, done])
  const finish = async () => {
    const { works, message } = await done
    if (signal.aborted) return
    const title = works ? SIGNED_IN : `You aren't signed in to ${plan.name}`
    if (closed) return toast.show({ title, message: works ? message : `${message} Run /swarm-claude to try again.`, variant: works ? "success" : "warning" })
    dialog.clear()
    if (works) return tell(title, message)
    const again = await dialog.confirm({ title, message, label: { confirm: "Try again", cancel: "Close" } })
    if (!again) return isNew ? changedMind(helpers, plan) : undefined
    const { machine } = plan.first
    const now = loginOn(await helpers.patiently(ask(claudePlans)), plan.id, machine.id)
    // They cancelled it on the page, so nothing is left of it.
    if (!now || now.signingOut) return openClaudePlans(helpers)
    await signIn(helpers, plan, { name: namesOf(now), login: now, machine }, isNew, plan.others)
  }
  // Whoever closed it can use OpenCode meanwhile.
  if (closed) return void finish().catch(() => {})
  await finish()
}

/** Looks until the sign-in is over on all of these computers, one way or the other. The page leads through them, and
 * people can skip some or stop there. `goesOn` hears of each that is done before the last one. */
async function watch({ ask, signal }: Helpers, plan: Plan, goesOn: (message: string) => void): Promise<{ works: boolean; message: string }> {
  const places = [plan.first, ...plan.others]
  let until = Date.now() + LONGEST
  let [done, left] = [[] as ClaudePlan[], places]
  let [wasReady, idle] = [false, 0]
  /** What works stays, whatever comes of the others. */
  const over = (why: string) =>
    done.length
      ? { works: true, message: `${areReady(done)} It isn't signed in on ${namesIn(left)} yet. Run /swarm-claude to sign in there at any time.` }
      : { works: false, message: why }
  for (let was = Date.now(); Date.now() < until && !signal.aborted; ) {
    const all = await ask(claudePlans).catch((error) => {
      if (error instanceof Problem && error.passes) return undefined
      throw error
    })
    if (all) {
      const found = places.map((place) => {
        const login = loginOn(all, plan.id, place.machine.id)
        return { place, login: login?.signingOut ? undefined : login }
      })
      const before = done.length
      done = found.flatMap(({ login }) => (login?.signedIn ? [login] : []))
      left = found.filter(({ login }) => !login?.signedIn).map(({ place }) => place)
      if (!left.length) return { works: true, message: areReady(done) }
      const open = found.filter(({ login }) => login?.signingIn && !login.signedIn)
      if (done.length > before) {
        until = Date.now() + LONGEST
        goesOn(`${areReady(done)} The page goes on with ${(open[0]?.place ?? left[0]!).name}.`)
      }
      const first = found[0]!.login
      wasReady ||= !!first?.canSignIn
      if (!open.length && !done.length) {
        // Before that, only something such as the download can have failed.
        if (first) return over((!wasReady && first.problem) || "This sign-in took too long, or you cancelled it.")
        return over("This sign-in was cancelled.")
      }
      idle = open.length ? 0 : idle + 1
      if (idle === MOST_IDLE) return over("")
      if (open.some(({ login }) => isGoingOn(login!))) was = Date.now()
      const problem = open.map(({ login }) => login!.problem).find(Boolean)
      if (problem && Date.now() - was > LONGEST_OBSTACLE) return over(problem)
    }
    await sleep(EVERY, undefined, { signal }).catch(() => {})
  }
  return over(`Signing in to ${plan.name} took too long.`)
}

const namesIn = (places: Place[]) => inList(places.map(({ name }) => name))

const areReady = (logins: ClaudePlan[]) => `Your agents on ${inList(logins.map(namesOf))} can use ${logins[0]!.name} now.`

const isGoingOn = ({ preparing, canSignIn }: ClaudePlan) => preparing !== null || canSignIn

function stateOf(plan: ClaudePlan) {
  if (plan.signingOut) return plan.login ? "Signing out" : "Removing"
  if (!plan.signedIn) return isGoingOn(plan) ? "Not finished" : "Not signed in"
  if (plan.problem) return "Can't be used"
  return plan.limitedUntil ? "Limit reached" : "Signed in"
}
