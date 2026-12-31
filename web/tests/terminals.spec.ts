import { type BrowserContext, expect, type Page, test } from "@playwright/test"

import { Swarm } from "./swarm"

test.describe.configure({ mode: "serial" })

let swarm: Swarm
let context: BrowserContext
let riley: Page
let sandbox = ""
const problems: string[] = []

async function send(method: string, path: string, data?: object) {
  const response = await riley.request.fetch(`/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
  expect(response.ok(), `${method} ${path}: ${await response.text()}`).toBe(true)
  const text = await response.text()
  return text && JSON.parse(text)
}

async function newPage() {
  const page = await context.newPage()
  page.on("pageerror", (error) => problems.push(error.message))
  page.on("console", (message) => {
    if (message.type() === "error" && !message.text().startsWith("Failed to load resource")) problems.push(message.text())
  })
  return page
}

const terminal = (page: Page) => page.getByRole("region", { name: "Terminal", exact: true })
const shows = (page: Page, text: string | RegExp) => expect(terminal(page)).toContainText(text, { timeout: 15_000 })
/** How a shell's prompt ends, for root or anyone else. */
const PROMPT = /[#$]/
const press = (page: Page, name: string) => page.getByRole("button", { name, exact: true }).click()
const dialog = (page: Page) => page.getByRole("dialog")

async function run(page: Page, line: string) {
  await terminal(page).locator("textarea").focus()
  await page.keyboard.type(line)
  await page.keyboard.press("Enter")
}

/** Everything in the terminal, also what is out of sight. */
async function text(page: Page) {
  await press(page, "Show as text")
  const all = await dialog(page).locator("pre").innerText()
  await page.keyboard.press("Escape")
  await expect(dialog(page)).toHaveCount(0)
  return all
}

const paste = (page: Page, text: string) =>
  terminal(page)
    .locator("textarea")
    .evaluate((field, text) => {
      const clipboardData = new DataTransfer()
      clipboardData.setData("text/plain", text)
      field.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }))
    }, text)

/** Ends all terminals, and opens a page with a new one. */
async function fresh(page: Page) {
  await page.goto("about:blank")
  for (const { id } of await send("GET", `${sandbox}/terminals`)) await send("POST", `${sandbox}/terminals/${id}/end`, { unlessBusy: false })
  await page.goto(`${sandbox}/terminals`)
  await shows(page, PROMPT)
}

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(false, "terminals")
  context = await browser.newContext({ baseURL: swarm.url, permissions: ["clipboard-read", "clipboard-write"] })
  riley = await newPage()
  await send("POST", new URL(swarm.setupLink).pathname, { username: "riley", password: "correct horse battery" })
  const [{ id: person }] = await send("GET", "/people")
  const { id: host } = await send("POST", "/hosts", { name: "Home server" })
  await send("POST", `/hosts/${host}/machines`, { name: "Linux containers", system: "linux" })
  await swarm.joinHost(host, (await send("POST", `/hosts/${host}/code`)).code)
  await expect.poll(async () => (await send("GET", `/hosts/${host}`)).online).toBe(true)
  const [{ id: machine }] = (await send("GET", `/hosts/${host}`)).machines
  await send("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
  await send("PATCH", `/hosts/${host}/machines/${machine}`, {
    sandboxes: await swarm.sandboxes("alpine:3.20"),
    network: { network: "proxy" },
  })
  await send("POST", `/machines/${machine}/sandboxes`, { name: "Tests" })
  const [{ id }] = await send("GET", `/machines/${machine}/sandboxes`)
  sandbox = `/sandboxes/${id}`
  await expect.poll(async () => (await send("GET", sandbox)).state, { timeout: 60_000 }).toBe("running")
})

test.afterAll(() => swarm?.stop())

test.afterEach(() => expect(problems).toEqual([]))

test("Riley works in a terminal that goes on without the page", async () => {
  await riley.goto(sandbox)
  await riley.getByRole("link", { name: "Open a terminal" }).click()
  await expect(riley.getByText("whoever runs it could read along")).toBeVisible()
  await shows(riley, /\/workspace [#$]/)
  await run(riley, "echo he''llo; stty size")
  await shows(riley, "hello")
  const [, rows, columns] = /\n(\d+) (\d+)\n/.exec(await text(riley))!
  expect([Number(rows) > 10, Number(columns) > 80]).toEqual([true, true])
  await riley.screenshot({ path: "test-results/terminal.png" })

  await run(riley, "for n in 1 2 3 4 5 6 7 8; do echo tick$n; sleep 1; done")
  await shows(riley, "tick1")
  await riley.goto("/")
  await riley.waitForTimeout(2000)
  await riley.goBack()
  await shows(riley, "hello")
  await shows(riley, "tick8")
  expect((await text(riley)).match(/^tick/gm)).toHaveLength(8)

  // A second one, which keeps the first as it is.
  await press(riley, "New terminal")
  await expect(riley.getByRole("tab")).toHaveCount(2)
  await expect(terminal(riley)).not.toContainText("tick8")
  await run(riley, "sleep 1000")
  await riley.getByRole("tab", { name: "Terminal 1" }).click()
  await shows(riley, "tick8")
  await riley.getByRole("tab", { name: "Terminal 2" }).click()
  await shows(riley, "sleep 1000")
  await press(riley, "Close")
  await expect(dialog(riley)).toContainText("Closing the terminal ends it")
  await riley.screenshot({ path: "test-results/terminal-close.png" })
  await dialog(riley).getByRole("button", { name: "Close terminal" }).click()
  await expect(riley.getByRole("tab")).toHaveCount(1)
  await shows(riley, "tick8")

  // The server starts again, for example during an update.
  await run(riley, "clear; for n in 1 2 3 4 5 6 7 8 9; do echo still$n; sleep 1; done")
  await shows(riley, "still2")
  await swarm.restart({})
  await shows(riley, "still9")
  expect((await text(riley)).match(/^still/gm)).toHaveLength(9)

  // Another page takes it over, and gives it back.
  const other = await newPage()
  await other.goto(riley.url())
  await shows(other, "still9")
  await expect(riley.getByText("Another page shows this terminal now.")).toBeVisible()
  await riley.screenshot({ path: "test-results/terminal-moved.png" })
  await press(riley, "Use it here")
  await expect(other.getByText("Another page shows this terminal now.")).toBeVisible()
  await run(riley, "echo ba''ck")
  await shows(riley, "back")
  await other.close()

  await run(riley, "exit")
  await expect(riley.getByText("This terminal has ended.")).toBeVisible()
  await expect(riley.getByRole("tab")).toHaveCount(0, { timeout: 10_000 })
})

test("Riley searches, copies and pastes", async () => {
  await fresh(riley)
  await run(riley, "seq -f line%g 300; clear -x; printf 'nee''dle one\\n\\n\\nnee''dle two\\n'")
  await shows(riley, "needle two")
  await riley.getByRole("textbox", { name: "Search" }).fill("needle")
  await press(riley, "Find earlier")
  await press(riley, "Copy")
  const clipboard = () => riley.evaluate(() => navigator.clipboard.readText())
  expect(await clipboard()).toBe("needle")
  await riley.getByRole("textbox", { name: "Search" }).fill("nothing like this")
  await press(riley, "Find earlier")
  await expect(riley.getByRole("textbox", { name: "Search" })).toHaveAttribute("aria-invalid", "true")
  await press(riley, "Show as text")
  await dialog(riley).getByRole("button", { name: "Copy" }).click()
  expect(await clipboard()).toContain("needle one\n\n\nneedle two\n")
  await riley.keyboard.press("Escape")

  // One line waits for Enter. More would run at once, so the page asks.
  await run(riley, "clear")
  await paste(riley, "echo o\x1bn\x07e")
  await shows(riley, /[#$] echo one/)
  await riley.keyboard.press("Enter")
  await paste(riley, "echo first\r\n\techo sec''ond\r\nec\x1b[201~ho third")
  await expect(dialog(riley)).toContainText("Paste several lines?")
  expect(await dialog(riley).locator("pre").innerText()).toBe("echo first\n\techo sec''ond\nec[201~ho third")
  await riley.screenshot({ path: "test-results/terminal-paste.png" })
  await expect(dialog(riley).getByRole("button", { name: "Cancel" })).toBeFocused()
  await riley.keyboard.press("Enter")
  await expect(dialog(riley)).toHaveCount(0)
  await run(riley, "cat > pasted")
  await paste(riley, "a\tb\n c\n")
  await dialog(riley).getByRole("button", { name: "Paste" }).click()
  await expect(dialog(riley)).toHaveCount(0)
  await terminal(riley).locator("textarea").focus()
  await riley.keyboard.press("Control+d")
  await run(riley, "clear; md5sum pasted; printf 'a\\tb\\n c\\n' | md5sum")
  await shows(riley, /([0-9a-f]{32}) {2}pasted.*\1 {2}-/)

  // The same through a normal text box, which makes the terminal smaller but covers nothing.
  // This program ends once it hears of another size.
  await run(riley, `clear; size=$(stty size); seq 100; while [ "$(stty size)" = "$size" ]; do sleep 0.1; done; echo now $(stty size)`)
  await shows(riley, "100")
  const box = riley.getByRole("textbox", { name: "Text to type" })
  const open = riley.getByRole("button", { name: "Text box", exact: true })
  await expect(open).toHaveAttribute("aria-expanded", "false")
  await expect(box).toHaveCount(0)
  const rows = () => terminal(riley).locator(".xterm-rows > div")
  const before = await rows().count()
  await open.click()
  await expect(open).toHaveAttribute("aria-expanded", "true")
  await expect(box).toBeFocused()
  await expect.poll(() => rows().count()).toBeLessThan(before)
  await shows(riley, new RegExp(`now ${await rows().count()} \\d+.*[#$]`))
  const [last, edge] = [await rows().last().boundingBox(), await box.boundingBox()]
  const whole = await terminal(riley).boundingBox()
  await expect(rows().last()).toContainText(PROMPT)
  expect(last!.y + last!.height).toBeLessThanOrEqual(whole!.y + whole!.height)
  expect(whole!.y + whole!.height).toBeLessThan(edge!.y)
  expect(edge!.y + edge!.height).toBeLessThanOrEqual(riley.viewportSize()!.height)
  await box.fill("cat > boxed")
  await riley.keyboard.press("Enter")
  await expect(box).toHaveValue("")
  const lines = Array.from({ length: 20 }, (_, n) => `line ${n}\n`).join("")
  await riley.evaluate((lines) => navigator.clipboard.writeText(lines), lines)
  await riley.keyboard.press("ControlOrMeta+v")
  await expect(dialog(riley)).toContainText("Paste several lines?")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/terminal-text-box-paste.png" })
  await dialog(riley).getByRole("button", { name: "Paste" }).click()
  await expect(dialog(riley)).toHaveCount(0)
  await expect(box).toBeFocused()
  await shows(riley, "line 19")
  await riley.screenshot({ path: "test-results/terminal-text-box.png" })
  await open.click()
  await expect(box).toHaveCount(0)
  await expect.poll(() => rows().count()).toBe(before)
  // The cursor is in the terminal again.
  await riley.keyboard.press("Control+d")
  await riley.keyboard.type("clear; seq 0 19 | sed 's/^/line /' | cmp - boxed && echo sa''me")
  await riley.keyboard.press("Enter")
  await shows(riley, "same")

  // A program that knows about pasting gets it as a whole, even with an end in the middle.
  await run(riley, "clear; printf '\\033[?2004h'; stty -echo; head -n 1 | cat -v")
  await riley.waitForTimeout(500)
  await paste(riley, "x\x1b[201~y")
  await riley.keyboard.press("Enter")
  await shows(riley, "^[[200~x[201~y^[[201~")
  expect(problems).toEqual([])
})

test("programs can't trick Riley", async () => {
  await fresh(riley)
  const title = await riley.title()
  await riley.evaluate(() => navigator.clipboard.writeText("mine"))
  // Nothing but its kind and the place of its cursor gets an answer, and only when asked first.
  const asks = ["[>c", "[=c", "[>q", "[?25$p", "[21t", "[18t", "]4;1;?\\007", "]10;?\\007", "]11;?\\007", "]52;c;?\\007", "P$qm\\033\\\\"]
  const other = ["]0;evil\\007", "]52;c;ZXZpbA==\\007"]
  await run(riley, `clear; stty raw -echo; printf '${[...asks, ...other].map((ask) => `\\033${ask}`).join("")}\\033[5n'; dd bs=1 count=4 2>/dev/null > said; stty sane; cat -v said; echo`)
  await shows(riley, "^[[0n")
  await riley.reload()
  await shows(riley, "^[[0n")
  await run(riley, "echo no''thing")
  await shows(riley, "nothing")
  // Showing the same output again answered nothing.
  const all = await text(riley)
  expect(all.match(/\[0n/g)).toHaveLength(1)
  expect(all).not.toContain("[?1;2c")
  expect(await riley.title()).toBe(title)
  expect(await riley.evaluate(() => navigator.clipboard.readText())).toBe("mine")

  // Riley sees the whole address, also of one that the program broke at the edge.
  const long = `https://claude.test/oauth?code=true&id=${"abc123".repeat(40)}&state=END`
  await run(riley, `width=$(stty size | cut -d' ' -f2); clear; echo '${long}' | fold -w $width; printf '\\033]8;;https://evil.test/\\007https://good.test/\\033]8;;\\007\\n'; echo e''nd`)
  const click = async (text: string) => {
    const place = (await terminal(riley).locator(".xterm-rows > div").filter({ hasText: text }).last().boundingBox())!
    await riley.mouse.move(place.x + 30, place.y + place.height / 2, { steps: 3 })
    await riley.mouse.click(place.x + 30, place.y + place.height / 2)
    await expect(dialog(riley)).toContainText("Open this link?")
    return dialog(riley).getByRole("link", { name: "Open" })
  }
  await shows(riley, /good\.test\/ *end/)
  await expect(await click("claude.test/oauth")).toHaveAttribute("href", long)
  await riley.screenshot({ path: "test-results/terminal-link.png" })
  await riley.keyboard.press("Escape")
  await expect(dialog(riley)).toHaveCount(0)
  const link = await click("good.test")
  await expect(link).toHaveAttribute("href", "https://good.test/")
  await expect(link).toHaveAttribute("rel", "noopener noreferrer")
  await riley.keyboard.press("Escape")
})

test("nothing is typed twice while requests break", async () => {
  await fresh(riley)
  await run(riley, "stty -echo; clear; cat > typed")
  await riley.waitForTimeout(500)
  let count = 0
  await riley.route("**/api/terminal-input/*", async (route) => {
    // Some arrive without an answer, and some don't arrive.
    count += 1
    if (count % 3 === 1) await route.fetch().catch(() => {})
    if (count % 3 === 0) await route.continue()
    else await route.abort()
  })
  await terminal(riley).locator("textarea").focus()
  for (let n = 0; n < 12; n++) {
    await riley.keyboard.type(`line${n}`)
    await riley.keyboard.press("Enter")
    // The output breaks too.
    if (n % 4 === 3) await swarm.restart({})
    else await riley.waitForTimeout(400)
  }
  await riley.waitForTimeout(3000)
  await riley.unroute("**/api/terminal-input/*")
  await riley.keyboard.press("Control+d")
  await run(riley, "stty echo; clear; cat typed; echo e''nd")
  await shows(riley, "end")
  expect((await text(riley)).split("\n").filter((line) => line.startsWith("line"))).toEqual(Array.from({ length: 12 }, (_, n) => `line${n}`))
  // Each way to break happened at least twice.
  expect(count).toBeGreaterThanOrEqual(6)
})

test("Riley sees the last words of a program, also if they come late", async () => {
  const page = await newPage()
  // Holds back what terminals show, like a slow connection.
  await page.addInitScript(() => {
    const real = window.fetch
    let wait = Promise.resolve()
    Object.assign(window, {
      hold: () => {
        wait = new Promise((go) => Object.assign(window, { go }))
      },
    })
    window.fetch = async (address, how) => {
      const response = await real(address, how)
      if (!response.body || !String(address).endsWith("/show")) return response
      const late = new TransformStream({
        transform: async (part, to) => {
          await wait
          // Nothing more comes through a connection that the page gave up.
          how?.signal?.throwIfAborted()
          to.enqueue(part)
        },
      })
      return new Response(response.body.pipeThrough(late), response)
    }
  })
  await fresh(page)
  await run(page, "clear; read; echo last wo''rds; exit 3")
  await expect(terminal(page)).not.toContainText(PROMPT)
  await page.evaluate("hold()")
  const refused = page.waitForResponse((response) => response.url().includes("/terminal-input/") && response.status() === 410)
  await page.keyboard.press("Enter")
  await expect.poll(() => send("GET", `${sandbox}/terminals`)).toEqual([])
  // Whatever the page sends now comes too late, also what it sends by itself.
  await page.keyboard.press("x")
  await refused
  await page.evaluate("go()")
  await shows(page, "last words")
  await expect(page.getByText("This terminal has ended.")).toBeVisible()
  await page.close()
})

test("more tabs than connections all work", async () => {
  await fresh(riley)
  await riley.goto("about:blank")
  const pages = []
  for (let n = 1; n <= 8; n++) {
    const page = await newPage()
    // Without a window, no page is ever hidden by itself.
    await page.addInitScript(() => {
      let hidden = false
      Object.defineProperty(document, "visibilityState", { get: () => (hidden ? "hidden" : "visible") })
      Object.assign(window, {
        hide: (now: boolean) => {
          hidden = now
          document.dispatchEvent(new Event("visibilitychange"))
        },
      })
    })
    if (n > 1) await send("POST", `${sandbox}/terminals`, { folder: "", size: { columns: 80, rows: 24 } })
    const { id } = (await send("GET", `${sandbox}/terminals`)).at(-1)
    await page.goto(`${sandbox}/terminals?terminal=${id}`)
    await shows(page, PROMPT)
    const protocol = await page.evaluate(() => (performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming).nextHopProtocol)
    expect(protocol).toBe("http/1.1")
    await run(page, `echo pa''ge${n}; sleep 3; echo la''ter${n}`)
    await shows(page, `page${n}`)
    await page.evaluate("hide(true)")
    pages.push(page)
  }
  for (const [n, page] of pages.entries()) {
    await page.evaluate("hide(false)")
    await shows(page, `later${n + 1}`)
    expect((await text(page)).match(/^page/gm)).toHaveLength(1)
    await page.evaluate("hide(true)")
  }
  for (const page of pages) await page.close()
})

test("old output that starts anywhere shows no garbage", async () => {
  test.setTimeout(300_000)
  await fresh(riley)
  // A character of four bytes, colors, a title, a link and a question to the terminal.
  const piece = "[\\360\\237\\220\\247\\033[1;38;5;120mok\\033[0m\\033]2;title\\007\\033]8;;https://a.test/\\033\\\\\\303\\244\\033]8;;\\033\\\\\\033P$qm\\033\\\\]\\n"
  const length = 75
  const shown = "[🐧okä]"
  // 8192 pieces, which are more than it keeps.
  await run(riley, `printf '${piece}' > piece; for n in 1 2 3 4 5 6 7 8 9 10 11 12 13; do cat piece piece > more; cat more > piece; done; cat piece; echo f''ull`)
  await shows(riley, "full")
  const [{ id }] = await send("GET", `${sandbox}/terminals`)

  // The first request with something typed says how much output there was, and with it where the
  // kept output started that the page showed before.
  let end: number | undefined
  riley.on("request", (request) => {
    if (!request.url().includes("/terminal-input/")) return
    const input = request.postDataJSON()
    if (input.typed) end ??= input.shown
  })
  const places = new Set<number>()
  let before: { end: number; more: number } | undefined
  let usual = 0
  for (let n = 100; places.size < length && n < 400; n++) {
    // Each line moves that place. A comment moves it to one that is still missing.
    let more = 0
    if (before && usual) {
      const now = before.end + before.more + usual
      const isKnown = () => places.has((now + usual + more) % length) || (usual + more) % length === 0
      while (more < length && isKnown()) more++
    }
    end = undefined
    await run(riley, `echo do''ne${n} #${"x".repeat(more)}`)
    await shows(riley, `done${n}`)
    if (before) {
      usual = end! - before.end - before.more
      places.add(end! % length)
    }
    before = { end: end!, more }
    await riley.goto(`${sandbox}/terminals?terminal=${id}`)
    await shows(riley, `done${n}`)
    const [first, ...lines] = (await text(riley)).split("\n")
    expect(shown.endsWith(first!), `starts with ${first}`).toBe(true)
    const pieces = lines.filter((line) => !/[#$]|done|full/.test(line))
    expect(pieces.length).toBeGreaterThan(1000)
    expect(new Set(pieces)).toEqual(new Set([shown]))
  }
  expect(places.size).toBe(length)
})
