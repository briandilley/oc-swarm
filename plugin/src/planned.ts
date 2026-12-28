// Plans for several agents, as the person sees them outside of the page where they read one.

import type { Context } from "@opencode/plugin/tui/context"

import type { Plan, PlanTask } from "./server.ts"
import { stateOf, type Tone } from "./state.ts"
import { inLine } from "./text.ts"

export const count = (amount: number, what: string) => `${amount} ${what}${amount === 1 ? "" : "s"}`
/** AI services have plans too, so this always says that it is about agents. */
export const nameOf = ({ tasks }: Plan) => `Plan for ${count(tasks.length, "agent")}`
/** For the person to approve or refuse. */
export const waits = ({ approvedAt, endedAt }: Plan) => !approvedAt && !endedAt

/** The same words as in the server's web pages. */
export function stateOfPlan(plan: Plan): { label: string; tone: Tone } {
  if (waits(plan)) return { label: "Waits for you", tone: "warning" }
  if (!plan.endedAt) return { label: "Running", tone: "info" }
  if (plan.endedBecause === "refused") return { label: "Refused", tone: "muted" }
  return { label: plan.endedBecause === "expired" ? "Too old" : "Ended", tone: "muted" }
}

/** What its agent does. Before the approval, there is nothing to say yet. */
export function stateOfTask({ session, state }: PlanTask, plan: Plan): { label: string; tone: Tone } | undefined {
  if (session) return stateOf(session)
  if (waits(plan)) return
  if (state === "started") return { label: "Session deleted", tone: "muted" }
  return state === "failed" || plan.endedAt ? { label: "Didn't start", tone: "muted" } : { label: "Waiting", tone: "warning" }
}

/** How the agents of a plan are doing, on one line. */
export function summary(plan: Plan): string {
  if (waits(plan)) return `${nameOf(plan)} waits for you`
  const amounts = new Map<string, number>()
  for (const task of plan.tasks) {
    const label = stateOfTask(task, plan)?.label.toLowerCase() ?? ""
    amounts.set(label, (amounts.get(label) ?? 0) + 1)
  }
  return `${count(plan.tasks.length, "agent")}: ${[...amounts].map(([label, amount]) => `${amount} ${label}`).join(", ")}`
}

export const askToEnd = ({ ui }: Context) =>
  ui.dialog.confirm({
    title: "End this plan?",
    message: "All of its agents stop, and those that wait never start. Their sessions and files stay, and you can go on with each of them.",
    label: { confirm: "End the plan", cancel: "Go on" },
  })

/** Has the person choose a plan, unless there is only one that isn't over. */
export async function choosePlan(
  { ui }: Context,
  /** The server's answer. */
  all: Plan[],
): Promise<string | undefined> {
  const [first, ...more] = all.filter(({ endedAt }) => !endedAt)
  if (first && !more.length) return first.id
  if (!all.length) {
    ui.toast.show({ message: "There are no plans yet. Ask your agent in OpenCode to have several remote agents work on something." })
    return
  }
  const order = [waits, (one: Plan) => !waits(one) && !one.endedAt, (one: Plan) => Boolean(one.endedAt)]
  return ui.dialog.select({
    title: "Plans for agents",
    placeholder: "Search plans",
    options: order.flatMap((belongs, index) =>
      all.filter(belongs).map((one) => ({
        title: one.tasks.map(({ title }) => inLine(title)).join(", "),
        value: one.id,
        description: nameOf(one),
        footer: stateOfPlan(one).label,
        category: ["Waits for you", "Running", "Earlier"][index]!,
      })),
    ),
  })
}
