// What people have to know before another model goes on with a remote session, and the choice itself. It
// counts from the next prompt, as ADR 0041 says.

import { loginOn } from "./computers.ts"
import { look, reach, untilHeard } from "./remote.ts"
import { aiConnections, type ChatgptPlan, chatgptPlans, choose, modelOf, type Session } from "./server.ts"
import { isSharedId } from "./speaks.ts"
import { inLine } from "./text.ts"

/** An AI connection and a model of it, as one text. */
export type ModelId = string
export const partsOf = (id: ModelId) => {
  const [connection = "", ...model] = id.split("/")
  return { connection, model: model.join("/") }
}

export type Question = {
  title: string
  about: string
  options: { value: string; label: string; description?: string }[]
}

/** What to ask before the change. The first answer is the one that Enter gives, so it only changes the model if the
 * person chose that in the list. `names` has what OpenCode's list calls each model. */
export async function questionFor(
  now: Session,
  to: ModelId,
  wasChosen: boolean,
  names: (id: ModelId) => string,
): Promise<Question> {
  const from = modelOf(now)
  const about = [
    "The agent keeps its conversation, its files and its sandbox. If the conversation is too long for the new model, " +
      "its older part is replaced with a summary.",
  ]
  const { connection } = partsOf(to)
  if ((!from || partsOf(from).connection !== connection) && (await isClaudePlan(to)))
    about.push(
      "This is a Claude plan. The agent won't know what the model before it thought. It keeps your prompts, its replies, " +
        "pictures, and what its tools returned.",
    )
  if (now.state !== "idle" && from) about.push("The agent first finishes what it does now, with the model from before.")
  const change = { value: "change", label: "Change the model", description: "From this prompt on" }
  const stay = from
    ? { value: "keep", label: `Stay with ${names(from)}`, description: "Your prompt goes there" }
    : { value: "none", label: "Don't send the prompt" }
  return {
    title: `Go on with ${names(to)}?`,
    about: about.join("\n\n"),
    options: wasChosen ? [change, stay] : [stay, change],
  }
}

/** Why nobody can change the model of a session right now, if so. One that lost its AI connection can always get another.
 * At a limit, nobody may go on with something else, as ADR 0033 says. */
export async function whyFixed(now: Session, plans: () => Promise<ChatgptPlan[]>) {
  const model = modelOf(now)
  if (!model) return
  if (now.choices === undefined) return "The server can't change the model of a session yet. Ask its administrator to update it."
  const login = loginOn(await plans(), partsOf(model).connection, now.machineId ?? "")
  if (login?.limited)
    return "This session's ChatGPT plan has reached a limit, so its model can't be changed right now."
}

/** Whether nobody else gets the conversation. Shared models have one connection, but not one computer or owner. */
export const isSameService = (from: ModelId, to: ModelId) =>
  partsOf(from).connection === partsOf(to).connection && !isSharedId(partsOf(to).model)

/** Only plans and shared models say on which machines they work. */
async function isClaudePlan(id: ModelId) {
  const { connection, model } = partsOf(id)
  if (isSharedId(model)) return false
  const found = (await reach(aiConnections)).find((one) => one.id === connection)
  return Boolean(found?.machines) && !(await reach(chatgptPlans)).some((plan) => plan.id === connection)
}

/** Has the next prompt use it. The same request can arrive twice, because it names the state that the person saw. */
export async function change(remote: string, { choices }: Session, to: ModelId, left: AbortSignal) {
  const { connection, model } = partsOf(to)
  await untilHeard(
    (access) => choose(access, remote, connection, model, choices),
    "The connection was lost while the model changed, so your prompt wasn't sent. Send it again.",
    left,
  )
  return look(remote)
}

export const nameIn = (models: readonly { id: string; name: string }[]) => (id: ModelId) =>
  inLine(models.find((one) => one.id === id)?.name ?? partsOf(id).model)
