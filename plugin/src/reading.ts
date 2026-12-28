// Requests of remote agents that are too long for a question in OpenCode's terminal, which doesn't scroll. Once someone
// wants to read all of one, the plugin's part in OpenCode's server makes a form with the whole text. Other apps show it
// as it is. The terminal always covers it with a page of ours, where people can only allow it once they saw the end.

/** Lines that fit above the answers in a small terminal, and their letters. */
const FITS = 12
const WIDTH = 76

/** As much of a text as fits there. */
export function beginningOf(text: string) {
  const found: string[] = []
  let room = FITS
  for (const line of text.split("\n")) {
    if (room <= 0) break
    // Many letters of other languages take the place of two. Those that our own texts have don't.
    const width = /[^\x20-\x7e“”⟨⟩…]/.test(line) ? WIDTH / 2 : WIDTH
    const most = room * width
    // Not in the middle of a character.
    found.push(line.length > most ? line.slice(0, most).replace(/[\ud800-\udbff]$/, "") : line)
    room -= Math.max(1, Math.ceil(line.length / width))
  }
  return found.join("\n")
}

/** What a form with the whole text says about itself. */
export type Whole = { question: string; remote: string }

/** The first form of a session that a page has to cover. */
export const wholeIn = (forms: readonly { metadata?: unknown }[] | undefined) =>
  forms
    ?.map(({ metadata }) => (metadata as { swarm?: { whole?: Whole } } | undefined)?.swarm?.whole)
    .find((one) => one !== undefined)

/** Closes the form of each question that has one, and resolves once it is gone. */
const open = new Map<string, () => Promise<void>>()

/** Someone closed the page without an answer. */
export const goBack = async (question: string) => open.get(question)?.()

/** Shows the whole text with `show`, until it has an answer or someone goes back. */
export async function whileRead<T>(question: string, over: AbortSignal, show: (over: AbortSignal) => Promise<T>) {
  const back = new AbortController()
  const shown = show(AbortSignal.any([over, back.signal]))
  open.set(question, async () => {
    back.abort()
    await shown.catch(() => {})
  })
  try {
    return await shown
  } finally {
    open.delete(question)
  }
}
