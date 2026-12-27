// What an agent changed in its sandbox. The server's web pages use this file too.

/** What is different in a sandbox since its session started. */
export type Changes = {
  files: ChangedFile[]
  /** How many more files changed. */
  more: number
  /** How many files `.gitignore` leaves out. */
  ignored: number
}
export type ChangedFile = {
  path: string
  kind: "new" | "changed" | "deleted"
  added: number
  removed: number
  /** Missing if the note says why. */
  patch: string | null
  note: string | null
}

export const KINDS: Record<ChangedFile["kind"], string> = { new: "New", changed: "Changed", deleted: "Deleted" }

/** What to say about a file that has no lines to show. */
export const instead = ({ note }: ChangedFile) => note ?? "This file is empty."

const count = (many: number, one: string) => `${many.toLocaleString()} ${one}${many === 1 ? "" : "s"}`

export const notShown = (more: number, where: string) => `${count(more, "more file")} changed. ${where} to see them all.`
export const leftOut = (ignored: number) =>
  `${count(ignored, "file")} not shown, because a .gitignore file leaves ${ignored === 1 ? "it" : "them"} out.`

/** Lines next to each other that are all new, all gone or all as before. */
export type Run = { sign: "+" | "-" | "@" | " "; text: string }
/** Some lines of a patch, counted from one. */
export type Part = { first: number; last: number; runs: Run[] }

const MOST_LINES = 500
const LONGEST = 40_000

const signOf = (line: string): Run["sign"] =>
  line.startsWith("+") ? "+" : line.startsWith("-") ? "-" : /^(@@|\\)/.test(line) ? "@" : " "

/** Cuts a patch into parts that can be drawn at once. One after the other, they are all of
 * it. Only a line that is too long for one part continues in the next. */
export function inParts(patch: string): Part[] {
  const parts: Part[] = []
  let part: Part | undefined
  let room = 0
  for (const [index, line] of patch.split("\n").entries()) {
    const sign = signOf(line)
    let rest = line
    do {
      if (!part || room <= 0 || index - part.first + 1 >= MOST_LINES) {
        part = { first: index + 1, last: index + 1, runs: [] }
        parts.push(part)
        room = LONGEST
      }
      let end = Math.min(room, rest.length)
      // Not in the middle of a character.
      if (end < rest.length && /[\ud800-\udbff]/.test(rest[end - 1] ?? "")) end += 1
      const text = rest.slice(0, end)
      const before = part.runs.at(-1)
      if (before?.sign === sign) before.text += `\n${text}`
      else part.runs.push({ sign, text })
      part.last = index + 1
      room -= end + 1
      rest = rest.slice(end)
    } while (rest)
  }
  return parts
}
