// Has the person connect their accounts at GitHub. They enter a short code there, and GitHub's own `gh` beside the
// server gets the login. This device only sees the code and the accounts' names.

import type { Context } from "@opencode/plugin/tui/context"
import { setTimeout as sleep } from "node:timers/promises"

import { openInBrowser } from "./browser.ts"
import {
  type Access,
  confirmGit,
  connectGit,
  disconnectGit,
  type GitAccount,
  gitAccounts,
  type GitConnecting,
  gitConnecting,
  Problem,
  stopConnectingGit,
} from "./server.ts"
import { inLine } from "./text.ts"

/** Not from the server, so that nobody is sent anywhere else. */
export const CODE_PAGE = "https://github.com/login/device"
const APPS = "https://github.com/settings/apps"
const EVERY = 2_000
/** GitHub's codes have eight letters or digits. */
const CODE = /^[A-Z0-9]{4}-[A-Z0-9]{4}$/

const REACHES =
  "You enter a short code at GitHub. With the login that comes from that, the sandboxes that you choose can:\n\n" +
  "• read and change every repository of your account, also later ones and those of your organizations\n" +
  "• open, approve and merge pull requests, also in other people's projects\n" +
  "• change GitHub Actions workflows, and write gists\n\n" +
  "An agent that works without asking can do all of this without asking you. " +
  "GitHub can't limit this login to some repositories, and calls it GitHub CLI. You can end it here at any time."

const STILL_WORKS = "GitHub isn't answering, so a copy of the login could still work, for 8 hours at most. The server keeps trying to end it."

/** What this needs from the rest of the plugin. */
export type Helpers = {
  context: Context
  ask: <T>(request: (access: Access) => Promise<T>) => Promise<T>
  patiently: <T>(answer: Promise<T>, message?: string) => Promise<T>
  tell: (title: string, message: string) => Promise<void>
  /** Where the person chooses which sandboxes may use an account. */
  page: () => string
  /** Ends with the plugin. */
  signal: AbortSignal
}

/** Shows the person's accounts, and connects or disconnects them. */
export async function openGitHub(helpers: Helpers) {
  const { context, ask, patiently } = helpers
  const [all, now] = await patiently(Promise.all([ask(gitAccounts), ask(gitConnecting)]))
  if (now?.state === "waiting") return enterCode(helpers, now, all)
  // Such as after closing that question.
  const unanswered = all.find(({ account, confirmed }) => account && !confirmed)
  if (unanswered) return isItYours(helpers, unanswered.id, unanswered.account!)
  if (!all.length) return connect(helpers, all)
  const chosen = await context.ui.dialog.select<GitAccount | "another">({
    title: "Your accounts at GitHub",
    placeholder: "Search accounts",
    options: [
      ...all.map((one) => ({ title: nameOf(one), value: one, description: about(one), footer: one.signedIn ? "Connected" : "Login ended" })),
      { title: "Connect another account", value: "another" as const },
    ],
  })
  if (!chosen) return
  if (chosen === "another") return connect(helpers, all)
  await openAccount(helpers, chosen, all)
}

async function openAccount(helpers: Helpers, account: GitAccount, all: GitAccount[]) {
  const { context, ask, patiently, tell, page } = helpers
  const { dialog } = context.ui
  const name = nameOf(account)
  const again = { title: "Connect it again", value: "again" as const }
  const chosen = await dialog.select({
    title: name,
    options: [
      ...(account.signedIn ? [] : [again]),
      { title: "Choose its sandboxes", value: "sandboxes" as const, description: "On the web page" },
      ...(account.signedIn && account.kind === "app" ? [{ ...again, description: "To reach all of your repositories" }] : []),
      { title: "Disconnect it", value: "disconnect" as const },
    ],
  })
  if (chosen === "again") return connect(helpers, all)
  if (chosen === "sandboxes") {
    if (process.env.SSH_CONNECTION || !(await openInBrowser(page()))) await tell("Choose its sandboxes", `Open ${page()} in your browser.`)
    return
  }
  if (chosen !== "disconnect") return
  const sure = await dialog.confirm({
    title: `Disconnect ${name}?`,
    message: "This ends the login at GitHub, so git and gh in your sandboxes can't use it any more. Your sessions go on without it.",
    label: { confirm: "Disconnect", cancel: "Cancel" },
  })
  if (!sure) return
  const { ended } = await patiently(ask((access) => disconnectGit(access, account.id)), "Ending the login…")
  const app = account.kind === "app" ? ` The app that you created is still at GitHub. If you don't need it, delete it at ${APPS}.` : ""
  await tell(`${name} is disconnected`, `${ended ? "The login doesn't work any more." : STILL_WORKS}${app}`)
}

async function connect(helpers: Helpers, before: GitAccount[]) {
  const { context, ask, patiently } = helpers
  const answer = context.ui.dialog.confirm({
    title: "Connect GitHub",
    message: REACHES,
    label: { confirm: "Get a code", cancel: "Cancel" },
  })
  context.ui.dialog.set({ size: "large" })
  if (!(await answer)) return
  const now = await patiently(ask(connectGit), "Getting a code from GitHub…")
  if (now?.state === "waiting") await enterCode(helpers, now, before)
}

/** Shows the code until someone has entered it. Closing this stops it. */
async function enterCode(helpers: Helpers, { code, until }: { code: string; until: string }, before: GitAccount[]) {
  const { context, ask, signal } = helpers
  const { dialog } = context.ui
  if (!CODE.test(code)) throw new Problem("The server sent something that isn't a code of GitHub's. Ask its administrator to update it.")
  const copied = context.renderer.copyToClipboardOSC52(code)
  // Over SSH, a browser would open on the other computer, if at all.
  const opened = !process.env.SSH_CONNECTION && (await openInBrowser(CODE_PAGE))
  const time = new Date(until).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
  let closed = false
  const shown = dialog
    .alert({
      title: `Your code is ${code}`,
      message:
        `${opened ? "Enter it on GitHub's page, which opened in your browser" : "Open this page in a browser, on any device, and enter it there"}` +
        `${copied ? ". It is in your clipboard too" : ""}:\n\n${CODE_PAGE}\n\n` +
        "GitHub takes the account that your browser is signed in to there, so change it first if you want another one. Allow GitHub CLI. " +
        "If organizations have Authorize beside them, press it for each that you work with.\n\n" +
        `This goes on by itself then. The code works until ${time}. Closing this stops it.\n\n` +
        "Only enter a code that you see here yourself. If someone sends you one, they want to get into your account.",
    })
    .then(() => void (closed = true))
  dialog.set({ size: "large" })
  let now: GitConnecting = null
  for (;;) {
    await Promise.race([shown, sleep(EVERY, undefined, { signal, ref: false })])
    // The person may have entered it right before they closed this.
    const answer = await ask(gitConnecting).catch((error) => {
      if (error instanceof Problem && error.passes && !closed) return undefined
      throw error
    })
    if (answer === undefined) continue
    now = answer
    if (now?.state !== "waiting") break
    if (closed) return void (await ask(stopConnectingGit))
  }
  if (!closed) dialog.clear()
  // Stopped on the web page, or the server started again and knows nothing of it.
  if (!now) return closed ? undefined : helpers.tell("GitHub isn't connected", "That code doesn't work any more. Run /swarm-github for a new one.")
  if (now.state === "failed") return helpers.tell("GitHub isn't connected", `${now.reason}\n\nRun /swarm-github for a new code.`)
  if (!now.confirmed) await isItYours(helpers, now.id, now.account)
  else await connected(helpers, now.account)
  // The new connection has replaced it.
  const old = before.find(({ kind, account }) => kind === "app" && account?.toLowerCase() === now.account.toLowerCase())
  if (old) await helpers.tell("You don't need the old app any more", `The new connection works without it. You can delete OpenCode Swarm at ${APPS}.`)
}

/** Anyone who has the code can enter it, also with another account. */
async function isItYours(helpers: Helpers, id: string, account: string) {
  const { context, ask, patiently, tell, page } = helpers
  const name = inLine(account)
  const answer = context.ui.dialog.select({
    title: `Is ${name} your account?`,
    placeholder: "Someone entered the code with it",
    options: [
      { title: "Yes, for all my personal sandboxes", value: "all" as const, description: "Also later ones" },
      { title: "Yes, and I choose the sandboxes", value: "some" as const, description: "On the web page" },
      { title: "No, disconnect it", value: "no" as const },
    ],
  })
  context.ui.dialog.set({ size: "large" })
  const chosen = await answer
  if (!chosen) return tell(`No sandbox can use ${name} yet`, "Run /swarm-github to say whether it is your account.")
  if (chosen === "no") {
    const { ended } = await patiently(ask((access) => disconnectGit(access, id)), "Ending the login…")
    return tell(`${name} is disconnected`, ended ? "The login doesn't work any more." : STILL_WORKS)
  }
  await patiently(ask((access) => confirmGit(access, id, chosen === "all")))
  if (chosen === "all") return connected(helpers, account)
  await tell(`Connected as ${name}`, `Choose the sandboxes that may use it at ${page()}.`)
}

const connected = ({ tell, page }: Helpers, account: string) =>
  tell(`Connected as ${inLine(account)}`, `git and gh in your sandboxes can use it now. To turn it off for one of them, open ${page()}.`)

const nameOf = ({ account }: GitAccount) => (account ? inLine(account) : "An app that you haven't finished")

const about = ({ kind, usual }: GitAccount) =>
  [kind === "app" && "Only repositories that you chose", usual && "Usual account"].filter(Boolean).join(", ")
