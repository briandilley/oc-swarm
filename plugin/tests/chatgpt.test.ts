// Which links OpenCode opens, and which answers it takes. Signing in as a whole is in
// `plugin.test.ts`.

import assert from "node:assert/strict"
import { request } from "node:http"
import { test } from "node:test"

import { listen } from "../src/callback.ts"
import { afterSignIn, callback, checkLink, RULES } from "../src/chatgpt.ts"

const STATE = "s".repeat(43)
const PAGE = "https://auth.openai.com/api/accounts/authorize"
const GOOD = {
  client_id: "dynamic_agent_client",
  agent_name_hint: "OpenCode Swarm",
  ext_agent_host_id: "urn:uuid:11111111-1111-4111-8111-111111111111",
  response_type: "code",
  redirect_uri: "http://127.0.0.1:51234/auth/callback",
  scope: "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
  resource: "https://api.openai.com/v1",
  state: STATE,
  nonce: "n".repeat(43),
  code_challenge_method: "S256",
  code_challenge: "c".repeat(43),
}
const link = (change: Record<string, string | undefined> = {}, page = PAGE) => {
  const all = Object.entries({ ...GOOD, ...change }).filter((one): one is [string, string] => one[1] !== undefined)
  return `${page}?${new URLSearchParams(all)}`
}
const NEW = { isNew: true, port: 51234 }

test("only links to OpenAI's page that come back here are opened", () => {
  assert.deepEqual(checkLink(link(), NEW), { address: link(), state: STATE })
  const wrong: Record<string, string> = {
    "another site": link({}, "https://auth.openai.com.evil.example/api/accounts/authorize"),
    "a name before the site": link({}, "https://auth.openai.com@evil.example/api/accounts/authorize"),
    "another port": link({}, "https://auth.openai.com:444/api/accounts/authorize"),
    "no encryption": link({}, "http://auth.openai.com/api/accounts/authorize"),
    "another page": link({}, "https://auth.openai.com/api/accounts/logout"),
    "a way around the page": link({}, "https://auth.openai.com/api/accounts/authorize/../other"),
    "capital letters": link({}, "https://AUTH.openai.com/api/accounts/authorize"),
    "a program": link({}, "javascript:alert(1)//"),
    "a part that comes later": `${link()}#state=other`,
    "the same twice": `${link()}&redirect_uri=https%3A%2F%2Fevil.example`,
    "more than it needs": link({ login_hint: "eve@evil.example" }),
    "a second question mark": `${link()}?x=1`,
    "another client": link({ client_id: "eves-client", agent_name_hint: undefined }),
    "another name": link({ agent_name_hint: "OpenAI" }),
    "no name": link({ agent_name_hint: undefined }),
    "somewhere else afterwards": link({ redirect_uri: "https://evil.example/auth/callback" }),
    "this computer by a name": link({ redirect_uri: "http://localhost:51234/auth/callback" }),
    "another program here": link({ redirect_uri: "http://127.0.0.1:51235/auth/callback" }),
    "another way to answer": link({ response_type: "token" }),
    "more rights": link({ scope: `${GOOD.scope} admin` }),
    "fewer rights": link({ scope: "openid" }),
    "another service": link({ resource: "https://evil.example" }),
    "weak protection": link({ code_challenge_method: "plain" }),
    "a state that anyone can guess": link({ state: "1" }),
    "another question first": link({ prompt: "none" }),
    nothing: "",
  }
  for (const name of Object.keys(GOOD)) wrong[`no ${name}`] = link({ [name]: undefined })
  for (const [what, address] of Object.entries(wrong)) assert.equal(checkLink(address, NEW), undefined, what)
})

test("a refused link says which part is wrong, and nothing that is in it", () => {
  const wrong = (address: string, expected: Parameters<typeof checkLink>[1] = NEW) => {
    const parts: string[] = []
    assert.equal(checkLink(address, expected, (part) => parts.push(part)), undefined)
    return parts.join()
  }
  assert.equal(wrong(link({}, "https://evil.example/authorize")), "address")
  assert.equal(wrong(`${link()}&state=eve`), "a part that is there twice")
  assert.equal(wrong(link({ eve: "1" })), "a part that doesn't belong there")
  assert.equal(wrong(link({ state: "[login removed]" })), "state")
  assert.equal(wrong(link({ nonce: undefined })), "nonce")
  assert.equal(wrong(link({ agent_name_hint: undefined })), "client_id")
  assert.equal(wrong(link({ client_id: "eve", agent_name_hint: undefined })), "client_id")
  assert.equal(wrong(link(), { isNew: true, port: 51235 }), "redirect_uri")
  checkLink(link(), NEW, (part) => assert.fail(part))
})

test("a part with a name that every object in JavaScript has is refused like any other", () => {
  for (const name of ["constructor", "toString", "valueOf", "hasOwnProperty", "__proto__"]) {
    const parts: string[] = []
    assert.equal(checkLink(`${link()}&${name}=x`, NEW, (part) => parts.push(part)), undefined, name)
    assert.deepEqual(parts, ["a part that doesn't belong there"], name)
  }
})

test("people who sign in again have a client of their own", () => {
  const again = link({ client_id: "oaiapp_123", agent_name_hint: undefined, prompt: "consent" })
  assert.equal(checkLink(again, { isNew: false })?.address, again)
  assert.equal(checkLink(again, { isNew: true }), undefined)
  // Without a program that listens, any port of this computer will do.
  assert.ok(checkLink(link({ redirect_uri: "http://127.0.0.1:60000/auth/callback" }), { isNew: true }))
})

test("the rules have OpenAI's own words", () => {
  const all = RULES.join("\n")
  assert.ok(all.includes("“a remote runtime only that user controls”"))
  assert.ok(all.includes("“Creating multiple accounts, splitting usage, rotating accounts, or otherwise bypassing usage limits”"))
  assert.match(all, /whoever has root there could read it.*decide for yourself/)
})

test("people hear which account they have now", () => {
  const finished = { id: "x", hint: "r…@example.com", same: null, alike: [] }
  assert.equal(afterSignIn("Work", finished), "You signed in as r…@example.com. Agents can use Work now.")
  assert.match(afterSignIn("Again", { ...finished, same: "Work" }), /already have here as Work, .* Again wasn't added/)
  assert.match(afterSignIn("Again", { ...finished, alike: ["Work"] }), /also signed in here as Work/)
})

/** Asks what listens here, and returns the status. */
const ask = (port: number, path: string, host = `127.0.0.1:${port}`, method = "GET") =>
  new Promise<number | string>((resolve) => {
    const asked = request({ host: "127.0.0.1", port, path, method, headers: { host }, agent: false }, (answer) => {
      answer.resume().on("end", () => resolve(answer.statusCode!))
    })
    asked.on("error", (error: NodeJS.ErrnoException) => resolve(error.code!)).end()
  })

test("only the right answer counts, and only once", async () => {
  const listener = (await listen(callback))!
  const { port } = listener
  const right = `/auth/callback?code=1&state=${STATE}`
  assert.equal(await ask(port, right), 400)
  let found: string | undefined
  const answer = listener.expect(STATE).then((address) => (found = address))
  assert.equal(await ask(port, "/auth/callback?code=1&state=other"), 400)
  assert.equal(await ask(port, `${right}&state=other`), 400)
  assert.equal(await ask(port, `/other?code=1&state=${STATE}`), 400)
  assert.equal(await ask(port, `//evil.example/auth/callback?code=1&state=${STATE}`), 400)
  assert.equal(await ask(port, right, "evil.example"), 400)
  assert.equal(await ask(port, right, undefined, "POST"), 400)
  assert.equal(found, undefined)
  assert.equal(await ask(port, right), 200)
  assert.equal(await answer, `http://127.0.0.1:${port}${right}`)
  assert.equal(await ask(port, right), "ECONNREFUSED")
})

test("nothing listens after a while, or after it was closed", async () => {
  const short = (await listen(callback, 0, 100))!
  const waits = new Promise((resolve) => setTimeout(resolve, 300))
  void short.expect(STATE)
  await waits
  assert.equal(await ask(short.port, "/"), "ECONNREFUSED")
  const [one, two] = [(await listen(callback))!, (await listen(callback))!]
  // Each finds a port of its own.
  assert.notEqual(one.port, two.port)
  for (const { port, close } of [one, two]) {
    close()
    assert.equal(await ask(port, "/"), "ECONNREFUSED")
  }
})
