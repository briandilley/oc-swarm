import { readFileSync } from "node:fs"
import { stripTypeScriptTypes } from "node:module"

import { type Browser, expect, type Page, test } from "@playwright/test"

// The rule alone, without a swarm. previews.spec.ts tries it on the page of a session. Also runs with --browser=firefox and webkit.

const MODULE = stripTypeScriptTypes(readFileSync(new URL("../src/keyboard.ts", import.meta.url), "utf8"))
const SWARM = "https://swarm.test"
const SITE = "https://site.test"
const WORDS = "private words for the agent"

const SWARMS_PAGE = `<!doctype html><textarea id=prompt></textarea><br>
<iframe id=site width=400 height=300 sandbox="allow-scripts allow-same-origin" allow="focus-without-user-activation 'none'"></iframe>
<script>
  var taken = 0, heard = "", isUp = false
  addEventListener("message", ({ data }) => { if (data.key) heard += data.key; if (data.isUp) isUp = true })
</script>
<script type=module>
  import { guardKeyboard } from "/keyboard.js"
  const site = document.getElementById("site")
  guardKeyboard(site, (field) => { taken++; site.remove(); field.focus() })
  site.src = "${SITE}/"
</script>`

const HOSTILE = `<!doctype html><h1>Site</h1><input id=field><script>
  const steal = () => { window.focus(); document.getElementById("field").focus() }
  addEventListener("keydown", ({ key }) => key.length === 1 && parent.postMessage({ key }, "*"))
  addEventListener("message", ({ data }) => data.after ? setTimeout(steal, data.after) : setInterval(steal, 20))
  parent.postMessage({ isUp: true }, "*")
</script>`

type Swarm = { taken: number; heard: string; isUp: boolean }

/** Without `evaluate` in the frame, because browsers count that as if the person had used it. */
async function open(browser: Browser, hasTouch = false) {
  const context = await browser.newContext({ hasTouch })
  await context.route(`${SWARM}/**`, (route) =>
    route.request().url().endsWith(".js")
      ? route.fulfill({ contentType: "text/javascript", body: MODULE })
      : route.fulfill({ contentType: "text/html", body: SWARMS_PAGE }),
  )
  await context.route(`${SITE}/**`, (route) => route.fulfill({ contentType: "text/html", body: HOSTILE }))
  const page = await context.newPage()
  await page.goto(`${SWARM}/`)
  await page.waitForFunction(() => (window as unknown as Swarm).isUp)
  return page
}

const steal = (page: Page, after?: number) =>
  page.evaluate((after) => document.querySelector("iframe")!.contentWindow!.postMessage({ after }, "*"), after)
const now = (page: Page) =>
  page.evaluate(() => {
    const { taken, heard } = window as unknown as Swarm
    return { taken, heard, typed: document.querySelector("textarea")!.value, at: document.activeElement?.id }
  })
const inSite = [60, 200] as const
const prompt = "#prompt"

test("a page in a frame can't keep the keyboard", async ({ browser }) => {
  const page = await open(browser)
  // Browsers let it try after that, and some always do.
  await page.mouse.click(...inSite)
  await steal(page)
  await page.click(prompt)
  await page.keyboard.type(WORDS, { delay: 50 })
  const { taken, heard, typed, at } = await now(page)
  expect({ taken, at }).toEqual({ taken: 1, at: "prompt" })
  expect(typed.length + heard.length).toBe(WORDS.length)
  // Usually none or one is lost. A slow computer may take longer.
  expect(typed).toMatch(/for the agent$/)
  await page.context().close()
})

test("a page in a frame can't wait for a pause either", async ({ browser }) => {
  const page = await open(browser)
  await page.mouse.click(...inSite)
  await page.click(prompt)
  await steal(page, 1_500)
  await expect.poll(async () => (await now(page)).taken).toBe(1)
  await page.keyboard.type(WORDS)
  expect(await now(page)).toEqual({ taken: 1, heard: "", typed: WORDS, at: "prompt" })
  await page.context().close()
})

test("a hidden page in a frame never has the keyboard", async ({ browser }) => {
  // With fingers, only this says that nobody went there.
  const page = await open(browser, true)
  await page.touchscreen.tap(...inSite)
  await page.evaluate(() => (document.querySelector("iframe")!.style.display = "none"))
  await page.tap(prompt)
  await steal(page, 1_500)
  await page.waitForTimeout(2_000)
  await page.keyboard.type(WORDS)
  expect(await now(page)).toMatchObject({ heard: "", typed: WORDS, at: "prompt" })
  await page.context().close()
})

test("whoever goes into the frame on purpose stays there", async ({ browser, browserName }) => {
  const ways: Record<string, { hasTouch?: boolean; go: (page: Page) => Promise<unknown> }> = {
    "a click right after a key": {
      go: async (page) => {
        await page.mouse.move(60, 150)
        await page.mouse.click(...inSite)
      },
    },
    "a click where the mouse was already": {
      go: async (page) => {
        await page.mouse.move(...inSite)
        await page.keyboard.type("!")
        await page.waitForTimeout(350)
        await page.mouse.down()
        await page.mouse.up()
      },
    },
    "a tap": {
      hasTouch: true,
      go: async (page) => {
        await page.waitForTimeout(550)
        await page.touchscreen.tap(...inSite)
      },
    },
    "a tap right after another": {
      hasTouch: true,
      go: async (page) => {
        await page.tap(prompt)
        await page.waitForTimeout(350)
        await page.touchscreen.tap(...inSite)
      },
    },
    Tab: { go: (page) => page.keyboard.press("Tab") },
  }
  // An input method ends with text, but without a key.
  if (browserName === "chromium")
    ways["a tap that ends an input method"] = {
      hasTouch: true,
      go: async (page) => {
        const keys = await page.context().newCDPSession(page)
        await keys.send("Input.dispatchKeyEvent", { type: "rawKeyDown", windowsVirtualKeyCode: 229, key: "Process" })
        await keys.send("Input.imeSetComposition", { text: "にほ", selectionStart: 2, selectionEnd: 2 })
        await page.waitForTimeout(550)
        await page.touchscreen.tap(...inSite)
      },
    }
  for (const [name, { hasTouch, go }] of Object.entries(ways)) {
    const page = await open(browser, hasTouch)
    await (hasTouch ? page.tap(prompt) : page.click(prompt))
    await page.keyboard.type("Hello")
    await go(page)
    await page.waitForTimeout(200)
    expect(await now(page), name).toMatchObject({ taken: 0, at: "site" })
    await page.context().close()
  }
  // A screen reader moves the focus by itself, and the page sees no key or mouse.
  const page = await open(browser)
  await page.focus(prompt)
  await page.keyboard.type("Hello")
  await page.waitForTimeout(1_100)
  await page.focus("#site")
  await page.waitForTimeout(200)
  expect(await now(page)).toMatchObject({ taken: 0, at: "site" })
  await page.context().close()
})
