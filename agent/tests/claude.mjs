#!/usr/bin/env node
// Stands in for the program of Claude Code in tests, and speaks its protocol as far as
// OpenCode and Anthropic's package use it. It never connects to Anthropic. The worker
// installs it in the same way as the real one.
//
// What a prompt says decides what happens. See `answer`.

import { randomUUID } from "node:crypto"
import { appendFileSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs"
import http from "node:http"
import { dirname, join } from "node:path"
import { createInterface } from "node:readline"

const VERSION = "2.1.301"
/** Tests look for this everywhere it doesn't belong. */
const LOGIN = "sk-ant-oat01-stand-in-login-that-must-stay-in-its-folder"
const MODELS = [
  { value: "default", displayName: "Default (recommended)" },
  { value: "opus", displayName: "Opus", supportedEffortLevels: ["low", "high"] },
  { value: "sonnet", displayName: "Sonnet", supportedEffortLevels: ["low", "high"] },
]

const config = process.env.CLAUDE_CONFIG_DIR
if (!config) throw new Error("CLAUDE_CONFIG_DIR is missing")
const credentials = join(config, ".credentials.json")
// Nothing of a plan may be where another one finds it. The real one also uses these outside of
// its folder, and names its copies after the folder it runs in.
for (const folder of [process.env.HOME, process.cwd(), process.env.TMPDIR ?? process.env.HOME])
  if (dirname(folder) !== dirname(config)) throw new Error(`${folder} doesn't belong to this plan`)
if (config.includes("/claude-plans/") && !process.env.TMPDIR) throw new Error("other plans use the same /tmp")
/** Where the login of an account that pays for each use goes. */
const settings = join(config, ".claude.json")
/** Makes it never answer, like one that is too slow. */
const slow = join(config, "slow")
/** The real one has this from before it asks for a new login until that is saved. */
const renewing = join(config, ".oauth_refresh.lock")
/** Makes it do that as soon as somebody asks it anything, for as many milliseconds as this says. */
const renewFirst = join(config, "renew-first")
/** Makes it end at once. */
const broken = join(config, "broken")
/** Has a title begin before the limit is reached, and arrive after that. */
const lateTitle = join(config, "late-title")
/** Makes Anthropic refuse every conversation that has a picture in it. */
const blind = join(config, "blind")

const args = process.argv.slice(2)
if (args[0] === "auth") {
  const method = existsSync(credentials) ? "claude.ai" : existsSync(settings) ? "api_key" : "none"
  if (args[1] === "status") {
    console.log(JSON.stringify({ loggedIn: method !== "none", authMethod: method }))
    process.exit(method === "none" ? 1 : 0)
  }
  // Only a terminal has someone to ask.
  const { person, code } = args[1] === "login" && process.stdin.isTTY ? await askForCode() : { person: "alex", code: "" }
  if (args[1] === "login" || args[1] === "logout") for (const file of [credentials, settings]) rmSync(file, { force: true })
  if (args[1] === "login") {
    if (code.includes("between")) await stuck("The old login is gone")
    // Also if someone deleted the folder in the meantime.
    mkdirSync(config, { recursive: true, mode: 0o700 })
    const login = code.includes("empty") ? "" : JSON.stringify({ login: LOGIN, person })
    if (!code.includes("unsaved")) writeFileSync(args[2] === "--console" ? settings : credentials, login, { mode: 0o600 })
    if (code.includes("unsaved") || code.includes("empty")) {
      console.log("Login successful.")
      process.exit(0)
    }
    if (code.includes("almost")) await stuck("The new login is there")
  }
  console.log(existsSync(credentials) || existsSync(settings) ? "Signed in." : "Signed out.")
  process.exit(0)
}

/** Stays at this point until someone ends it by force. */
async function stuck(where) {
  console.log(where)
  await new Promise((resolve) => setTimeout(resolve, 600_000))
}

/** Shows a link and waits for the code that its page gives. One with "right" is right. One with
 * "late" is approved some seconds later, and nothing but force stops that. With "between" and
 * "almost" it gets stuck before and after it saves the login, and with "unsaved" and "empty" it
 * can't save it, but says so nowhere. Also returns whose account it is, which can come after
 * "right-". */
async function askForCode() {
  const kind = args[2]?.slice(2) ?? "plan"
  const site = kind === "console" ? "platform.claude.com" : "claude.ai"
  const long = "0123456789abcdef".repeat(20)
  console.log(`Opening browser to sign in...\nIf that doesn't work, visit: https://${site}/oauth/authorize?kind=${kind}&state=${long}&end=1`)
  process.stdout.write("Paste code here if prompted > ")
  for (const signal of ["SIGHUP", "SIGTERM"]) process.on(signal, () => {})
  const lines = createInterface({ input: process.stdin })
  const code = await new Promise((resolve) => lines.once("line", resolve))
  lines.close()
  if (!code.includes("right")) {
    console.log("That code isn't valid.")
    process.exit(1)
  }
  console.log("Checking the code")
  if (code.includes("late")) await new Promise((resolve) => setTimeout(resolve, 5_000))
  return { person: /right-(\w+)/.exec(code)?.[1] ?? "alex", code }
}

if (existsSync(broken)) process.exit(1)
for (const name of ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "PORT"])
  if (process.env[name]) throw new Error(`${name} doesn't belong here`)
if (process.env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC !== "1") throw new Error("optional traffic is on")

const option = (name) => {
  const found = args.find((one) => one.startsWith(`${name}=`))
  return found ? found.slice(name.length + 1) : args.includes(name) ? args[args.indexOf(name) + 1] : undefined
}
if (option("--tools") !== "" || option("--permission-mode") !== "dontAsk") throw new Error("its own tools are on")

// Other accounts on a Mac can read these of every program there. So nothing of a person may be in them, not
// even where it is.
const shown = (secret) => {
  if (args.some((one) => one.includes(secret))) throw new Error(`everybody can read ${secret}`)
}
for (const secret of [LOGIN, "sk-ant", credentials, settings]) shown(secret)

const login = () => existsSync(credentials)
/** Whose login this uses. */
const person = () => (login() ? JSON.parse(readFileSync(credentials, "utf8")).person : undefined)
const account = () => {
  if (!login() && !existsSync(settings)) return { tokenSource: "none", apiProvider: "firstParty" }
  if (!login()) return { tokenSource: "none", apiKeySource: "/login managed key", apiProvider: "firstParty" }
  return { tokenSource: "claude.ai", subscriptionType: "max", email: `${person()}@example.com`, apiProvider: "firstParty" }
}

const session = option("--resume") ?? option("--session-id") ?? randomUUID()
const keeps = !args.includes("--no-session-persistence")
const folder = join(config, "projects", process.cwd().replace(/[^a-zA-Z0-9]/g, "-"))
const copy = join(folder, `${session}.jsonl`)
if (option("--resume") && !existsSync(copy)) throw new Error(`No conversation found with session ID: ${session}`)
const written = () =>
  existsSync(copy) ? readFileSync(copy, "utf8").trim().split("\n").filter(Boolean).map((line) => JSON.parse(line)) : []
let last = written().at(-1)?.uuid ?? null
const heard = written().filter((one) => one.type === "user").map((one) => textOf(one.message.content))

function write(type, uuid, message) {
  if (!keeps) return
  mkdirSync(folder, { recursive: true, mode: 0o700 })
  const line = {
    parentUuid: last,
    isSidechain: false,
    type,
    uuid,
    message,
    sessionId: session,
    timestamp: new Date().toISOString(),
    cwd: process.cwd(),
    userType: "external",
    version: VERSION,
  }
  appendFileSync(copy, `${JSON.stringify(line)}\n`, { mode: 0o600 })
  last = uuid
}

function textOf(content) {
  if (typeof content === "string") return content
  const pictures = content.filter((part) => part.type === "image").map(({ source }) => ` [${source.media_type} ${source.data}]`)
  const texts = content.filter((part) => part.type === "text").map(({ text }) => text)
  return pictures.length ? texts.join("\n") + pictures.join("") : (texts.at(-1) ?? "")
}

const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`)
const tell = (message) => send({ ...message, session_id: session, uuid: message.uuid ?? randomUUID() })

const exists = async (path) => {
  while (!existsSync(path)) await new Promise((resolve) => setTimeout(resolve, 20))
}

const waiting = new Map()
const ask = (request) =>
  new Promise((resolve) => {
    const id = randomUUID()
    waiting.set(id, resolve)
    send({ type: "control_request", request_id: id, request })
  })
const mcp = async (method, params) => {
  const message = { jsonrpc: "2.0", id: randomUUID(), method, params }
  const answer = await ask({ subtype: "mcp_message", server_name: "opencode", message })
  return answer.mcp_response.result
}

let hooks = {}
let hasTools = false
/** What OpenCode adds to the instructions of Claude Code itself. */
let instructions = ""
let connected = false
let model = option("--model") ?? "opus"
let turn = 0
let stopWaiting = () => {}
/** Whether it answers nothing any more, and only ends by force. */
let stuckForever = false
/** Ends once a new login is saved. The real one finishes that when it is asked to end, for up to two seconds. */
let renewal = Promise.resolve()
async function renew(milliseconds) {
  process.on("SIGTERM", () => Promise.race([renewal, new Promise((resolve) => setTimeout(resolve, 2_000))]).then(() => process.exit(143)))
  mkdirSync(renewing)
  await new Promise((resolve) => setTimeout(resolve, milliseconds))
  writeFileSync(`${credentials}.new`, JSON.stringify({ ...JSON.parse(readFileSync(credentials, "utf8")), renewed: true }), { mode: 0o600 })
  renameSync(`${credentials}.new`, credentials)
  rmSync(renewing, { recursive: true })
}

const usage = { input_tokens: 10, output_tokens: 5, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 }

/** How a part of a reply begins, before its text arrives. */
const started = (block) => {
  if (block.type === "text") return { type: "text", text: "" }
  return block.type === "thinking" ? { type: "thinking", thinking: "", signature: "" } : { ...block, input: {} }
}

/** One reply of the model. */
function reply(content, stop) {
  const id = `msg_${randomUUID()}`
  const event = (event) => tell({ type: "stream_event", parent_tool_use_id: null, event })
  event({ type: "message_start", message: { id, type: "message", role: "assistant", model, content: [], usage } })
  const uuid = randomUUID()
  content.forEach((block, index) => {
    event({ type: "content_block_start", index, content_block: started(block) })
    if (block.type === "text") event({ type: "content_block_delta", index, delta: { type: "text_delta", text: block.text } })
    if (block.type === "thinking") event({ type: "content_block_delta", index, delta: { type: "thinking_delta", thinking: block.thinking } })
  })
  const message = { id, type: "message", role: "assistant", model, content, stop_reason: stop, usage }
  tell({ type: "assistant", uuid, parent_tool_use_id: null, message })
  write("assistant", uuid, message)
  content.forEach((_, index) => event({ type: "content_block_stop", index }))
  event({ type: "message_delta", delta: { stop_reason: stop }, usage })
  event({ type: "message_stop" })
}

const end = (more) =>
  tell({
    type: "result",
    subtype: "success",
    is_error: false,
    duration_ms: 1,
    duration_api_ms: 1,
    num_turns: 1,
    result: "",
    stop_reason: "end_turn",
    total_cost_usd: 0,
    usage,
    modelUsage: {},
    permission_denials: [],
    ...more,
  })

function fail(error, text, status) {
  tell({
    type: "assistant",
    parent_tool_use_id: null,
    error,
    message: { id: randomUUID(), type: "message", role: "assistant", model: "<synthetic>", content: [{ type: "text", text }], usage },
  })
  end({ is_error: true, result: text, api_error_status: status })
}

async function useTool(name, input) {
  const full = `mcp__opencode__${name}`
  const id = `toolu_${randomUUID().replaceAll("-", "")}`
  reply([{ type: "tool_use", id, name: full, input }], "tool_use")
  const hook = (event, more) => {
    const [callback] = hooks[event][0].hookCallbackIds
    const input = { hook_event_name: event, tool_name: full, tool_use_id: id, session_id: session, ...more }
    return ask({ subtype: "hook_callback", callback_id: callback, tool_use_id: id, input })
  }
  await hook("PreToolUse", { tool_input: input })
  const result = await mcp("tools/call", { name, arguments: input })
  await hook("PostToolUse", { tool_input: input, tool_response: result.content })
  const message = { role: "user", content: [{ type: "tool_result", tool_use_id: id, content: result.content, is_error: result.isError }] }
  const uuid = randomUUID()
  tell({ type: "user", uuid, parent_tool_use_id: null, message })
  write("user", uuid, message)
  return result.content.map((part) => (part.type === "image" ? `[${part.mimeType} ${part.data}]` : part.text)).join("\n")
}

/** What the proxy says about a destination. */
const reach = (host) =>
  new Promise((resolve) => {
    const proxy = new URL(process.env.https_proxy ?? process.env.HTTPS_PROXY)
    http
      .request({ host: proxy.hostname, port: proxy.port, method: "CONNECT", path: `${host}:443` })
      .on("connect", (answer, socket) => {
        socket.destroy()
        resolve(answer.statusCode)
      })
      .on("error", (error) => resolve(String(error)))
      .end()
  })

async function answer(text) {
  const own = ++turn
  const last = text.trim().split("\n").at(-1)
  if (last.length > 5) shown(last)
  const isOver = () => own !== turn
  if (hasTools && !connected) {
    await mcp("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "claude", version: VERSION } })
    await ask({ subtype: "mcp_message", server_name: "opencode", message: { jsonrpc: "2.0", method: "notifications/initialized" } })
    const { tools } = await mcp("tools/list", {})
    if (!tools.length) throw new Error("no tools")
    connected = true
  }
  if (isOver()) return
  tell({
    type: "system",
    subtype: "init",
    claude_code_version: VERSION,
    cwd: process.cwd(),
    model,
    tools: [],
    mcp_servers: hasTools ? [{ name: "opencode", status: "connected" }] : [],
    permissionMode: "dontAsk",
    slash_commands: [],
    output_style: "default",
  })
  const say = (text) => {
    reply([{ type: "text", text }], "end_turn")
    end({ result: text })
  }
  // OpenCode asks for a title in between, which quotes the prompt, and for a summary once a conversation is full.
  if (!keeps) {
    if (text.includes("You MUST summarize the conversation")) return say("## Objective\n- In short")
    if (existsSync(lateTitle) && text.includes("claude: LIMIT")) {
      writeFileSync(`${lateTitle}-begun`, "")
      await exists(`${lateTitle}-due`)
    }
    return say("Work with a plan")
  }
  if (!login()) return fail("authentication_failed", "Not logged in · Please run /login", 401)
  if (existsSync(blind) && heard.some((one) => one.includes(" [image/")))
    return fail("invalid_request", "API Error: 400 Could not process image", 400)
  // OpenCode puts more above it for subagents, and earlier prompts that got no answer.
  const line = text.trim().split("\n").at(-1)
  // Bots quote what people write.
  const [, command = "", rest = ""] = /^(?:> )?claude: ([A-Z]+) ?(.*)/.exec(line) ?? []
  switch (command) {
    case "TOOL": {
      const [, name, input] = /^(\w+) (.*)/.exec(rest)
      const result = await useTool(name, JSON.parse(input))
      return isOver() ? undefined : say(`The tool said: ${result}`)
    }
    case "THINK":
      reply([{ type: "thinking", thinking: rest, signature: "signed" }, { type: "text", text: "Thought about it" }], "end_turn")
      return end({ result: "Thought about it" })
    case "WAIT":
      return new Promise((resolve) => (stopWaiting = resolve))
    case "HANG":
      stuckForever = true
      return new Promise(() => setInterval(() => {}, 1_000))
    case "RENEW":
      await (renewal = renew(Number(rest)))
      return isOver() ? undefined : say("Renewed")
    case "FILL":
      // Takes memory until Linux ends this.
      for (const all = []; ; ) all.push(Buffer.alloc(32 * 1024 * 1024, 1))
    case "LIMIT": {
      if (existsSync(lateTitle)) {
        await exists(`${lateTitle}-begun`)
        // Its words have to arrive first, and they come from another program.
        setTimeout(() => writeFileSync(`${lateTitle}-due`, ""), 500)
      }
      const resetsAt = Math.floor(Date.now() / 1000) + Number(rest)
      tell({ type: "rate_limit_event", rate_limit_info: { status: "rejected", resetsAt, rateLimitType: "five_hour" } })
      return fail("rate_limit", "You've hit your limit", 429)
    }
    case "REFUSE":
      return fail("authentication_failed", `Invalid login ${LOGIN} · Please run /login`, 401)
    case "WHO":
      return say(`${person()} heard: ${heard.join(" | ")}`)
    case "EFFORT":
      return say(String(option("--effort")))
    case "TOLD":
      return say(instructions)
    case "FULL":
      usage.input_tokens = 1_000_000
      return say("Nothing more fits")
    case "UNTIL":
      await exists(rest)
      return say("It is there")
    case "REACH":
      return say(`${rest}: ${await reach(rest)}`)
    case "RECALL":
      return say(`Earlier: ${heard.slice(0, -1).join(" | ")}`)
  }
  say(`Claude ${model} heard: ${text}`)
}

const problem = (error) => {
  console.error(error)
  process.exit(1)
}

createInterface({ input: process.stdin })
  .on("line", (line) => {
    if (stuckForever) return
    const message = JSON.parse(line)
    if (message.type === "control_response") {
      const { request_id: id, response, error } = message.response
      if (error) problem(error)
      waiting.get(id)?.(response)
      waiting.delete(id)
    } else if (message.type === "control_request") {
      const { request, request_id } = message
      const respond = (response) => send({ type: "control_response", response: { subtype: "success", request_id, response } })
      switch (request.subtype) {
        case "initialize":
          hooks = request.hooks ?? {}
          hasTools = (request.sdkMcpServers ?? []).includes("opencode")
          instructions = request.appendSystemPrompt ?? ""
          if (existsSync(slow)) return
          if (existsSync(renewFirst)) {
            renewal = renew(Number(readFileSync(renewFirst, "utf8")))
            rmSync(renewFirst)
          }
          return respond({ claude_code_version: VERSION, account: account(), models: MODELS, commands: [], agents: [], output_style: "default", available_output_styles: [] })
        case "set_model":
          model = request.model
          return respond({})
        case "get_context_usage":
          return respond({ rawMaxTokens: 200_000, maxTokens: 200_000, totalTokens: 0 })
        case "apply_flag_settings":
          return respond({})
        case "interrupt": {
          const wasBusy = turn > 0 && busy
          turn += 1
          busy = false
          stopWaiting()
          respond({})
          if (wasBusy) end({ subtype: "error_during_execution", is_error: true, errors: [], result: undefined })
          return
        }
      }
      problem(new Error(`unknown request: ${request.subtype}`))
    } else if (message.type === "user") {
      const text = textOf(message.message.content)
      heard.push(text)
      write("user", message.uuid ?? randomUUID(), message.message)
      if (busy) return
      busy = true
      const own = turn + 1
      answer(text).then(() => {
        if (turn === own) busy = false
      }, problem)
    }
  })
  .on("close", () => stuckForever || renewal.then(() => process.exit(0)))
let busy = false
