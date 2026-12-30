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

/** Such as "Linux tower and Build box". Names only some if there are many. */
export function inList(names: string[]) {
  if (names.length > 3) return `${names.slice(0, 2).join(", ")} and ${names.length - 2} more`
  return names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : (names[0] ?? "")
}
