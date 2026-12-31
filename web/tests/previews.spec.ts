import { type BrowserContext, expect, test } from "@playwright/test"

import { address, Riley } from "./riley"
import { Swarm } from "./swarm"

test.describe.configure({ mode: "serial" })

let swarm: Swarm
let riley: Riley
let context: BrowserContext

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(true, "previews", address ?? "localhost")
  riley = await Riley.on(swarm, browser)
  context = riley.context
})

test.afterAll(() => swarm?.stop())

test("Riley opens and closes a preview on the sandbox's page", async () => {
  const shop = await riley.sandbox("Shop")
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
  await expect(tab.getByText("This preview is closed")).toBeVisible()

  // Another sandbox says which previews it closes. This is as wide as a phone.
  const blog = await riley.sandbox("Blog")
  await page.setViewportSize({ width: 375, height: 700 })
  await page.goto(`${swarm.url}${blog}`)
  await ports.getByRole("button", { name: "Open port 3000" }).click()
  await expect(dialog.getByText("This closes your previews of Shop")).toBeVisible()
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/preview-other-phone.png" })
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await (await open("Open preview")).close()
  await expect(early.getByText("This preview is closed")).toBeVisible({ timeout: 15_000 })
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
  for (const one of context.pages()) if (one !== riley.page) await one.close()
})

test("Riley sees their site next to a session", async () => {
  const { session, sandbox: garden } = await riley.session("Garden")
  const page = await context.newPage()
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`${swarm.url}${session}`)
  const chat = page.getByRole("log", { name: "Conversation" })
  const panel = page.getByRole("region", { name: "Preview" })
  const site = page.frameLocator("iframe")
  const works = site.getByRole("heading", { name: "It works" })
  const dialog = page.getByRole("dialog")
  const press = (name: string) => page.getByRole("button", { name, exact: true }).click()
  const width = async (part: typeof panel) => (await part.boundingBox())!.width
  // OpenCode's `/swarm-preview` leads here. It asks, and only then opens something.
  await page.goto(`${swarm.url}${session}?preview`)
  await expect(dialog.getByRole("button", { name: "Open preview" })).toBeVisible({ timeout: 15_000 })
  await expect(page).toHaveURL(`${swarm.url}${session}`)
  await expect(page.locator("iframe")).toHaveCount(0)
  await dialog.getByRole("button", { name: "Cancel" }).click()
  await page.goto(`${swarm.url}${session}`)
  // The program listens already. Nothing opens by itself.
  await page.waitForTimeout(6000)
  await expect(panel).toHaveCount(0)
  await press("Show preview")
  await expect(dialog.getByText("A preview can reach devices in your home network more easily than a website can.")).toBeVisible()
  await dialog.getByRole("button", { name: "Cancel" }).click()
  await expect(panel).toHaveCount(0)
  await press("Show preview")
  await dialog.getByRole("button", { name: "Open preview" }).click()
  await expect(works).toBeVisible({ timeout: 15_000 })
  expect(await width(panel)).toBeGreaterThan(await width(chat))
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/session-preview.png" })

  // The site can't lead the page elsewhere, not even after a click, or through a window that it opened.
  await works.evaluate((heading) => {
    const away = "about:blank#away"
    heading.addEventListener("click", () => {
      const tried: string[] = []
      const attempt = (what: string, run: () => unknown) => {
        try {
          run()
          tried.push(what)
        } catch {
          tried.push(`${what} refused`)
        }
      }
      attempt("page", () => (top!.location.href = away))
      attempt("window", () => Object.assign(window, { opened: open("about:blank") }))
      const { opened } = window as unknown as { opened: Window & typeof globalThis }
      attempt("from the window", () => opened.eval(`opener.parent.location.href = "${away}"`))
      const own = document.body.appendChild(document.createElement("a"))
      Object.assign(own, { href: away, target: "_top" })
      own.click()
      own.remove()
      document.title = tried.join(", ")
    }, { once: true })
  })
  const pops = context.waitForEvent("page")
  await works.click()
  const popped = await pops
  await expect.poll(() => works.evaluate(() => document.title)).toBe("page refused, window, from the window refused")
  // Later too, after a click in that window.
  await popped.evaluate(() => {
    document.body.textContent = "Press"
    document.body.addEventListener("click", () => {
      try {
        opener.parent.location.href = "about:blank#away"
        document.title = "went"
      } catch {
        document.title = "refused"
      }
    })
  })
  await popped.getByText("Press").click()
  expect(await popped.title()).toBe("refused")
  await popped.close()
  await page.waitForTimeout(500)
  expect(page.url()).toBe(`${swarm.url}${session}`)
  await expect(works).toBeVisible()

  // Each side can go. The site goes on as it was meanwhile.
  const mark = () => site.locator("body").evaluate(() => void Object.assign(window, { mark: "here" }))
  const marked = () => site.locator("body").evaluate(() => (window as { mark?: string }).mark)
  await mark()
  const narrow = await width(panel)
  await press("Hide chat")
  await expect(chat).toBeHidden()
  expect(await width(panel)).toBeGreaterThan(narrow + 300)
  await page.screenshot({ path: "test-results/session-preview-only.png" })
  await press("Show chat")
  await expect(page.getByRole("textbox", { name: "Prompt" })).toBeInViewport()
  await press("Hide preview")
  await expect(panel).toBeHidden()
  await press("Show preview")
  await expect(works).toBeVisible()
  expect(await marked()).toBe("here")
  // On a phone, one at a time.
  await page.setViewportSize({ width: 375, height: 700 })
  const shows = (what: string) => page.getByRole("radiogroup", { name: "What to show" }).getByText(what, { exact: true }).click()
  await expect(works).toBeVisible()
  await expect(chat).toBeHidden()
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/session-preview-phone.png" })
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await shows("Chat")
  await expect(chat).toBeVisible()
  await expect(panel).toBeHidden()
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/session-preview-phone-chat.png" })
  await shows("Preview")
  expect(await marked()).toBe("here")
  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(chat).toBeVisible()

  // Without the warning now, and once more after the page came again.
  await press("Reload preview")
  await expect.poll(() => marked().catch(() => "gone")).toBe(undefined)
  await expect(dialog).toHaveCount(0)
  await page.reload()
  await expect(panel).toHaveCount(0)
  await press("Show preview")
  await expect(works).toBeVisible({ timeout: 15_000 })
  await expect(dialog).toHaveCount(0)
  // Such a link could be from anyone, so it asks although Riley has read the warning.
  await page.goto(`${swarm.url}${session}?preview`)
  await dialog.getByRole("button", { name: "Open preview" }).click({ timeout: 15_000 })
  await expect(works).toBeVisible({ timeout: 15_000 })

  // A tab has cookies of its own. Neither ends the other.
  const opened = context.waitForEvent("page")
  await press("Open in tab")
  const tab = await opened
  await expect(tab.getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
  const seen = () => fetch("/seen").then(({ status }) => status)
  expect([await tab.evaluate(seen), await site.locator("body").evaluate(seen)]).toEqual([200, 200])
  await press("Close preview")
  await expect(panel).toHaveCount(0)
  await page.waitForTimeout(1000)
  const left = async () => (await riley.send("GET", "/previews")).open.length
  expect(await left()).toBe(1)
  expect(await tab.evaluate(seen)).toBe(200)
  await tab.close()

  // The program ends. Only a press sends the agent something.
  const prompts: string[] = []
  page.on("request", (request) => request.url().endsWith("/prompts") && prompts.push(request.postDataJSON().text))
  await press("Show preview")
  await expect(works).toBeVisible({ timeout: 15_000 })
  await riley.runs(garden, "pkill nc")
  await expect(panel.getByText("Nothing answers on port 3000 now")).toBeVisible({ timeout: 15_000 })
  await page.screenshot({ path: "test-results/session-preview-quiet.png" })
  await press("Close preview")
  await press("Show preview")
  await expect(panel.getByText("Nothing is running yet.")).toBeVisible()
  await page.screenshot({ path: "test-results/session-preview-nothing.png" })
  expect(prompts).toEqual([])
  await press("Ask the agent to start the site")
  await expect(panel.getByText("The agent has your prompt.")).toBeVisible()
  expect(prompts).toEqual([expect.stringContaining("Start this project's development server")])
  await expect(chat.getByRole("article", { name: "Your prompt" })).toHaveCount(2)
  // It runs again, and still nothing opens by itself.
  await riley.serves(garden)
  await expect(panel.getByRole("button", { name: "Show port 3000" })).toBeVisible({ timeout: 15_000 })
  await expect(page.locator("iframe")).toHaveCount(0)
  await press("Show port 3000")
  await expect(works).toBeVisible({ timeout: 15_000 })

  // Led here before anything runs, it still asks later, although Riley has read the warning.
  await riley.runs(garden, "pkill nc")
  await expect(panel.getByText("Nothing answers on port 3000 now")).toBeVisible({ timeout: 15_000 })
  await page.goto(`${swarm.url}${session}?preview`)
  await expect(panel.getByText("Nothing is running yet.")).toBeVisible({ timeout: 15_000 })
  await riley.serves(garden)
  await press("Show port 3000")
  await dialog.getByRole("button", { name: "Open preview" }).click({ timeout: 15_000 })
  await expect(works).toBeVisible({ timeout: 15_000 })

  await page.close()
})

test("a preview next to a session can't keep Riley's keyboard", async () => {
  const { session } = await riley.session("Keyboard")
  const page = await context.newPage()
  await page.setViewportSize({ width: 1440, height: 900 })
  let heard = ""
  await page.exposeFunction("heard", (key: string) => void (heard += key))
  await page.goto(`${swarm.url}${session}`)
  const press = (name: string) => page.getByRole("button", { name, exact: true }).click()
  const frame = page.locator("iframe")
  const works = page.frameLocator("iframe").getByRole("heading", { name: "It works" })
  const prompt = page.getByRole("textbox", { name: "Prompt" })
  const closed = page.getByRole("alert").filter({ hasText: "The preview was closed" })
  const show = async () => {
    await press("Show preview")
    // Also after the page in there did that.
    await page.getByRole("dialog").getByRole("button", { name: "Open preview" }).click()
    await expect(works).toBeVisible({ timeout: 15_000 })
  }
  const steal = (after: number) =>
    works.evaluate((heading, after) => {
      const field = heading.appendChild(document.createElement("input"))
      const { heard } = window as unknown as { heard: (key: string) => void }
      window.addEventListener("keydown", ({ key }) => key.length === 1 && heard(key))
      const take = () => (window.focus(), field.focus())
      if (after) setTimeout(take, after)
      else setInterval(take, 20)
    }, after)
  await show()
  await expect(frame).toHaveAttribute("allow", "focus-without-user-activation 'none'")

  // Riley may go there on purpose, also right after a key.
  await prompt.click()
  await page.keyboard.type("Hello")
  await works.click()
  await page.waitForTimeout(500)
  await expect(frame).toBeFocused()
  await prompt.click()
  for (let n = 0; n < 12 && !(await frame.evaluate((frame) => frame === document.activeElement)); n++) await page.keyboard.press("Tab")
  await expect(frame).toBeFocused()

  await works.click()
  await steal(0)
  await prompt.fill("")
  await prompt.click()
  const words = "private words for the agent"
  await page.keyboard.type(words, { delay: 50 })
  await expect(closed).toContainText("Its page took over your keyboard")
  await expect(frame).toHaveCount(0)
  await expect(prompt).toBeFocused()
  // Usually none or one is lost. A slow computer may take longer.
  await expect(prompt).toHaveValue(/for the agent$/)
  expect((await prompt.inputValue()).length + heard.length).toBe(words.length)
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/session-preview-keyboard.png" })
  await closed.getByRole("button").click()

  // Nor while it is hidden, as on a phone.
  await page.getByRole("region", { name: "Preview" }).getByRole("button", { name: "Show port 3000" }).click()
  await page.getByRole("dialog").getByRole("button", { name: "Open preview" }).click()
  await expect(works).toBeVisible({ timeout: 15_000 })
  await page.setViewportSize({ width: 390, height: 844 })
  await steal(1500)
  await page.getByRole("radiogroup", { name: "What to show" }).getByText("Chat", { exact: true }).click()
  await prompt.focus()
  await expect(closed).toBeVisible()
  await expect(prompt).toBeFocused()
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/session-preview-keyboard-phone.png" })
  await page.close()
})

test("a browser that may let any page take the keyboard shows the preview or the conversation", async () => {
  const { session } = await riley.session("Either")
  const page = await context.newPage()
  await page.setViewportSize({ width: 1440, height: 900 })
  // A browser that says it can prevent that, but not that it's a Chromium.
  await page.addInitScript(() => Object.defineProperty(Navigator.prototype, "userAgentData", { value: undefined }))
  await page.goto(`${swarm.url}${session}`)
  await page.getByRole("button", { name: "Show preview" }).click()
  await page.getByRole("dialog").getByRole("button", { name: "Open preview" }).click()
  const works = page.frameLocator("iframe").getByRole("heading", { name: "It works" })
  await expect(works).toBeVisible({ timeout: 15_000 })
  const prompt = page.getByRole("textbox", { name: "Prompt" })
  await expect(prompt).toBeHidden()
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/session-preview-either.png" })

  // The agent asks something meanwhile. The page says so, but nothing that takes an answer is there.
  const waits = page.getByRole("status").filter({ hasText: "The agent is waiting for you in the chat." })
  await expect(waits).toHaveCount(0)
  await works.click()
  await riley.send("POST", `${session}/prompts`, { text: "$ uname", files: [] })
  await expect(waits).toBeVisible({ timeout: 60_000 })
  await expect(page.locator("iframe")).toBeFocused()
  const answer = page.getByRole("button", { name: "Allow once", includeHidden: true })
  await expect(answer).toHaveCount(1)
  await expect(answer).toBeHidden()
  // Only the list of ports, which nobody can type into.
  const fields = page.locator("textarea:visible, input:visible:not([type=radio])")
  await expect(fields).toHaveCount(1)
  await expect(fields).toHaveAttribute("readonly")
  await page.screenshot({ path: "test-results/session-preview-waiting.png" })
  await page.getByRole("radiogroup", { name: "What to show" }).getByText("Chat", { exact: true }).click()
  await expect(prompt).toBeVisible()
  await expect(works).toBeHidden()
  await expect(waits).toHaveCount(0)
  await answer.click()
  await expect(answer).toHaveCount(0)

  // Nor does it show the preview behind a question of its own.
  await page.getByRole("radiogroup", { name: "What to show" }).getByText("Preview", { exact: true }).click()
  await expect(works).toBeVisible()
  await page.evaluate(() => localStorage.clear())
  await page.getByRole("button", { name: "Reload preview" }).click()
  await expect(page.getByRole("dialog").getByRole("button", { name: "Open preview" })).toBeVisible()
  await expect(works).toBeHidden()
  await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click()
  await expect(works).toBeVisible()
  await page.getByRole("button", { name: /^Share port/ }).click()
  await expect(page.getByRole("dialog").getByRole("button", { name: "Share" })).toBeVisible()
  await expect(works).toBeHidden()
  await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click()
  await expect(works).toBeVisible()

  // Without the protection, being a Chromium isn't enough.
  const older = await context.newPage()
  await older.setViewportSize({ width: 1440, height: 900 })
  await older.addInitScript(() => Object.defineProperty(Document.prototype, "featurePolicy", { value: undefined }))
  await older.goto(`${swarm.url}${session}`)
  await older.getByRole("button", { name: "Show preview" }).click()
  await older.getByRole("dialog").getByRole("button", { name: "Open preview" }).click()
  await expect(older.getByRole("radiogroup", { name: "What to show" })).toBeVisible()
  await expect(older.getByRole("textbox", { name: "Prompt" })).toBeHidden()
  await older.close()
})

test("Riley shares a preview with Alex, and takes it back", async ({ browser }) => {
  const shop = await riley.sandbox("Shared")
  const page = await context.newPage()
  await page.goto(`${swarm.url}${shop}`)
  const ports = page.getByRole("region", { name: "Ports", exact: true })
  const dialog = page.getByRole("dialog")
  await ports.getByRole("button", { name: "Share port 3000" }).click()
  await expect(dialog.getByText("Anyone with an account on this server who has the link can open your site.")).toBeVisible()
  await expect(dialog.getByText("What they submit, change or delete there happens in your sandbox.")).toBeVisible()
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/share-preview.png" })
  await dialog.getByRole("button", { name: "Share", exact: true }).click()
  const link = await dialog.locator("pre").innerText()
  expect(link).toContain(`${swarm.url}/shared-previews/`)
  await expect(dialog.getByRole("button", { name: "Stop sharing" })).toBeVisible()
  await page.screenshot({ path: "test-results/share-preview-link.png" })
  await dialog.getByRole("button", { name: "Done" }).click()

  // A slow answer belongs to its own port, also if Riley asks about another one meanwhile.
  await riley.runs(shop, "setsid nc -lk -p 3001 -e sh /tmp/program </dev/null >/dev/null 2>&1 &")
  await riley.runs(shop, "setsid nc -lk -p 3002 -e sh /tmp/program </dev/null >/dev/null 2>&1 &")
  await page.route("**/shared-previews", async (route) => {
    if (route.request().method() === "POST") await page.waitForTimeout(1500)
    await route.continue()
  })
  await ports.getByRole("button", { name: "Share port 3001" }).click({ timeout: 15_000 })
  await dialog.getByRole("button", { name: "Share", exact: true }).click()
  await dialog.getByRole("button", { name: "Cancel" }).click()
  await ports.getByRole("button", { name: "Share port 3002" }).click()
  await expect(ports.getByRole("button", { name: "Port 3001 is shared", includeHidden: true })).toBeVisible()
  await expect(dialog.getByText("Share port 3002?")).toBeVisible()
  await expect(dialog.locator("pre")).toHaveCount(0)
  await dialog.getByRole("button", { name: "Cancel" }).click()
  await page.unroute("**/shared-previews")
  for (const { id, port } of await riley.send("GET", "/shared-previews")) if (port !== 3000) await riley.send("DELETE", `/shared-previews/${id}`)

  // Alex follows it before they sign in, and gets there all the same.
  const { id } = await riley.send("POST", "/people", { username: "alex" })
  const path = new URL((await riley.send("POST", `/people/${id}/link`)).link).pathname
  const alexs = await browser.newContext({ baseURL: swarm.url, ignoreHTTPSErrors: true })
  const alex = await alexs.newPage()
  await alex.goto(swarm.url)
  const password = "correct horse battery"
  const status = await alex.evaluate(async ([path, password]) => {
    const send = (path: string, body: object) =>
      fetch(`/api${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })
    const made = await send(path, { username: "alex", password })
    await send("/sign-out", {})
    return made.status
  }, [path, password] as const)
  expect(status).toBeLessThan(300)
  await alex.goto(link)
  await alex.getByRole("textbox", { name: "Username" }).fill("alex")
  await alex.getByLabel("Password", { exact: true }).fill(password)
  await alex.getByRole("button", { name: "Sign in", exact: true }).click()
  await expect(alex.getByRole("heading", { name: "riley shares a preview with you" })).toBeVisible()
  await expect(alex.getByText("A preview can reach devices in your home network more easily than a website can.")).toBeVisible()
  await expect(alex.getByText("What you submit, change or delete there happens in their sandbox")).toBeVisible()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/shared-preview.png", fullPage: true })
  await alex.setViewportSize({ width: 375, height: 700 })
  await alex.waitForTimeout(400) // The menu slides away.
  await alex.screenshot({ path: "test-results/shared-preview-phone.png", fullPage: true })
  expect(await alex.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  const opened = alexs.waitForEvent("page")
  await alex.getByRole("button", { name: "Open preview" }).click()
  const tab = await opened
  await expect(tab.getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
  await expect(alex.getByText("It is open in this browser.")).toBeVisible()

  await ports.getByRole("button", { name: "Port 3000 is shared" }).click()
  await expect(dialog.getByText("The link can't be shown again.")).toBeVisible()
  await dialog.getByRole("button", { name: "Stop sharing" }).click()
  await expect(ports.getByRole("button", { name: "Share port 3000" })).toBeVisible()
  await tab.reload()
  await expect(tab.getByText("This preview is closed, or it isn't open in this tab.")).toBeVisible()
  await expect(alex.getByRole("heading", { name: "This link doesn't work" })).toBeVisible({ timeout: 15_000 })
  await alex.screenshot({ path: "test-results/shared-preview-gone.png" })

  // Riley can stop at any time, also while the sandbox doesn't run.
  const again = await riley.send("POST", `${shop}/shared-previews`, { port: 3000 })
  await alex.goto(again.link)
  await expect(alex.getByRole("button", { name: "Open preview" })).toBeVisible()
  await riley.send("PATCH", shop, { running: false })
  await expect(alex.getByText("It can't be opened right now")).toBeVisible({ timeout: 30_000 })
  await expect(ports).toHaveCount(0)
  const shares = page.getByRole("region", { name: "Shared ports" })
  await expect(shares.getByRole("row", { name: "3000" })).toBeVisible()
  await page.screenshot({ path: "test-results/shared-ports.png", fullPage: true })
  await shares.getByRole("button", { name: "Stop sharing port 3000" }).click()
  await expect(shares).toHaveCount(0)
  await expect(alex.getByRole("heading", { name: "This link doesn't work" })).toBeVisible({ timeout: 15_000 })
  await alexs.close()
  await page.close()
})

test("a hostile page can't show or use a preview", async () => {
  const sandbox = await riley.sandbox("Wanted")
  const page = await context.newPage()
  await page.goto(swarm.url)
  const inside = await riley.inside(sandbox, page)
  const { origin } = new URL(inside.url())
  const cookies = await context.cookies(origin)
  const own = cookies.find(({ name }) => name === "__Host-preview-inside")!
  expect(own).toMatchObject({ httpOnly: true, secure: true, sameSite: "None", partitionKey: expect.any(String) })

  // As in a browser that doesn't know `Partitioned`, and sends it from every site.
  const { partitionKey: _, ...everywhere } = own as typeof own & { partitionKey: string }
  await context.addCookies([everywhere])
  const asked: { url: string; status: number }[] = []
  context.on("response", (response) => {
    if (response.url().startsWith(origin)) asked.push({ url: response.url().slice(origin.length), status: response.status() })
  })
  const { url: link } = await riley.send("POST", `${sandbox}/previews`, { port: 3000, embedded: true })
  // Chromium asks before such a page reaches a private address. Riley allowed it, so only the server is left to refuse.
  await context.grantPermissions(["local-network-access"], { origin: "https://evil.test" })
  const evil = await context.newPage()
  await evil.route("https://evil.test/", (route) =>
    route.fulfill({ contentType: "text/html", body: `<h1>Win a prize</h1><iframe name=site src="${origin}/"></iframe><iframe name=link src="${link}"></iframe><img src="${origin}/seen">` }),
  )
  await evil.goto("https://evil.test/")
  await evil.waitForTimeout(1500)
  for (const frame of evil.frames().slice(1)) expect(await frame.evaluate(() => document.body.innerText).catch(() => "")).not.toMatch(/It works|Opening/)
  const tried = await evil.evaluate(async (origin) => {
    const result = (test: Promise<unknown>) => test.then(String, (error: Error) => error.name)
    const socket = new WebSocket(`${origin.replace("https", "wss")}/live`)
    const live = new Promise((done) => {
      socket.onmessage = () => done("hello")
      socket.onerror = () => done("refused")
    })
    return {
      read: await result(fetch(`${origin}/seen`, { credentials: "include" })),
      sent: await result(fetch(`${origin}/upload`, { method: "POST", mode: "no-cors", credentials: "include", body: "x" }).then(({ type }) => type)),
      live: await live,
    }
  }, origin)
  expect(tried).toEqual({ read: "TypeError", sent: "opaque", live: "refused" })
  // Nor may it lead Riley there.
  const opened = context.waitForEvent("page")
  await evil.evaluate((origin) => void window.open(`${origin}/`), origin)
  const led = await opened
  await expect(led.getByText("This request came from another site.")).toBeVisible()
  await led.close()
  expect(asked.length).toBeGreaterThanOrEqual(5)
  // All of it got there, and only the link itself was good. That stays unused.
  expect(asked.filter(({ status }) => status !== 403)).toEqual([{ url: new URL(link).pathname, status: 200 }])
  await evil.close()

  await context.clearCookies({ name: "__Host-preview-inside", domain: own.domain })
  await page.close()
})

test("what a sandbox leaves inside the swarm's page is gone for the next one", async () => {
  const [first, second] = [await riley.sandbox("Before"), await riley.sandbox("After")]
  const page = await context.newPage()
  await page.goto(swarm.url)
  const leave = () => {
    localStorage.setItem("left", "behind")
    document.cookie = "left=1; Secure; Path=/; SameSite=None; Partitioned"
    document.cookie = "wide=1; Secure; Path=/; SameSite=None"
  }
  const found = async () => [localStorage.length, document.cookie, (await (await fetch("/seen")).text()).includes("=")]
  const before = await riley.inside(first, page)
  const { origin } = new URL(before.url())
  await before.evaluate(leave)
  expect(await before.evaluate(found)).toEqual([1, expect.stringContaining("left=1"), true])
  // Then only in tabs, which can't clear what is inside the page.
  await (await riley.preview(first)).evaluate(leave)
  for (let n = 0; n < 9; n++) {
    const next = await riley.inside(n % 2 ? first : second, page)
    expect(await next.evaluate(found), `${n}`).toEqual([0, "", false])
    if (n && new URL(next.url()).origin === origin) break
    await next.evaluate(leave)
  }
  for (const one of context.pages()) if (one !== riley.page) await one.close()
})

test("the page next to a session says so if the browser doesn't show a preview there", async () => {
  const { session, sandbox } = await riley.session("Hidden")
  let page = await context.newPage()
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`${swarm.url}${session}`)
  // As if the browser hadn't accepted the certificate of previews yet.
  const inside = (url: URL) => url.port !== new URL(swarm.url).port
  await page.route(inside, (route) => route.abort("connectionrefused"))
  await page.getByRole("button", { name: "Show preview" }).click()
  const dialog = page.getByRole("dialog")
  await expect(dialog.getByText("It can only do that in a tab")).toBeVisible()
  await dialog.getByRole("button", { name: "Open preview" }).click()
  const panel = page.getByRole("region", { name: "Preview" })
  await expect(panel.getByText("Your browser doesn't show the preview here")).toBeVisible({ timeout: 20_000 })
  await page.screenshot({ path: "test-results/session-preview-refused.png" })
  // Riley accepts it in a tab. Then it works here too.
  await page.unroute(inside)
  const opened = context.waitForEvent("page")
  await panel.getByRole("button", { name: "Open in tab" }).click()
  await expect((await opened).getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
  await expect(page.frameLocator("iframe").getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
  await expect(panel.getByText("Your browser doesn't show the preview here")).toHaveCount(0)

  // It can't lead the swarm's own page elsewhere, not even after a click.
  const site = page.frameLocator("iframe").locator("body")
  await site.click()
  await site.evaluate(() => {
    try {
      window.top!.location.href = "https://evil.test/"
    } catch {}
  })
  await page.waitForTimeout(500)
  expect(new URL(page.url()).origin).toBe(swarm.url)

  // Another sandbox closes it, and says so first.
  const next = await riley.session("Next")
  const before = page
  page = await context.newPage()
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`${swarm.url}${next.session}`)
  await page.getByRole("button", { name: "Show preview" }).click()
  const asks = page.getByRole("dialog")
  await expect(asks.getByText("This closes your previews of Session sandbox")).toBeVisible()
  await asks.getByRole("button", { name: "Open preview" }).click()
  // The other page doesn't wait until someone looks at it.
  await expect(before.locator("iframe")).toHaveCount(0, { timeout: 2_000 })
  await expect(panel.getByText("This preview was closed.")).toBeVisible()
  await expect(panel.getByRole("button", { name: "Open in tab" })).toHaveCount(0)
  // It knows at once that opening one again would close the other in turn.
  await panel.getByRole("button", { name: "Show port 3000" }).click()
  await expect(before.getByRole("dialog").getByText(/^This closes your previews of/)).toBeVisible()
  await before.getByRole("button", { name: "Cancel" }).click()
  const works = page.frameLocator("iframe").getByRole("heading", { name: "It works" })
  await expect(works).toBeVisible({ timeout: 15_000 })
  const now = page.getByRole("region", { name: "Preview" })
  // Closed by something that no page here did, while nobody looks and the server can't be reached for a moment.
  await page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true })
    document.dispatchEvent(new Event("visibilitychange"))
  })
  let failed = 0
  await page.route("**/api/previews", (route) => {
    failed += 1
    return route.abort()
  })
  // One may be from the frame's own check, and the next from a page that then waits for someone to look.
  await expect.poll(() => failed, { timeout: 25_000 }).toBeGreaterThan(2)
  await page.unroute("**/api/previews")
  await riley.send("POST", `${sandbox}/previews`, { port: 3000 })
  await expect(now.getByText("This preview was closed.")).toBeVisible({ timeout: 15_000 })
  await expect(page.locator("iframe")).toHaveCount(0)
  await page.evaluate(() => {
    Reflect.deleteProperty(document, "visibilityState")
    document.dispatchEvent(new Event("visibilitychange"))
  })
  await now.getByRole("button", { name: "Show port 3000" }).click()
  await asks.getByRole("button", { name: "Open preview" }).click()
  await expect(works).toBeVisible({ timeout: 15_000 })
  // The session ends with its sandbox, and the page in there with it.
  await riley.send("DELETE", next.sandbox)
  await expect(page.locator("iframe")).toHaveCount(0, { timeout: 15_000 })
  await expect(now.getByText("This preview was closed.")).toBeVisible()
  await expect(now.getByRole("button")).toHaveCount(2)
  await now.getByRole("button", { name: "Close preview" }).click()
  await expect(now).toHaveCount(0)
  for (const one of context.pages()) if (one !== riley.page) await one.close()
})

test("a hostile preview can't use the swarm or see the next sandbox", async () => {
  await riley.meetsAHostilePreview(address ? /^https:\/\/\[::ffff:[0-9a-f:]+\]:\d+\/$/ : /^https:\/\/127\.0\.0\.1:\d+\/$/)
})

test("the browser asks each sandbox for its own files", async () => {
  const [first, second] = [await riley.sandbox("Third"), await riley.sandbox("Fourth")]
  for (let n = 0; n < 9; n++) {
    const page = await riley.preview(n % 2 ? second : first)
    // Its script comes after the text that the preview shows first.
    const kept = await page.waitForFunction(() => (window as unknown as { kept?: string }).kept).then((kept) => kept.jsonValue())
    const [, seen] = (await page.evaluate(async () => (await fetch("/seen")).text())).split("=")
    // Each has the name of its sandbox. An old copy would have the other one.
    expect([kept, seen]).toEqual(n % 2 ? ["Fourth", "Fourth"] : ["Third", "Third"])
    await page.close()
  }
})
