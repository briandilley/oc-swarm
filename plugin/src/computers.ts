// People sign in to AI plans once for each computer. They only know their machines, so a computer is
// called by those of them that are on it. The server's web pages use this file too.

type OnComputer = {
  id: string
  name: string
  /** The same for all of the person's machines on one computer. Older servers don't say. */
  computer?: string
}

export type Computer<Machine> = { id: string; name: string; machines: Machine[] }

export function computersOf<Machine extends OnComputer>(machines: Machine[]): Computer<Machine>[] {
  const all = new Map<string, Machine[]>()
  for (const machine of machines) {
    const id = machine.computer ?? machine.id
    all.set(id, [...(all.get(id) ?? []), machine])
  }
  return [...all].map(([id, machines]) => ({ id, name: inList(machines.map(({ name }) => name)), machines }))
}

/** What someone has of a plan on one of their computers. The machines are all of theirs there. */
export type Login = { id: string; name: string; machines: { id: string; name: string }[]; signedIn: boolean }

/** A plan, which people see once however many computers they use it on. */
export type PlanOf<One> = { id: string; name: string; logins: One[] }

/** The server lists a plan again for each computer where it has a login. */
export function plansOf<One extends Login>(logins: One[]): PlanOf<One>[] {
  const all = new Map<string, PlanOf<One>>()
  for (const login of logins) {
    const plan = all.get(login.id)
    if (plan) plan.logins.push(login)
    else all.set(login.id, { id: login.id, name: login.name, logins: [login] })
  }
  return [...all.values()]
}

/** What a plan has on the computer of a machine. */
export const loginOn = <One extends Login>(logins: One[], plan: string, machine: string) =>
  logins.find(({ id, machines }) => id === plan && machines.some((one) => one.id === machine))

/** The computers where a plan has no login yet. Older servers take only one login for each plan. They
 * also don't say which machines share a computer. */
export const computersWithout = <Machine extends OnComputer>({ logins }: PlanOf<Login>, computers: Computer<Machine>[]) =>
  computers.filter(({ machines }) => machines.every(({ id, computer }) => computer && !logins.some((login) => login.machines.some((one) => one.id === id))))

/** Such as "Linux tower and Build box". Names only some if there are many. Each can be such a list itself. */
export function inList(names: string[]) {
  const and = names.some((name) => name.includes(" and ")) ? ", and " : " and "
  if (names.length > 3) return `${names.slice(0, 2).join(", ")}${and}${names.length - 2} more`
  return names.length > 1 ? `${names.slice(0, -1).join(", ")}${and}${names.at(-1)}` : (names[0] ?? "")
}

/** Why a plan is still in the list. Only the agent daemon can delete a login, or tell that there is none. */
export const leaving = (login: boolean) =>
  login
    ? "Your login is still on that computer. It is deleted as soon as the computer is online and has room to do that."
    : "It goes away as soon as the computer is online and has room to check that no login is left there."

/** The page where people sign in to a Claude plan on the computer of a machine. With others, it goes on with those after
 * that. Older servers ignore the machines. */
export function pageOf(id: string, machine: string, others: string[] = []) {
  const all = others.length ? [machine, ...others].map((one) => ["also", one]) : []
  return `/ai/claude/${encodeURIComponent(id)}?${new URLSearchParams([["machine", machine], ...all])}`
}
