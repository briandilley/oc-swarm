/**
 * Reads lines of JSON as they arrive, some at a time. Reading again only after drawing
 * keeps the page usable, and slows down whoever sends too fast.
 */
export async function* batches<T>(response: Response): AsyncGenerator<T[]> {
  const reader = response.body?.getReader()
  if (!reader) return
  const decoder = new TextDecoder()
  let rest = ""
  while (true) {
    const { done, value } = await reader.read()
    if (done) return
    const lines = (rest + decoder.decode(value, { stream: true })).split("\n")
    rest = lines.pop() ?? ""
    if (lines.length === 0) continue
    yield lines.map((line) => JSON.parse(line) as T)
    await drawn()
  }
}

/** Hidden pages don't draw, so don't wait for that forever. */
const drawn = () =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, 100)
    requestAnimationFrame(() => {
      clearTimeout(timer)
      resolve()
    })
  })
