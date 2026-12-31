/** What changed between two texts, line by line. */
export type Line = { kind: "same" | "added" | "removed"; text: string }

/** Lines that stayed the same around each change, so that people see where it is. */
const AROUND = 2

/** Good for scripts. A text with thousands of lines would take too long. */
export function difference(before: string, after: string): Line[] {
  const [old, now] = [before.trimEnd().split("\n"), after.trimEnd().split("\n")]
  // How many lines are the same from here on, at best.
  const same = Array.from({ length: old.length + 1 }, () => new Array<number>(now.length + 1).fill(0))
  const at = (i: number, j: number) => same[i]?.[j] ?? 0
  for (let i = old.length - 1; i >= 0; i -= 1)
    for (let j = now.length - 1; j >= 0; j -= 1)
      same[i]![j] = old[i] === now[j] ? at(i + 1, j + 1) + 1 : Math.max(at(i + 1, j), at(i, j + 1))
  const all: Line[] = []
  let [i, j] = [0, 0]
  while (i < old.length || j < now.length) {
    const [was, is] = [old[i], now[j]]
    if (was !== undefined && was === is) {
      all.push({ kind: "same", text: was })
      i += 1
      j += 1
    } else if (is === undefined || (was !== undefined && at(i + 1, j) >= at(i, j + 1))) {
      all.push({ kind: "removed", text: was ?? "" })
      i += 1
    } else {
      all.push({ kind: "added", text: is })
      j += 1
    }
  }
  return all
}

/** Only what changed, and a little around it. Parts that are left out become null. */
export function onlyChanges(lines: Line[]): (Line | null)[] {
  const isNear = (index: number) =>
    lines.slice(Math.max(0, index - AROUND), index + AROUND + 1).some(({ kind }) => kind !== "same")
  const shown: (Line | null)[] = []
  lines.forEach((line, index) => {
    if (isNear(index)) shown.push(line)
    else if (shown.at(-1) !== null) shown.push(null)
  })
  return shown
}
