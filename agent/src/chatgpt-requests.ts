// What a request has to look like for a ChatGPT plan, and what its answer means. OpenCode asks
// OpenAI in the usual way, but plans take less than that:
// https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations

import { promisify } from "node:util"
import { zstdCompress, zstdDecompress } from "node:zlib"

/** OpenAI refuses requests with one of these. */
const REFUSED = [
  "background",
  "conversation",
  "max_output_tokens",
  "max_tool_calls",
  "metadata",
  "moderation",
  "multi_agent",
  "previous_response_id",
  "prompt",
  "prompt_cache_retention",
  "safety_identifier",
  "temperature",
  "top_logprobs",
  "top_p",
  "truncation",
  "user",
]
/** From here on, requests are sent compressed, because OpenAI refuses long ones otherwise. It
 * doesn't document that, so short ones do without. */
const LONG = 512 * 1024

const USAGE = "https://chatgpt.com/settings/usage"

/** Asking again wouldn't change any of these, so OpenCode mustn't do that by itself. */
export const STOPS = {
  ended: "Your ChatGPT login on this machine has ended. Sign in there again, then send your prompt again.",
  limit: `Your ChatGPT plan has reached a limit. OpenAI doesn't say until when. You can look at ${USAGE}. Send your prompt again later.`,
  workspace:
    "You have reached the limit that your ChatGPT workspace set for you. Its administrator can change that. Then send your prompt again.",
  notAllowed: `OpenAI doesn't let this ChatGPT account use its plan here. You can look at what you allowed at ${USAGE}.`,
  refused:
    "OpenAI doesn't accept your ChatGPT login right now. Send your prompt again later. If that doesn't help, sign out on this machine and sign in again.",
  unsupported: "OpenAI refused this request, because ChatGPT plans don't support something in it.",
}
const AWAY = "OpenAI doesn't answer for your ChatGPT plan right now."

type Stop = keyof typeof STOPS

const CODES: Record<string, Stop> = {
  subscription_sharing_usage_limit_exceeded: "limit",
  subscription_sharing_workplace_individual_usage_limit_exceeded: "workspace",
  subscription_sharing_user_not_eligible: "notAllowed",
  chatpass_v2_scope_not_authorized: "notAllowed",
  chatpass_v2_invalid_authorization_context: "notAllowed",
  subscription_sharing_invalid_user: "refused",
  subscription_sharing_unsupported_capability: "unsupported",
  subscription_sharing_route_not_supported: "unsupported",
}
/** These pass, and OpenCode asks again after a while. */
const PASSING = new Set(["subscription_sharing_usage_unavailable", "subscription_sharing_user_unavailable"])

type Failure = { code?: unknown; message?: unknown; param?: unknown }
type Tool = { type: string }

/** Turns OpenCode's request into one for a plan, without any login yet. */
export async function rewrite(request: Request) {
  const sent = Buffer.from(await request.arrayBuffer())
  const isPacked = request.headers.get("content-encoding") === "zstd"
  const { tools, ...body } = JSON.parse(String(isPacked ? await promisify(zstdDecompress)(sent) : sent))
  for (const field of REFUSED) delete body[field]
  body.store = false
  const [own, others] = [[] as Tool[], [] as Tool[]]
  for (const tool of (tools ?? []) as Tool[]) (["function", "custom"].includes(tool.type) ? own : others).push(tool)
  if (own.length) body.input = [{ type: "additional_tools", role: "developer", tools: own }, ...body.input]
  if (others.length) body.tools = others
  const text = Buffer.from(JSON.stringify(body))
  // Nothing else that OpenCode says about itself or its sessions.
  const headers: Record<string, string> = { "content-type": "application/json", accept: "text/event-stream" }
  if (text.length < LONG) return { headers, body: text }
  return { headers: { ...headers, "content-encoding": "zstd" }, body: await promisify(zstdCompress)(text) }
}

const failure = (error: Failure) => new TextEncoder().encode(JSON.stringify({ error }))

/** An answer that OpenCode understands, in words for the person. */
export const refuse = (stop: Stop) => fail(STOPS[stop], 403)
export const away = () => fail(AWAY, 503)
const fail = (message: string, status: number) =>
  new Response(failure({ message, code: "chatgpt_plan" }), { status, headers: { "content-type": "application/json" } })

/** What happened to the plan. Missing means that it answered. */
export type Outcome = Stop | undefined

/**
 * Reads OpenAI's answer along the way, and puts what is about the plan into our own words.
 * Everything else stays as it is, because OpenCode has to understand it, for example that a
 * session got too long.
 */
export async function judge(answer: Response, redact: (text: string) => string, tell: (outcome: Outcome) => void) {
  if (answer.ok && answer.body) {
    const { status, headers } = answer
    return new Response(answer.body.pipeThrough(events((data) => event(data, tell))), { status, headers })
  }
  const text = await answer.text()
  const found = parse(text)?.error as Failure | undefined
  const code = String(found?.code ?? "")
  const stop = CODES[code] ?? ({ 401: "refused", 403: "notAllowed" } as const)[answer.status]
  if (stop) {
    tell(stop)
    return stop === "unsupported" ? fail(unsupported(found), 400) : refuse(stop)
  }
  if (PASSING.has(code) || answer.status === 503) return away()
  const headers = new Headers(answer.headers)
  for (const name of ["content-encoding", "content-length"]) headers.delete(name)
  return new Response(redact(text), { status: answer.status, headers })
}

const unsupported = (error: Failure | undefined) =>
  typeof error?.param === "string" ? `${STOPS.unsupported} It is about "${error.param.slice(0, 100)}".` : STOPS.unsupported

/** Whether OpenCode shouldn't ask again after this. */
export const isFinal = (message: string) => Object.values(STOPS).some((stop) => message.includes(stop))

function parse(text: string): Record<string, unknown> | undefined {
  try {
    const found = JSON.parse(text)
    return typeof found === "object" && found ? found : undefined
  } catch {
    return undefined
  }
}

/** A limit can also come after OpenAI began to answer. */
function event(data: string, tell: (outcome: Outcome) => void) {
  if (!/"(response\.(completed|failed)|error)"/.test(data)) return data
  const found = parse(data)
  if (found?.type === "response.completed") tell(undefined)
  const response = found?.response as { error?: Failure } | undefined
  const error = found?.type === "response.failed" ? response?.error : found?.type === "error" ? (found.error ?? found) : undefined
  const code = String((error as Failure | undefined)?.code ?? "")
  const stop = CODES[code]
  if (!stop && !PASSING.has(code)) return data
  if (stop) tell(stop)
  const message = !stop ? AWAY : stop === "unsupported" ? unsupported(error as Failure) : STOPS[stop]
  // With its own code, OpenCode would use its own words.
  Object.assign(error as Failure, { message, code: stop ? "chatgpt_plan" : "server_error" })
  return JSON.stringify(found)
}

/** Changes the data of each event in a stream, which can arrive in any pieces. */
function events(change: (data: string) => string) {
  const decoder = new TextDecoder()
  const encoder = new TextEncoder()
  let rest = ""
  const line = (text: string) => {
    const [, start, data, end] = /^(data: ?)(.*?)(\r?)$/s.exec(text) ?? []
    return data === undefined ? text : `${start}${change(data)}${end}`
  }
  return new TransformStream<Uint8Array, Uint8Array>({
    transform(part, controller) {
      const lines = (rest + decoder.decode(part, { stream: true })).split("\n")
      rest = lines.pop() ?? ""
      if (lines.length) controller.enqueue(encoder.encode(lines.map((one) => `${line(one)}\n`).join("")))
    },
    flush(controller) {
      if (rest) controller.enqueue(encoder.encode(line(rest)))
    },
  })
}
