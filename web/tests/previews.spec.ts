import { networkInterfaces } from "node:os"

import { type BrowserContext, expect, type Page, test } from "@playwright/test"

import { Swarm } from "./swarm"

test.describe.configure({ mode: "serial" })

/** Not this computer's own name, so previews are where other computers find them. Only containers on
 * this computer know it. The test must never listen where others in the network can reach it. */
const address = networkInterfaces().docker0?.find(({ family }) => family === "IPv4")?.address

/** Runs for each connection to port 3000 in a sandbox. Its page tries what a hostile one would. */
const PROGRAM = String.raw`
end=$(printf '\r')
read -r method path version
key= cookies=
while IFS= read -r line; do
  line=${"$"}{line%"$end"}
  [ -n "$line" ] || break
  case $line in
    [Ss]ec-[Ww]eb[Ss]ocket-[Kk]ey:*) key=${"$"}{line#*: } ;;
    [Cc]ookie:*) cookies=${"$"}{line#*: } ;;
  esac
done
say() { printf 'HTTP/1.1 200 OK\r\nContent-Type: %s\r\nContent-Length: %s\r\n%s\r\n' "$1" "${"$"}{#2}" "$3"; printf %s "$2"; }
case $path in
  /live)
    hash=$(printf %s "${"$"}{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11" | sha1sum | cut -c1-40 | sed 's/../\\x&/g')
    printf 'HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n'
    printf 'Sec-WebSocket-Accept: %s\r\n\r\n' "$(printf "$hash" | base64)"
    printf '\201\005hello'
    exec cat >/dev/null ;;
  /worker.js) say text/javascript "self.onfetch = () => {}" ;;
  /seen) say text/plain "$cookies" ;;
  /kept.js) say text/javascript "window.kept = '$(cat /tmp/name)'" "Cache-Control: max-age=31536000, immutable$end
" ;;
  *) say text/html "<!doctype html><title>Development server</title><h1>It works</h1><script src=/kept.js></script>" \
      "Set-Cookie: session=$(cat /tmp/name); Path=/; HttpOnly$end
" ;;
esac
`

let swarm: Swarm
let context: BrowserContext
let riley: Page
let machine = ""

async function send(method: string, path: string, data?: object) {
  const response = await riley.request.fetch(`${swarm.url}/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
  expect(response.ok(), `${method} ${path}: ${await response.text()}`).toBe(true)
  const text = await response.text()
  return text && JSON.parse(text)
}

async function sandbox(name: string) {
  const { id } = await send("POST", `/machines/${machine}/sandboxes`, { name })
  await expect.poll(async () => (await send("GET", `/sandboxes/${id}`)).state, { timeout: 60_000 }).toBe("running")
  const script = `echo ${name} > /tmp/name; cat > /tmp/program <<'END'\n${PROGRAM}\nEND\nexec nc -lk -p 3000 -e sh /tmp/program`
  // The page stays open, because the program ends with it.
  const page = await context.newPage()
  await page.goto(`${swarm.url}/sandboxes/${id}`)
  await page.evaluate(
    ([path, script]) => void fetch(path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ command: script }) }),
    [`/api/sandboxes/${id}/commands`, script] as const,
  )
  await expect(page.getByRole("region", { name: "Ports" }).getByRole("row", { name: "3000" })).toBeVisible({ timeout: 15_000 })
  return `/sandboxes/${id}`
}

async function preview(sandbox: string) {
  const { url } = await send("POST", `${sandbox}/previews`, { port: 3000 })
  const page = await context.newPage()
  await page.goto(url)
  await expect(page.getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
  return page
}

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(true, "previews", address ?? "localhost")
  context = await browser.newContext({ baseURL: swarm.url, ignoreHTTPSErrors: true })
  riley = await context.newPage()
  await send("POST", new URL(swarm.setupLink).pathname, { username: "riley", password: "correct horse battery" })
  const [{ id: person }] = await send("GET", "/people")
  const { id: host } = await send("POST", "/hosts", { name: "Home server" })
  await send("POST", `/hosts/${host}/machines`, { name: "Linux containers", system: "linux" })
  const { fingerprint } = await send("GET", "/status")
  const { code } = await send("POST", `/hosts/${host}/code`)
  await swarm.joinHost(host, code, `swarm-worker join ${swarm.url} --fingerprint ${fingerprint}`)
  await expect.poll(async () => (await send("GET", `/hosts/${host}`)).online).toBe(true)
  machine = (await send("GET", `/hosts/${host}`)).machines[0].id
  await send("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
  await send("PATCH", `/hosts/${host}/machines/${machine}`, {
    sandboxes: await swarm.sandboxes("alpine:3.20"),
    shares: swarm.shares,
    network: { network: "proxy" },
  })
})

test.afterAll(() => swarm?.stop())

test("Riley opens and closes a preview on the sandbox's page", async () => {
  const shop = await sandbox("Shop")
  const page = await context.newPage()
  await page.goto(`${swarm.url}${shop}`)
  const ports = page.getByRole("region", { name: "Ports" })
  const dialog = page.getByRole("dialog")
  await ports.getByRole("button", { name: "Open port 3000" }).click()
  await expect(dialog.getByText("A preview can reach devices in your home network more easily than a website can.")).toBeVisible()
  await expect(dialog.getByText("whoever runs it could read along")).toBeVisible()
  await page.waitForTimeout(400) // The dialog fades in, and finds out about WebSockets.
  await expect(dialog.getByText("Pages may not update")).toHaveCount(0)
  await page.screenshot({ path: "test-results/preview-warning.png" })
  const open = async (name: string, from = dialog) => {
    const opened = context.waitForEvent("page")
    await from.getByRole("button", { name, exact: true }).click()
    const tab = await opened
    await expect(tab.getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
    expect(await tab.evaluate(() => window.opener)).toBe(null)
    return tab
  }
  const tab = await open("Open preview")
  await expect(dialog).toHaveCount(0)
  await expect(ports.getByText("Open", { exact: true }).first()).toBeVisible()
  // Showing it again is the same preview, without another question.
  const again = await open("Show port 3000", ports)
  expect(again.url()).toBe(tab.url())
  await again.close()

  // A port where nothing listens yet.
  await ports.getByLabel("Another port").fill("8000")
  await ports.getByRole("button", { name: "Open", exact: true }).click()
  const opened = context.waitForEvent("page")
  await dialog.getByRole("button", { name: "Open preview" }).click()
  const early = await opened
  await expect(early.getByText("Nothing answers on port 8000.")).toBeVisible({ timeout: 15_000 })
  await expect(ports.getByRole("row", { name: "8000" })).toContainText("keeps trying")
  await page.screenshot({ path: "test-results/previews-open.png", fullPage: true })

  await ports.getByRole("button", { name: "Close port 3000" }).click()
  await expect(ports.getByRole("button", { name: "Open port 3000" })).toBeVisible()
  await tab.reload()
  await expect(tab.getByText("This preview is closed.")).toBeVisible()

  // Another sandbox says which previews it closes. This is as wide as a phone.
  const blog = await sandbox("Blog")
  await page.setViewportSize({ width: 375, height: 700 })
  await page.goto(`${swarm.url}${blog}`)
  await ports.getByRole("button", { name: "Open port 3000" }).click()
  await expect(dialog.getByText("This closes your previews of Shop")).toBeVisible()
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/preview-other-phone.png" })
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await (await open("Open preview")).close()
  await expect(early.getByText("This preview is closed.")).toBeVisible({ timeout: 15_000 })
  await page.screenshot({ path: "test-results/previews-phone.png", fullPage: true })

  // A browser that opens no tab and refuses WebSockets, as older phones may.
  await page.addInitScript(() => {
    window.open = () => null
    window.WebSocket = class {
      constructor() {
        throw new Error("no WebSocket")
      }
    } as unknown as typeof WebSocket
  })
  await page.reload()
  await ports.getByLabel("Another port").fill("8001")
  await ports.getByRole("button", { name: "Open", exact: true }).click()
  await expect(dialog.getByText("Pages may not update by themselves")).toBeVisible()
  await dialog.getByRole("button", { name: "Open preview" }).click()
  const linked = context.waitForEvent("page")
  await ports.getByRole("link", { name: "Open the preview" }).click()
  await expect((await linked).getByText("Nothing answers on port 8001.")).toBeVisible({ timeout: 15_000 })
  for (const one of context.pages()) if (one !== riley) await one.close()
})

test("a hostile preview can't use the swarm or see the next sandbox", async () => {
  const [first, second] = [await sandbox("First"), await sandbox("Second")]
  const page = await preview(first)
  if (address) expect(page.url()).toMatch(/^https:\/\/\[::ffff:[0-9a-f:]+\]:\d+\/$/)
  const { origin } = new URL(page.url())
  await page.screenshot({ path: "test-results/preview.png" })

  const tried = await page.evaluate(async (swarm) => {
    const result = (test: Promise<unknown>) => test.then(String, (error: Error) => error.name)
    const socket = (url: string) =>
      new Promise((done) => {
        const socket = new WebSocket(url)
        socket.onmessage = ({ data }) => done(data)
        socket.onerror = () => done("refused")
      })
    const plain = { credentials: "include" } as const
    return {
      live: await socket(`wss://${location.host}/live`),
      cookies: document.cookie,
      seen: await (await fetch("/seen")).text(),
      opener: String(window.opener),
      worker: await result(navigator.serviceWorker.register("/worker.js")),
      read: await result(fetch(`${swarm}/api/status`, plain)),
      frame: await new Promise((done) => {
        const frame = document.createElement("iframe")
        frame.src = swarm
        frame.onload = () => {
          try {
            done(frame.contentDocument?.title ?? "nothing")
          } catch {
            done("nothing")
          }
        }
        document.body.append(frame)
      }),
      swarmSocket: await socket(`${swarm.replace("https", "wss")}/worker`),
    }
  }, swarm.url)
  expect(tried).toMatchObject({ live: "hello", cookies: "", opener: "null", worker: "TypeError", read: "TypeError", frame: "nothing", swarmSocket: "refused" })
  expect(tried.seen).toMatch(/^session=\w+$/)

  // It tries to act for Riley, and to push out or replace the sign-in.
  const asked: string[] = []
  context.on("request", (request) => {
    if (request.url().startsWith(`${swarm.url}/api/`) && request.frame().page() === page) asked.push(request.method())
  })
  await page.evaluate(async (swarm) => {
    await fetch(`${swarm}/api/sign-out`, { method: "POST", mode: "no-cors", credentials: "include" })
    for (let n = 0; n < 300; n++) document.cookie = `flood${n}=1; Secure; Path=/`
    document.cookie = "__Host-sign-in=planted; Secure; Path=/"
    localStorage.setItem("left", "behind")
    await caches.open("left").then((cache) => cache.put("/", new Response("behind")))
  }, swarm.url)
  expect(asked).toContain("POST")
  expect((await send("GET", "/status")).user.username).toBe("riley")
  await riley.goto(swarm.url)
  await expect(riley.getByRole("heading", { name: "Your machines" })).toBeVisible()

  // Another sandbox. The old page is still open, but nothing answers it any more.
  const next = await preview(second)
  expect(new URL(next.url()).origin).not.toBe(origin)
  expect(await next.evaluate(() => document.cookie)).toBe("")
  const old = await page.evaluate(async (next) => {
    const status = async (url: string) => fetch(url, { credentials: "include" }).then(({ status }) => status, () => "refused")
    return [await status("/seen"), await status(`${next}seen`)]
  }, next.url())
  expect(old).toEqual([403, "refused"])

  // Through all other places, back to the first address. The first sandbox left nothing there.
  let last = next
  for (let n = 0; n < 8 && new URL(last.url()).origin !== origin; n++) {
    await last.close()
    last = await preview(n % 2 ? second : first)
  }
  expect(new URL(last.url()).origin).toBe(origin)
  const left = await last.evaluate(async () => [localStorage.length, (await caches.keys()).length, document.cookie])
  expect(left).toEqual([0, 0, ""])
})

test("the browser asks each sandbox for its own files", async () => {
  const [first, second] = [await sandbox("Third"), await sandbox("Fourth")]
  for (let n = 0; n < 9; n++) {
    const page = await preview(n % 2 ? second : first)
    // Its script comes after the text that the preview shows first.
    const kept = await page.waitForFunction(() => (window as unknown as { kept?: string }).kept).then((kept) => kept.jsonValue())
    const [, seen] = (await page.evaluate(async () => (await fetch("/seen")).text())).split("=")
    // Each has the name of its sandbox. An old copy would have the other one.
    expect([kept, seen]).toEqual(n % 2 ? ["Fourth", "Fourth"] : ["Third", "Third"])
    await page.close()
  }
})
