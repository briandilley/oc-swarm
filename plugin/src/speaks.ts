// What OpenCode has to know of a model that someone shares in the swarm, whichever protocol its
// server speaks. The agent's daemon uses this file too.

/** A model that someone shares with the person. */
export type SharedModel = {
  id: string
  name: string
  protocol: string
  /** In tokens, as the next one. */
  context: number
  longestAnswer: number
  tools: boolean
  pictures: boolean
}

/** Shared models have such an ID, which says nothing to people. */
export const isSharedId = (model: string) => /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(model)

const COMPATIBLE = "@opencode/ai/providers/openai-compatible"
const MESSAGES = "/v1/messages"
const OLLAMA = "/api/chat"
const SPEAKS: Record<string, { path: string; package?: string }> = {
  "chat-completions": { path: "/v1/chat/completions", package: COMPATIBLE },
  messages: { path: MESSAGES, package: "@opencode/ai/providers/anthropic-compatible" },
  responses: { path: "/v1/responses", package: `${COMPATIBLE}/responses` },
  // OpenCode has nothing for this one.
  ollama: { path: OLLAMA },
}

/** Whether this version can ask it. */
export const isKnown = ({ protocol }: SharedModel) => protocol in SPEAKS
/** Whether shared models answer there. */
export const isPath = (path: string) => Object.values(SPEAKS).some((one) => one.path === path)

/** As OpenCode wants it. `ollama` is what it has to load for models that speak like Ollama. */
export const providerOf = (id: string, address: string, models: SharedModel[], ollama: string) => ({
  info: {
    id,
    name: "Shared local models",
    activation: "enabled",
    package: COMPATIBLE,
    settings: {
      baseURL: `${address}/v1`,
      apiKey: "none",
      // Only this way passes through the hook that sends requests.
      transport: "http",
      // Others may be first, or the model may have to load. The swarm says when it's over.
      timeout: false,
      headerTimeout: false,
      chunkTimeout: false,
    },
  },
  models: models.filter(isKnown).map((one) => ({
    id: one.id,
    modelID: one.id,
    providerID: id,
    name: one.name,
    package: SPEAKS[one.protocol]!.package ?? `aisdk:${ollama}`,
    capabilities: { tools: one.tools, input: one.pictures ? ["text", "image"] : ["text"], output: ["text"] },
    variants: [],
    time: { released: 0 },
    cost: [],
    status: "active",
    enabled: true,
    limit: { context: one.context, output: one.longestAnswer },
  })),
})

/** As the service would say it that OpenCode believes to ask. */
export function refusal(path: string, status: number, message: string) {
  const error = { type: status < 500 ? "invalid_request_error" : "api_error", message }
  const body = path === OLLAMA ? { error: message } : path === MESSAGES ? { type: "error", error } : { error }
  return Response.json(body, { status })
}
