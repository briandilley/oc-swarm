// Has the person sign in on a page in their browser, and waits for the address that this leads to.
// Over SSH, or without a browser, they paste it.

import type { Context } from "@opencode/plugin/tui/context"
import { setTimeout as sleep } from "node:timers/promises"

import { openInBrowser } from "./browser.ts"
import type { Listener } from "./callback.ts"
import { Problem } from "./server.ts"

/** How long a link works. */
export const LONGEST_SIGN_IN = 15 * 60_000

export type Link = {
  address: string
  /** Comes back with the answer, so that nothing else counts as one. */
  state: string
}

/** Finds the address in what someone pasted, or says what is wrong with it. */
export type Read = (text: string) => { address: string; problem?: undefined } | { problem: string }

/** Opens the link, and returns the address that its page then leads to, which begins with `back`. */
export async function waitForAnswer(
  context: Context,
  title: string,
  link: Link,
  listener: Listener | undefined,
  back = "http://127.0.0.1",
  read: Read = (text) => pasted(text, link, back),
) {
  const { dialog } = context.ui
  const over = new AbortController()
  const came = listener?.expect(link.state) ?? new Promise<never>(() => {})
  const late = sleep(LONGEST_SIGN_IN, undefined, { signal: over.signal, ref: false }).catch(() => new Promise<never>(() => {}))
  // Over SSH, a browser would open on the other computer, if at all.
  let opened = !process.env.SSH_CONNECTION && (await openInBrowser(link.address))
  let mistake = ""
  let copied = false
  try {
    for (;;) {
      // It is too long to select without a mistake. Terminals also do this over SSH, if they can.
      if (!opened) copied ||= context.renderer.copyToClipboardOSC52(link.address)
      const description = `${mistake}${opened ? OPENED : byHand(link, copied)}${paste(back)}${opened ? NO_PAGE : ""}`
      const typed = dialog.prompt({ title, description, placeholder: `${back}:…` })
      if (!opened) dialog.set({ size: "xlarge" })
      const answer = await Promise.race([
        typed,
        came.then((address) => ({ address })),
        late.then(() => ({ address: undefined })),
      ])
      if (typeof answer === "object") {
        dialog.clear()
        if (!answer.address) throw new Problem("This sign-in took too long, so its link doesn't work any more.", 409)
        return answer.address
      }
      if (answer === undefined) return
      mistake = ""
      if (answer.trim()) {
        const found = read(answer.trim())
        if (found.problem === undefined) return found.address
        mistake = `${found.problem}\n\n`
      }
      // Nothing opened, although it looked like that.
      else opened = false
    }
  } finally {
    over.abort()
  }
}

const OPENED = "Sign in on the page that opened in your browser. This goes on by itself then.\n\n"
const NO_PAGE = "\n\nIf no page opened, press enter to see the link."
const byHand = ({ address }: Link, copied: boolean) =>
  `Open this link in a browser, on any device, and sign in there${copied ? ". It is in your clipboard too" : ""}:\n\n${address}\n\n`
const paste = (back: string) =>
  "If your browser says that it can't open the page after that, copy the whole address of that page, and paste it here. " +
  `It starts with ${back}.`

/** The right address, if someone copied that. Some browsers leave out its start. */
function pasted(text: string, link: Link, back: string): ReturnType<Read> {
  const { hostname, host } = new URL(back)
  const url = URL.parse(text.startsWith(`${host}:`) || text.startsWith(`${host}/`) ? `http://${text}` : text)
  const isIt = url?.hostname === hostname && url.searchParams.get("state") === link.state
  return isIt ? { address: url.href } : { problem: "That isn't the address of the page that opened after signing in. Copy all of it." }
}
