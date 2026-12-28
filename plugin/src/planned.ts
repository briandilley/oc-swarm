// Plans for several agents, as the person sees them outside of the page where they read one.

import type { Context } from "@opencode/plugin/tui/context"

import type { Plan } from "./server.ts"
import type { Tone } from "./state.ts"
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
