// Asks the person which of their MCP servers remote agents may use. Nothing is shared before
// they saw the exact command or address, where it comes from, and that it works outside the sandbox.

import type { Context } from "@opencode/plugin/tui/context"
import { randomUUID } from "node:crypto"

import type { Account } from "./account.ts"
import { type Configured, folderOf, isWeb, keysIn, type Local, markOf, playwright, problemWith, secretsOf, type Web, without } from "./configured.ts"
import { Failure } from "./mcp.ts"
import { HAS_ADDRESSES, versionAt } from "./server.ts"
import { accountOf, type Choice, connect, NO_ADDRESSES, type Sharing } from "./sharing.ts"
import { inLine, visible } from "./text.ts"

/** More doesn't fit in a small terminal, and nobody can agree to what they can't see. */
const LONGEST_COMMAND = 400
/** The server's limit. */
const MOST_TOOLS = 64
const LONGEST_COMPLAINT = 400
/** Enough of a key to recognize it. */
const BEGINNING = 8

export async function chooseShared(from: {
  context: Context
  sharing: Sharing
  account: Account
  directory: string
  configured: Configured[]
  left: AbortSignal
  patiently: <T>(answer: Promise<T>, message: string) => Promise<T>
  system?: NodeJS.Platform
}) {
  const { context, sharing, account, directory, configured, system = process.platform } = from
  const { dialog, format, toast } = context.ui
  if (system === "win32") {
    // Nothing there would surely end everything that an MCP server started.
    const message = "On Windows, OpenCode can't share MCP servers with remote agents yet. It works on macOS and Linux."
    return dialog.alert({ title: "Not on Windows yet", message })
  }
  const shared = sharing.choices(account)
  const names = new Set([...configured.map(({ name }) => name), ...shared.map(({ name }) => name)])
  if (!names.size) {
    const message = "OpenCode has no MCP servers here. Add one to its settings, then run /swarm-share again."
    return dialog.alert({ title: "Nothing to share", message })
  }
  const name = await dialog.select({
    title: "Which MCP server should your remote agents use?",
    placeholder: "Search MCP servers",
    options: [...names].map((name) => {
      const before = shared.find((one) => one.name === name)
      const { is } = configured.find((one) => one.name === name) ?? {}
      const cant = is && isWeb(is) && problemWith(is)
      const state = before ? (sharing.isShared(before.id) ? "Shared" : "Not shared here") : cant ? "Can't be shared yet" : ""
      return { title: inLine(name), value: name, description: is && whereIs(is), footer: state }
    }),
  })
  if (name === undefined) return

  const { is, file = "" } = configured.find((one) => one.name === name) ?? {}
  const before = shared.find((one) => one.name === name)
  let again = false
  if (before && is && markOf(is, before.salt) !== before.mark) {
    const what = await dialog.select({
      title: `“${inLine(name)}” isn't what you shared`,
      options: [
        { title: "Look at it", value: "look", description: "Then you can share this one instead" },
        { title: "Stop sharing the other one", value: "stop" },
      ],
    })
    if (!what) return
    again = what === "look"
  }
  if (before && !again) {
    const stop = await dialog.confirm({
      title: `Stop sharing “${inLine(name)}”?`,
      message: "Whatever your remote agents do with it right now ends at once. What they did already stays.",
      label: { confirm: "Stop sharing", cancel: "Keep sharing" },
    })
    if (!stop) return
    await sharing.remove(before.id)
    return toast.show({ message: `Your remote agents can't use “${inLine(name)}” any more.`, variant: "success" })
  }

  // It was just taken out of the settings.
  if (!is) return
  if (isWeb(is)) {
    const why = (versionAt(account.server) ?? HAS_ADDRESSES) < HAS_ADDRESSES ? NO_ADDRESSES : problemWith(is)
    if (why) return dialog.alert({ title: `“${inLine(name)}” can't be shared yet`, message: why })
  }
  const about = { context, name: inLine(name), file: inLine(format.path(file)), directory }
  const agreed = isWeb(is) ? await agreeToAddress(about, is) : await agreeToStart(about, is)
  if (!agreed) return
  const choice: Omit<Choice, "tools" | "mark"> = {
    id: randomUUID(),
    name,
    ...(isWeb(is) ? { address: new URL(is.url).origin } : {}),
    directory,
    salt: randomUUID(),
    ...agreed,
    account: accountOf(account),
  }
  const mark = markOf(is, choice.salt)
  let tools: Choice["tools"]
  try {
    const message = isWeb(is) ? `Asking “${inLine(name)}” for its tools…` : `Starting “${inLine(name)}” to see its tools…`
    tools = await from.patiently(toolsOf(choice, is, from.left), message)
  } catch (error) {
    const { message, cause } = error as Failure
    // Only shown here, because it may have secrets.
    const why = typeof cause === "string" ? cause.trim().slice(-LONGEST_COMPLAINT) : cause instanceof Error ? cause.message : message
    const [title, shown] = [isWeb(is) ? "can't be used" : "didn't start", visible(why)]
    const fits = shown.length > LONGEST_COMPLAINT ? `${shown.slice(0, LONGEST_COMPLAINT)}…` : shown
    return dialog.alert({ title: `“${inLine(name)}” ${title}`, message: fits })
  }
  if (!tools.length || tools.length > MOST_TOOLS) {
    const message = tools.length
      ? `It has ${tools.length} tools, and ${MOST_TOOLS} is the most that agents can get from one MCP server.`
      : "It has no tools."
    return dialog.alert({ title: `“${inLine(name)}” can't be shared`, message })
  }
  await sharing.add({ ...choice, mark, tools })
  toast.show({
    title: `Your remote agents can use “${inLine(name)}”`,
    message: `It has ${tools.length} ${tools.length === 1 ? "tool" : "tools"}. Run /swarm-share again to stop sharing it.`,
    variant: "success",
  })
}

type About = { context: Context; name: string; file: string; directory: string }
const label = { confirm: "Continue", cancel: "Cancel" }

/** Shows what starts, and returns how the person wants it, if they do. */
async function agreeToStart({ context, name, file, directory }: About, local: Local) {
  const { dialog, format } = context.ui
  const known = playwright(local)
  const command = commandOf(local.command)
  const settings = Object.keys(local.environment).map(inLine).join(", ")
  const folder = known?.anywhere ? "An empty one" : inLine(format.path(folderOf(local, directory)))
  if (command.length + settings.length + folder.length > LONGEST_COMMAND) {
    const message = "Its command is too long to show here, and you should see what you share. Put it in a script, then try again."
    return void (await dialog.alert({ title: `“${name}” can't be shared`, message }))
  }
  // In two parts, so that all of it fits on the screen.
  const seen = await dialog.confirm({
    title: `Is this the “${name}” that you mean?`,
    message: [
      command,
      `From: ${file}`,
      `Folder: ${folder}`,
      ...(settings ? [`Settings: ${settings}`, "The values of those stay on this computer."] : []),
    ].join("\n\n"),
    label,
  })
  if (!seen) return
  const agreed = await dialog.confirm({
    title: `Share “${name}” with your remote agents?`,
    message: [
      "Its tools work outside the sandbox, on this computer and in your network. Each session gets a copy of its own, and " +
        "asks you before it uses that for the first time. This only works while OpenCode is open.",
      ...(known ? [] : [CANT_TELL]),
    ].join("\n\n"),
    label,
  })
  if (!agreed) return
  let emptyProfile = Boolean(known)
  if (!known) {
    if (!(await sure(dialog, `Share “${name}”?`, "Share it"))) return
  } else if (!known.isolated) {
    const profile = await dialog.select({
      title: "Which browser profile may agents use?",
      options: [
        { title: "An empty one", value: "empty", description: "Without your sign-ins" },
        { title: "The one from your settings", value: "own", description: "With your sign-ins" },
      ],
      current: "empty",
    })
    if (!profile) return
    if (profile === "own") {
      const own = await dialog.confirm({
        title: "Let agents act as you?",
        message:
          "Agents can use every site where you signed in with that browser, and see what you see there. Those sites " +
          "can't tell them from you. A page that an agent reads may also try to talk it into something.",
        label,
      })
      if (!own || !(await sure(dialog, "Share it with your own profile?", "Share it with my profile"))) return
      emptyProfile = false
    }
  }
  return { emptyProfile }
}

/** The same for one at a web address. */
async function agreeToAddress({ context, name, file }: About, { url, headers }: Web) {
  const { dialog } = context.ui
  // As it is really asked for, so that no other letters look like the ones that people know.
  const address = inLine(new URL(url).href)
  const names = Object.keys(headers).map(inLine).join(", ")
  if (address.length + names.length > LONGEST_COMMAND) {
    const message = "Its address and the names of its headers are too long to show here, and you should see what you share."
    return void (await dialog.alert({ title: `“${name}” can't be shared`, message }))
  }
  const keys = keysIn(url).map((key) => `“${inLine(key.slice(0, BEGINNING))}…”`)
  const seen = await dialog.confirm({
    title: `Is this the “${name}” that you mean?`,
    message: [
      address,
      `From: ${file}`,
      ...(keys.length ? [`${keys.join(" and ")} in it looks like a key. The swarm and your agents don't get it.`] : []),
      ...(names ? [`Headers: ${names}`, "The values of those only go to this address."] : []),
    ].join("\n\n"),
    label,
  })
  if (!seen) return
  const agreed = await dialog.confirm({
    title: `Share “${name}” with your remote agents?`,
    message:
      "Agents get what you can do there, and that service can't tell them from you. Each session asks you before it uses " +
      "it for the first time. This only works while OpenCode is open.",
    label,
  })
  if (!agreed || !(await sure(dialog, `Share “${name}”?`, "Share it"))) return
  return { emptyProfile: false }
}

const CANT_TELL =
  "The swarm can't tell whether this opens a browser. If it does, agents may use your profile and sign-ins. They could " +
  "then act as you."

/** Pressing enter too often shares nothing. */
async function sure(dialog: Context["ui"]["dialog"], title: string, share: string) {
  const answer = await dialog.select({
    title,
    options: [
      { title: "Don't share", value: false },
      { title: share, value: true },
    ],
    current: false,
  })
  return answer === true
}

async function toolsOf(choice: Pick<Choice, "directory" | "emptyProfile">, is: Local | Web, left: AbortSignal) {
  const copy = await connect(choice, is, left)
  try {
    return without(secretsOf(is), await copy.tools(left))
  } finally {
    copy.end()
  }
}

/** The command so that people see where each part ends, and all that is in it. */
const commandOf = (command: string[]) =>
  command.map((one) => (/^[\w@%+=:,./~-]+$/.test(one) ? one : JSON.stringify(inLine(one)))).join(" ")

/** In a list, where a key in an address doesn't have to show. */
const whereIs = (is: Local | Web) => (isWeb(is) ? inLine(URL.parse(is.url)?.origin ?? "") : commandOf(is.command))
