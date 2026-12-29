import { type ChildProcess, spawn } from "node:child_process"

import { type Browser, type BrowserContext, expect, type Page, test } from "@playwright/test"

import { printed, Swarm } from "./swarm"

test.describe.configure({ mode: "serial" })

/** Runs for each connection to port 3000 in a sandbox. Answers all requests that come through it,
 * and keeps everything that it hears. */
const PROGRAM = String.raw`
end=$(printf '\r')
while read -r method path version; do
  echo "$$ $method $path" >> /tmp/got
  cookies=
  while IFS= read -r line; do
    line=${"$"}{line%"$end"}
    [ -n "$line" ] || break
    echo "$$ $line" >> /tmp/got
    case $line in [Cc]ookie:*) cookies=${"$"}{line#*: } ;; esac
  done
  case $path in
    /seen) body="$$ $cookies" ;;
    /got) body=$(cat /tmp/got) ;;
    *) body="<!doctype html><title>Development server</title><h1>It works</h1>" ;;
  esac
  printf 'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nContent-Length: %s\r\n\r\n%s' "${"$"}{#body}" "$body"
done
echo "$$ ended" >> /tmp/got
`

const signIn = { username: "riley", password: "correct horse battery" }
let swarm: Swarm
let forwarding: ChildProcess | undefined
let riley: Page
let sandbox = ""
/** Where nobody is signed in to the swarm. */
let stranger: BrowserContext

async function send(method: string, path: string, data?: object, page = riley) {
  const response = await page.request.fetch(`${swarm.url}/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
  const text = await response.text()
  expect(response.ok(), `${method} ${path}: ${text}`).toBe(true)
  return text && JSON.parse(text)
}

/** Forwards port 3000 to this computer, and returns its number here and where OpenCode says it is. */
async function forward() {
  forwarding?.kill()
  const started = await send("POST", "/device/start", { name: "Riley's laptop" })
  await send("POST", "/device-requests/answer", { code: started.code, approve: true })
  const { token } = await send("POST", "/device/token", { secret: started.secret })
  const { fingerprint } = await send("GET", "/status")
  const opencode = new URL("../../plugin/node_modules/.bin/opencode", import.meta.url).pathname
  const script = new URL("forwarding.ts", import.meta.url).pathname
  // The runtime inside the real OpenCode runs this instead of OpenCode.
  const env = { ...process.env, BUN_BE_BUN: "1" }
  forwarding = spawn(opencode, [script, swarm.url, fingerprint, token, sandbox, "3000"], { env, stdio: ["ignore", "pipe", "inherit"] })
  const address = (await printed(forwarding, /forwarded to \S+/)).slice("forwarded to ".length)
  return { address, port: address.split(":")[1]! }
}

/** Everything that the program ever heard. */
async function got(address: string) {
  const page = await stranger.newPage()
  await page.goto(`http://${address}/got`)
  const text = await page.evaluate(() => document.body.innerText)
  await page.close()
  return text
}

async function cookie(context: BrowserContext, name: string, domain: string) {
  const found = (await context.cookies()).find((one) => one.name === name && one.domain === domain)
  expect(found, `${name} for ${domain}`).toBeDefined()
  return found!.value
}

const own = (browser: Browser) => browser.newContext({ ignoreHTTPSErrors: true })
const seen = (page: Page) => page.evaluate(async () => (await fetch("/seen")).text())

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(true, "forwards")
  stranger = await own(browser)
  riley = await (await own(browser)).newPage()
  await send("POST", new URL(swarm.setupLink).pathname, signIn)
  const [{ id: person }] = await send("GET", "/people")
  const { id: host } = await send("POST", "/hosts", { name: "Home server" })
  await send("POST", `/hosts/${host}/machines`, { name: "Linux containers", system: "linux" })
  const { fingerprint } = await send("GET", "/status")
  const { code } = await send("POST", `/hosts/${host}/code`)
  await swarm.joinHost(host, code, `swarm-worker join ${swarm.url} --fingerprint ${fingerprint}`)
  await expect.poll(async () => (await send("GET", `/hosts/${host}`)).online).toBe(true)
  const machine = (await send("GET", `/hosts/${host}`)).machines[0].id
  await send("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
  await send("PATCH", `/hosts/${host}/machines/${machine}`, {
    sandboxes: await swarm.sandboxes("alpine:3.20"),
    network: { network: "proxy" },
  })
  sandbox = (await send("POST", `/machines/${machine}/sandboxes`, { name: "Shop" })).id
  await expect.poll(async () => (await send("GET", `/sandboxes/${sandbox}`)).state, { timeout: 60_000 }).toBe("running")
  const command = `cat > /tmp/program <<'END'\n${PROGRAM}\nEND\nsetsid nc -lk -s 127.0.0.1 -p 3000 -e sh /tmp/program </dev/null >/dev/null 2>&1 &`
  await riley.request.post(`${swarm.url}/api/sandboxes/${sandbox}/commands`, { data: { command }, headers: { "sec-fetch-site": "same-origin" } })
  const listens = async () => (await send("GET", `/sandboxes/${sandbox}/ports`)).ports.length
  await expect.poll(listens, { timeout: 15_000 }).toBe(1)
})

test.afterAll(async () => {
  forwarding?.kill()
  await swarm?.stop()
})

test("a browser never gives its sign-in to the program", async () => {
  expect(new URL(swarm.url).hostname).toBe("127.0.0.1")
  const { address, port } = await forward()
  // Another host than the swarm's, so that it works in this browser too.
  expect(address).toBe(`localhost:${port}`)
  const page = await riley.context().newPage()
  await page.goto(`http://${address}`)
  await expect(page.getByRole("heading", { name: "It works" })).toBeVisible()
  // This server has no previews, like one with a domain but no second name for them.
  await page.goto(`${swarm.url}/sandboxes/${sandbox}`)
  await expect(page.getByText("An administrator sets SWARM_PREVIEW_NAME, as the guide about domains says. In OpenCode, /swarm-ports works without it.")).toBeVisible()
  await expect(page.getByRole("button", { name: "Open port 3000" })).toHaveCount(0)
  await page.screenshot({ path: "test-results/previews-without-name.png", fullPage: true })

  const secret = await cookie(riley.context(), "__Host-sign-in", "127.0.0.1")
  const refused = await page.goto(`http://127.0.0.1:${port}/direct`)
  expect(refused?.status()).toBe(403)
  await expect(page.getByText("Your browser uses this address for the swarm too.")).toBeVisible()
  await page.screenshot({ path: "test-results/forward-refused.png" })
  // The swarm can't look into this, so nothing gets through.
  await expect(page.goto(`https://127.0.0.1:${port}/encrypted`)).rejects.toThrow("net::")
  await page.close()

  const all = await got(address)
  expect(all).toContain("GET /")
  for (const never of [secret, "sign-in", "/direct", "/encrypted"]) expect(all).not.toContain(never)
})

test("someone who signs in later doesn't give that to a connection from before", async ({ browser }) => {
  const { address, port } = await forward()
  const context = await own(browser)
  const page = await context.newPage()
  await page.goto(`http://127.0.0.1:${port}`)
  const connection = (await seen(page)).trim()
  expect(connection).toMatch(/^\d+$/)
  // The browser uses the same connection again.
  expect((await seen(page)).trim()).toBe(connection)

  await send("POST", "/sign-in", signIn, page)
  const secret = await cookie(context, "__Host-sign-in", "127.0.0.1")
  expect(await seen(page)).toContain("Your browser uses this address for the swarm too.")
  await expect.poll(() => got(address)).toContain(`${connection} ended`)
  const all = await got(address)
  for (const never of [secret, "sign-in"]) expect(all).not.toContain(never)
  await context.close()
})

test("a browser that shows a preview opens a forwarded port too", async ({ browser }) => {
  // Previews are at 127.0.0.1 then, and the swarm is at localhost.
  const { port: ofSwarm } = new URL(swarm.url)
  swarm.url = `https://localhost:${ofSwarm}`
  await swarm.restart({ SWARM_URL: swarm.url, SWARM_PREVIEW_PORTS: "0,0,0,0" })
  const context = await own(browser)
  riley = await context.newPage()
  await send("POST", "/sign-in", signIn)
  await expect.poll(async () => (await send("GET", `/sandboxes/${sandbox}`)).state, { timeout: 30_000 }).toBe("running")
  const { url } = await send("POST", `/sandboxes/${sandbox}/previews`, { port: 3000 })
  const page = await context.newPage()
  await page.goto(url)
  await expect(page.getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
  const secret = await cookie(context, "__Host-preview", "127.0.0.1")

  const { address, port } = await forward()
  expect(address).toBe(`127.0.0.1:${port}`)
  await page.goto(`http://${address}`)
  await expect(page.getByRole("heading", { name: "It works" })).toBeVisible()
  // It comes along, but says nothing.
  expect(await seen(page)).toContain(`__Host-preview=${"x".repeat(secret.length)}`)
  expect((await page.goto(`http://localhost:${port}/direct`))?.status()).toBe(403)

  const all = await got(address)
  for (const never of [secret, "sign-in", "/direct"]) expect(all).not.toContain(never)
})
