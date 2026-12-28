// Asks the person which of their MCP servers remote agents may use. Nothing is shared before
// they saw the exact command, where it comes from, and that it works outside the sandbox.

import type { Context } from "@opencode/plugin/tui/context"
import { randomUUID } from "node:crypto"

import type { Account } from "./account.ts"
import { type Configured, folderOf, markOf, playwright, secretsOf, without } from "./configured.ts"
import { Failure } from "./mcp.ts"
import { accountOf, type Choice, type Sharing, startCopy } from "./sharing.ts"
import { inLine, visible } from "./text.ts"

/** More doesn't fit in a small terminal, and nobody can agree to what they can't see. */
const LONGEST_COMMAND = 400
/** The server's limit. */
const MOST_TOOLS = 64
const LONGEST_COMPLAINT = 400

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
      const { local } = configured.find((one) => one.name === name) ?? {}
      const state = before ? (sharing.isShared(before.id) ? "Shared" : "Not shared here") : local ? "" : "Can't be shared yet"
      return { title: inLine(name), value: name, description: local && commandOf(local.command), footer: state }
    }),
  })
  if (name === undefined) return

  const { local, file = "" } = configured.find((one) => one.name === name) ?? {}
  const before = shared.find((one) => one.name === name)
  let again = false
  if (before && local && markOf(local, before.salt) !== before.mark) {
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

  if (!local) {
    const message =
      "It isn't on this computer but at a web address, and only OpenCode has the sign-in for it. For now, agents can only " +
      "use MCP servers that OpenCode starts here."
    return dialog.alert({ title: `“${inLine(name)}” can't be shared yet`, message })
  }
  const known = playwright(local)
  const command = commandOf(local.command)
  const settings = Object.keys(local.environment).map(inLine).join(", ")
  const folder = known?.anywhere ? "An empty one" : inLine(format.path(folderOf(local, directory)))
  if (command.length + settings.length + folder.length > LONGEST_COMMAND) {
    const message = "Its command is too long to show here, and you should see what you share. Put it in a script, then try again."
    return dialog.alert({ title: `“${inLine(name)}” can't be shared`, message })
  }
  // In two parts, so that all of it fits on the screen.
  const label = { confirm: "Continue", cancel: "Cancel" }
  const seen = await dialog.confirm({
    title: `Is this the “${inLine(name)}” that you mean?`,
    message: [
      command,
      `From: ${inLine(format.path(file))}`,
      `Folder: ${folder}`,
      ...(settings ? [`Settings: ${settings}`, "The values of those stay on this computer."] : []),
    ].join("\n\n"),
    label,
  })
  if (!seen) return
  const agreed = await dialog.confirm({
    title: `Share “${inLine(name)}” with your remote agents?`,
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
    if (!(await sure(dialog, `Share “${inLine(name)}”?`, "Share it"))) return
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

  const choice: Omit<Choice, "tools" | "mark"> = {
    id: randomUUID(),
    name,
    directory,
    salt: randomUUID(),
    emptyProfile,
    account: accountOf(account),
  }
  const mark = markOf(local, choice.salt)
  let tools: Choice["tools"]
  try {
    tools = await from.patiently(toolsOf(choice, local, from.left), `Starting “${inLine(name)}” to see its tools…`)
  } catch (error) {
    const { message, cause } = error as Failure
    // Only shown here, because it may have secrets.
    const why = typeof cause === "string" ? cause.trim().slice(-LONGEST_COMPLAINT) : cause instanceof Error ? cause.message : message
    return dialog.alert({ title: `“${inLine(name)}” didn't start`, message: visible(why) })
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

async function toolsOf(choice: Pick<Choice, "directory" | "emptyProfile">, local: NonNullable<Configured["local"]>, left: AbortSignal) {
  const copy = await startCopy(choice, local, left)
  try {
    return without(secretsOf(local), await copy.tools(left))
  } finally {
    copy.end()
  }
}

/** The command so that people see where each part ends, and all that is in it. */
const commandOf = (command: string[]) =>
  command.map((one) => (/^[\w@%+=:,./~-]+$/.test(one) ? one : JSON.stringify(inLine(one)))).join(" ")
