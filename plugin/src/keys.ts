// The accounts that the person saved in OpenCode, and the API key of the one that they want to
// copy to the swarm. Only asks OpenCode's own API, and never its files.

import type { Context } from "@opencode/plugin/tui/context"

import { Problem } from "./server.ts"
import { plain } from "./text.ts"

/** The services whose keys the server takes from a device, by the names that both use. */
const SERVICES: Record<string, { name: string; addresses: string[]; key: RegExp }> = {
  anthropic: {
    name: "Anthropic",
    addresses: ["https://api.anthropic.com/v1"],
    // Tokens of plans start with sk-ant-oat, and keys for administrators with sk-ant-admin.
    key: /^sk-ant-api\d+-/,
  },
  openai: {
    name: "OpenAI",
    // The second one is there while a ChatGPT plan is in use next to the key.
    addresses: ["https://api.openai.com/v1", "https://chatgpt.com/backend-api/codex"],
    key: /^sk-(?!ant-|or-|admin-)/,
  },
  openrouter: { name: "OpenRouter", addresses: ["https://openrouter.ai/api/v1"], key: /^sk-or-v1-/ },
}

/** Why an account can't be copied, in short and in full. */
export type Reason = { short: string; full: string }
/** An account to choose from. Never has its key. */
export type Saved = { id: string; provider: string; service: string; label: string; reason?: Reason }

const SIGN_IN: Reason = {
  short: "Sign-ins only work in OpenCode",
  full: "This is a sign-in and not an API key. It belongs to the program that made it, and only works there.",
}
const FROM_OUTSIDE: Reason = {
  short: "Not saved in OpenCode",
  full: "This key comes from an environment variable and isn't saved in OpenCode.",
}
const OTHER_SERVICE: Reason = {
  short: "Add these on the web page",
  full: "OpenCode can't say for certain whether this is an API key or belongs to a plan, or which address it is for.",
}
const OTHER_ADDRESS: Reason = {
  short: "Used with another address",
  full: "OpenCode uses this service at another address here, so the key may not be for the service itself.",
}

const oneLine = (text: string) => plain(text).replace(/\s+/g, " ").trim()

/** What OpenCode has for AI services, without asking it for any secret. */
export async function savedAccounts({ client, location, data }: Context): Promise<Saved[]> {
  const { directory } = location ?? data.location.default()
  const [integrations, providers] = await Promise.all([
    client.integration.list({ location: { directory } }),
    client.provider.list({ location: { directory } }),
  ]).catch(() => {
    throw new Problem("OpenCode didn't say which accounts it has. Try again.")
  })
  return integrations.data.flatMap(({ id: provider, name, methods, connections }) => {
    const known = Object.hasOwn(SERVICES, provider) ? SERVICES[provider] : undefined
    const used = providers.data.filter(({ id, integrationID }) => (integrationID ?? id) === provider)
    // Others are for something else, such as searching the web.
    if (!known && !used.length) return []
    const address = ({ settings }: (typeof used)[number]) => settings?.baseURL ?? known?.addresses[0]
    const usual = used.length > 0 && used.every((one) => known?.addresses.includes(address(one)))
    return connections.map((one): Saved => {
      const service = known?.name ?? oneLine(name)
      if (one.type === "env") return { id: one.name, provider, service, label: oneLine(one.name), reason: FROM_OUTSIDE }
      const saved = { id: one.id, provider, service, label: oneLine(one.label) }
      if (one.method !== "key") return { ...saved, reason: SIGN_IN }
      // A command may have signed the person in, and OpenCode calls that a key too.
      if (!known || methods.some(({ type }) => type === "command")) return { ...saved, reason: OTHER_SERVICE }
      return usual ? saved : { ...saved, reason: OTHER_ADDRESS }
    })
  })
}

/**
 * Reads the key of one account, once the person confirmed that. OpenCode only hands out the
 * secrets of all accounts at once. The others are dropped here, and no error has any of them.
 */
export async function readKey(context: Context, { id, provider, service }: Saved): Promise<string> {
  // Its address may have changed while the person decided.
  const now = (await savedAccounts(context)).find((one) => one.id === id)
  if (!now || now.reason) throw new Problem("This account changed in OpenCode meanwhile. Nothing was sent.")
  const key = await context.client.credential.list().then(
    (all) => {
      const value = all.find((one) => one.id === id && one.integrationID === provider)?.value
      return value?.type === "key" ? value.key.trim() : undefined
    },
    // What went wrong could quote what OpenCode answered.
    () => undefined,
  )
  if (!key) throw new Problem("OpenCode didn't hand over this key. Nothing was sent.")
  if (!SERVICES[provider]?.key.test(key))
    throw new Problem(`This doesn't look like an API key of ${service}, so nothing was sent. It may be the token of a plan.`)
  return key
}
