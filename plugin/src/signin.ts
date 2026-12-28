// Has the person sign in to an MCP server at a web address, for sharing it.

import type { Context } from "@opencode/plugin/tui/context"

import { waitForAnswer } from "./answer.ts"
import { listen } from "./callback.ts"
import type { Web } from "./configured.ts"
import { backTo, begin, clientFor, EXAMPLE_PORT, findSignIn, finish, linkTo, portOf } from "./oauth.ts"
import { type SignIn, timed } from "./signins.ts"
import { inLine } from "./text.ts"
import type { Wants } from "./web.ts"

/** Returns nothing if they change their mind. */
export async function signInTo(from: {
  context: Context
  /** As people see them. */
  name: string
  file: string
  is: Web
  wants: Wants
  /** Which sign-in to the swarm this belongs to. */
  account: string
  left: AbortSignal
  patiently: <T>(answer: Promise<T>, message: string) => Promise<T>
}): Promise<SignIn | undefined> {
  const { context, name, file, is, wants, account, left, patiently } = from
  const server = await patiently(findSignIn(is, wants), `Asking “${name}” where to sign in…`)
  const agreed = await context.ui.dialog.confirm({
    title: `“${name}” wants you to sign in`,
    message: [
      `The page is at ${inLine(new URL(server.page).origin)}`,
      "Only go on if you know that address and expect it here.",
      "This sign-in is only for sharing. It stays on this computer, and it ends when you stop sharing.",
    ].join("\n\n"),
    label: { confirm: "Sign in", cancel: "Cancel" },
  })
  if (!agreed) return
  const oauth = is.oauth || {}
  // Without one, they copy the address from their browser.
  const listener = await listen((port) => backTo(oauth, port), portOf(oauth))
  const close = () => listener?.close()
  left.addEventListener("abort", close)
  try {
    const back = backTo(oauth, listener?.port ?? (portOf(oauth) || EXAMPLE_PORT))
    const client = await patiently(clientFor(server, oauth, back, { name, file }), "Getting ready to sign in…")
    const going = begin(back)
    const link = { address: linkTo(server, client, going), state: going.state }
    const answer = await waitForAnswer(context, `Sign in for “${name}”`, link, listener, `http://${new URL(back).hostname}`)
    if (!answer) return
    const tokens = timed(await patiently(finish(server, client, going, answer), "Signing you in…"))
    const { issuer, resource, token, revoke, near } = server
    return { account, address: is.url, server: { issuer, resource, token, revoke, near }, client, tokens }
  } finally {
    left.removeEventListener("abort", close)
    close()
  }
}
