// What people have to know and check when they sign in to their own ChatGPT account. The
// server's web pages use this file too.

export const TERMS = "https://openai.com/policies/sign-in-with-chatgpt-terms"

/** What everyone reads before they sign in anywhere. Parts in quotes are OpenAI's own words, from
 * its terms. See ADR 0033. */
export const RULES = [
  "The account has to be your own, and only you may use it. Don't sign in for anyone else.",
  "OpenAI only allows this on your own computer or “a remote runtime only that user controls”. Your login will be on " +
    "the machine's host, and whoever has root there could read it. Nobody asked OpenAI whether a host that someone " +
    "else runs is allowed, so decide for yourself whether this one is.",
  "OpenAI forbids “Creating multiple accounts, splitting usage, rotating accounts, or otherwise bypassing usage " +
    "limits”. You can add several accounts that you have anyway, but don't use one to get around the limit of another.",
  "Everything that an agent reads for its work goes to OpenAI, also code and the output of commands. Your own " +
    "agreement with OpenAI says what happens with it.",
  "You sign in once for each computer, for all your machines there.",
]

/** Where each swarm's server says what happens with people's data. Also opens without signing in. */
export const PRIVACY = "/privacy/chatgpt"

/** Where people end a login at OpenAI themselves. From
 * https://help.openai.com/en/articles/20001542-using-your-chatgpt-plan-in-other-apps-and-sites */
export const DISCONNECT =
  "In ChatGPT, go to Settings > Security and login. Under Login connections, select Sign in with ChatGPT, then " +
  "OpenCode Swarm, then Disconnect."

const PAGE = "https://auth.openai.com/api/accounts/authorize"
/** Everyone gets a client of their own the first time that they sign in to an account. */
const NEW_CLIENT = "dynamic_agent_client"
const NAME = "OpenCode Swarm"
const SCOPE = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
const SECRET = /^[\w-]{43}$/

/** All that a link has, and what each part may be. */
const PARTS: Record<string, (value: string) => boolean> = {
  client_id: (value) => /^[\w-]{1,200}$/.test(value),
  ext_agent_host_id: (value) => /^urn:uuid:[0-9a-f-]{36}$/.test(value),
  response_type: (value) => value === "code",
  redirect_uri: (value) => /^http:\/\/127\.0\.0\.1:\d{4,5}\/auth\/callback$/.test(value),
  scope: (value) => value === SCOPE,
  resource: (value) => value === "https://api.openai.com/v1",
  state: (value) => SECRET.test(value),
  nonce: (value) => SECRET.test(value),
  code_challenge_method: (value) => value === "S256",
  code_challenge: (value) => SECRET.test(value),
}
/** What some links have too. */
const MORE: typeof PARTS = {
  agent_name_hint: (value) => value === NAME,
  prompt: (value) => value === "consent",
}

export type SignInLink = {
  address: string
  /** Comes back with the answer, so that nothing else counts as one. */
  state: string
}

/**
 * Checks a link before anyone opens it, because it comes through the swarm's server. It may only
 * lead to OpenAI's own page, ask for exactly what agents need, and come back to this computer.
 * Returns nothing if there is anything else in it. `refused` hears which part is wrong, but never
 * what was in it.
 *
 * This can't tell whose agent daemon made the link. See ADR 0033.
 */
export function checkLink(
  link: string,
  expected: { isNew: boolean; port?: number },
  refused: (part: string) => void = () => {},
): SignInLink | undefined {
  const [page, query, ...rest] = link.split("?")
  if (page !== PAGE || !query || rest.length || link.includes("#")) return refused("address"), undefined
  const all = [...new URLSearchParams(query)]
  const found = new Map(all)
  if (found.size !== all.length) return refused("a part that is there twice"), undefined
  for (const [name, value] of all) {
    // Every object also has names of its own, such as "constructor", and those are no parts.
    const fits = [PARTS, MORE].find((all) => Object.hasOwn(all, name))?.[name]
    if (!fits?.(value)) return refused(fits ? name : "a part that doesn't belong there"), undefined
  }
  for (const name of Object.keys(PARTS)) if (!found.has(name)) return refused(name), undefined
  // Someone who never signed in to this account anywhere can't have a client yet. Whether another computer's
  // is used too is up to the server, which can be newer than this.
  const registers = found.get("client_id") === NEW_CLIENT
  if (registers !== found.has("agent_name_hint") || (expected.isNew && !registers)) return refused("client_id"), undefined
  const { port } = expected
  if (port !== undefined && found.get("redirect_uri") !== callback(port)) return refused("redirect_uri"), undefined
  // Written again from what was checked, so that nothing reads it in another way.
  return { address: `${PAGE}?${new URLSearchParams(all)}`, state: found.get("state")! }
}

export const callback = (port: number) => `http://127.0.0.1:${port}/auth/callback`

/** What to say after signing in. */
export type Finished = {
  id: string
  hint: string | null
  same: string | null
  alike: string[]
  /** Nobody could tell whether it is the same account as on their other computers. Older servers don't say. */
  unsure?: boolean
}

/** `where` names the person's machines there, if that is known. */
export function afterSignIn(name: string, { hint, same, alike }: Finished, where = "") {
  const as = hint ? ` as ${hint}` : ""
  if (same)
    return `You signed in${as}. That is the account that you already have here as ${same}, so ${same} got the new login, and ${name} wasn't added.`
  const others = alike.join(", ")
  const twice = others ? ` The same person at ChatGPT is also signed in here as ${others}. If that is the same workspace too, they share one plan and its limits.` : ""
  return `You signed in${as}. ${where ? `Your agents on ${where}` : "Agents"} can use ${name} now.${twice}`
}
