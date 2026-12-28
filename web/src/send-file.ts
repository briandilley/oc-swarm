// Sends a file from this device, for the files of a sandbox and those of a prompt.

import { client } from "./api"

/** What became of a file that was sent. */
export type Sent<Answer> = {
  /** 0 if there was no answer. */
  status: number
  answer: Partial<Answer>
  /** What to say unless it arrived. */
  problem: string
  /** Whether the same file could still arrive later. */
  again: boolean
  /** Whether all of it left the browser. Then it may have arrived, even if the page heard nothing. */
  whole: boolean
}

export async function sendFile<Answer>(
  method: "POST" | "PUT",
  address: string,
  file: File,
  signal: AbortSignal,
  progress: (sent: number) => void,
): Promise<Sent<Answer>> {
  let whole = false
  const [status, text] = await new Promise<[number, string]>((done) => {
    // `fetch` doesn't say how much it has sent.
    const sender = new XMLHttpRequest()
    sender.open(method, address)
    sender.upload.onprogress = ({ loaded }) => progress(loaded)
    sender.upload.onload = () => (whole = true)
    sender.onload = () => done([sender.status, sender.responseText])
    sender.onerror = sender.onabort = () => done([0, ""])
    signal.addEventListener("abort", () => sender.abort())
    sender.send(file)
  })
  if (signal.aborted) return { status: 0, answer: {}, problem: "Canceled", again: false, whole }
  // Shows the sign-in page if that is why.
  if (status === 401) client.invalidateQueries({ queryKey: ["/status"] })
  if (status) {
    const answer = parsed<Answer>(text)
    return { status, answer, problem: answer.error ?? "The server gave an unexpected answer.", again: canPass(status), whole }
  }
  // The browser says the same about a broken connection and a file that is gone.
  if (await isReadable(file))
    return { status, answer: {}, problem: "This was cut off. Check your connection, then try again.", again: true, whole }
  const problem = "Your browser can't read this file any more. It may have been moved, changed or deleted. Choose it again."
  return { status, answer: {}, problem, again: false, whole }
}

/** The server says 409 if something is in the way right now. Others are too slow, too many or down. */
const canPass = (status: number) => [408, 409, 429].includes(status) || status >= 500

const isReadable = (file: File) =>
  file.slice(0, 1).arrayBuffer().then(
    () => true,
    () => false,
  )

function parsed<Answer>(text: string): Partial<Answer> & { error?: string } {
  try {
    return JSON.parse(text) ?? {}
  } catch {
    return {}
  }
}
