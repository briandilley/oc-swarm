import { useEffect, useState } from "react"
import { useLocation, useNavigate } from "react-router"

import { request } from "./api"

const AFTER_SIGN_IN = "after-sign-in"

/** The path of a page here, also with a query, or the first page. Anyone can write an address such as `https://swarm.example//evil.test/`,
 * and by itself, its path `//evil.test/` is the address of another site. */
const ownPath = (path: string) => (/^\/(?!\/)[^\\]*$/.test(path) ? path : "/")

/** Sends this browser to the sign-in provider, which sends it back to one of our pages. */
export async function leave(path: string) {
  const { address } = await request<{ address: string }>("POST", path, null)
  location.assign(address)
  // Until the other page is there. This one may still come back as it was, with the browser's back button.
  await new Promise<void>((back) => addEventListener("pageshow", () => back(), { once: true }))
}

/** The same to sign in. The server always sends them to the first page then, so this one remembers where they were. */
export async function leaveToSignIn(pathname: string, search: string) {
  if (pathname === "/sign-in") sessionStorage.removeItem(AFTER_SIGN_IN)
  else sessionStorage.setItem(AFTER_SIGN_IN, ownPath(pathname + search))
  await leave("/sign-in/provider/start")
}

/** Takes someone who has just signed in at the provider to the page that they had wanted. */
export function useWantedPage() {
  const { pathname } = useLocation()
  const navigate = useNavigate()
  useEffect(() => {
    const wanted = sessionStorage.getItem(AFTER_SIGN_IN)
    sessionStorage.removeItem(AFTER_SIGN_IN)
    if (wanted && pathname === "/") navigate(ownPath(wanted), { replace: true })
  }, [])
}

/** How someone came back from the sign-in provider. The address only says it once, so that nobody sees it again after
 * loading the page anew, or sends it to others. */
export function useReturned() {
  const { pathname, search } = useLocation()
  const navigate = useNavigate()
  const [returned, setReturned] = useState(() => {
    const sent = new URLSearchParams(search)
    return { problem: sent.get("problem"), account: sent.get("account") }
  })
  useEffect(() => {
    if (returned.problem || returned.account) navigate(ownPath(pathname), { replace: true })
  }, [])
  return { ...returned, forget: () => setReturned({ problem: null, account: null }) }
}

/** What to say about a problem on the way back. Always our own words, because anyone can write an address. */
export function problemText(problem: string | null, provider: string) {
  const texts: Record<string, string> = {
    expired: "That took too long, or was already used. Try again.",
    canceled: `You didn't finish signing in at ${provider}.`,
    silent: `${provider} doesn't answer as it should. Try again later.`,
    wrong: `The server can't trust the answer from ${provider}. An administrator can see why under "People".`,
    closed: "This server was restored from a backup, and is closed until an administrator opens it.",
    unknown: `Nobody here has linked this account at ${provider}. If you have a password or passkey here, sign in with it, and then link the account under "How you sign in". Otherwise, ask an administrator for a sign-in link.`,
    another: `That isn't the account that you linked. Sign in at ${provider} with yours.`,
    unclear: "Something went wrong on the server. Try again.",
  }
  return problem && Object.hasOwn(texts, problem) ? texts[problem] : undefined
}
