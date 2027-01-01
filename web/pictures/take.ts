// Takes the pictures of the web pages in `docs/pictures/`:
//
//   npm run pictures
//   npm run pictures -- session plan     only these
//   npm run pictures -- --light          light ones too, as `<name>-light.png`
//
// The pages are the real ones. What the server would answer comes from `data.ts`, and nothing here talks to any other
// computer. Run it again when a page changes. No test needs these pictures.

import { spawnSync } from "node:child_process"
import { mkdirSync, statSync } from "node:fs"
import type { IncomingMessage, ServerResponse } from "node:http"
import { fileURLToPath } from "node:url"

import { type Browser, type BrowserContextOptions, chromium, type Locator, type Page } from "@playwright/test"
import react from "@vitejs/plugin-react"
import { createServer } from "vite"

import * as bot from "./bot.ts"
import { alex, CHART, CHATGPT, entries, NOW, PLAN, riley, SESSION, signingIn, SITE, twoComputers } from "./data.ts"
import * as setup from "./setup.ts"
import { site } from "./site.ts"
import * as usage from "./usage.ts"

type Picture = {
  as: Record<string, unknown>
  path: string
  /** What has to be there first. */
  shows: string
  /** What someone did on the page before. */
  first?: (page: Page) => Promise<void>
  /** In CSS pixels. Without a height, it ends where the page does. */
  width?: number
  height?: number
  phone?: true
  /** Only this part of the page, and not the whole window. */
  only?: (page: Page) => Locator
  /** What stays around that part. */
  around?: number
}

const PHONE = { width: 390, height: 844 }
/** Below the last thing on a page. */
const MARGIN = 32

/** For pictures of one part, whose text then stays readable where a guide shows it. The part has to fit into it. */
const SMALL = { width: 1000, height: 1300 }
const dialog = (page: Page) => page.getByRole("dialog")
const section = (name: string) => (page: Page) => page.getByRole("region", { name, exact: true })
const press = (page: Page, name: string) => page.getByRole("button", { name, exact: true }).click()
const MACHINE = { ...SMALL, as: setup.alex, path: `/hosts/${setup.HOST}/machines/${setup.MACHINE}`, shows: "Who can use it" }
const HOST = { ...SMALL, as: setup.alex, path: `/hosts/${setup.HOST}`, shows: "Not joined yet", only: dialog }

const PICTURES: Record<string, Picture> = {
  machines: { as: riley, path: "/", shows: "Test VMs" },
  "new-session": {
    as: riley,
    path: "/sessions/new",
    shows: "Connect GitHub to see your repositories",
    first: async (page) => {
      await page.getByLabel("Prompt").fill("Add a page that compares two greenhouses.")
      await page.getByRole("combobox", { name: "AI connection" }).click()
      await page.getByRole("option", { name: "Shared local models" }).waitFor()
    },
  },
  session: { as: riley, path: `/sessions/${SESSION}`, shows: "Allow for this session" },
  changes: {
    as: riley,
    path: `/sessions/${SESSION}`,
    shows: "Allow for this session",
    height: 640,
    first: async (page) => {
      await page.getByRole("button", { name: "Show changes" }).click()
      const files = page.getByRole("dialog").getByRole("button", { expanded: false })
      await page.getByRole("dialog").getByText("src/readings.ts").waitFor()
      while (await files.count()) await files.first().click()
    },
  },
  "session-preview": {
    as: riley,
    path: `/sessions/${CHART}`,
    shows: "runs on port 5173",
    width: 1400,
    height: 760,
    first: async (page) => {
      await press(page, "Show preview")
      await press(page, "Open preview")
      await page.frameLocator("iframe").getByText("The last 24 hours").waitFor()
    },
  },
  plan: { as: riley, path: `/plans/${PLAN}`, shows: "Approve and start" },
  "shared-models": { as: alex, path: "/shared-models", shows: "gpt-oss 120B" },
  hosts: {
    as: alex,
    path: "/hosts",
    shows: "Tower",
    height: 820,
    first: async (page) => {
      await press(page, "People on Linux tower")
      await page.getByRole("link", { name: "riley" }).waitFor()
    },
  },
  "opencode-versions": {
    as: alex,
    path: "/hosts/opencode",
    shows: "Has the version that you tried.",
    first: async (page) => {
      await page.getByRole("combobox", { name: "Where to use it" }).click()
      await page.getByRole("option", { name: "Tower" }).click()
      await page.getByRole("combobox", { name: "Where to use it" }).blur()
    },
  },
  // Down to the example.
  "agent-text": { as: alex, path: "/hosts/agent-text", shows: "a Debian 13 container" },
  // Down to the bars. The tables below them are long.
  usage: { as: { ...alex, ...usage.answers }, path: "/usage", shows: "What stands out", height: 752 },
  "usage-people": { as: { ...alex, ...usage.answers }, path: "/people/usage", shows: "riley" },
  // Down to who may talk to it.
  bot: { as: bot.answers, path: `/bots/${bot.BOT}`, shows: "Merge too", height: 836 },
  "bot-discord": {
    ...SMALL,
    as: bot.answers,
    path: `/bots/${bot.IN_DISCORD}`,
    shows: "Add role",
    only: section("Who may talk to it"),
  },
  "phone-session": { as: riley, path: `/sessions/${SESSION}`, shows: "Allow for this session", phone: true },
  "phone-sessions": { as: riley, path: "/sessions", shows: "Fix the flaky readings test", phone: true },

  "chatgpt-sign-in": {
    ...SMALL,
    as: signingIn,
    path: `/ai/chatgpt/${CHATGPT}`,
    shows: "Before you go to OpenAI",
    only: (page) => page.locator("main > div"),
    around: 24,
  },

  "ai-computers": { ...SMALL, as: twoComputers, path: "/ai", shows: "Your Claude plans", only: section("Your Claude plans") },

  // The steps of setting up a swarm.
  "setup-first-account": {
    ...SMALL,
    as: setup.nobody,
    path: `/setup/${setup.LINK}`,
    shows: "Set up this server",
    first: async (page) => {
      await page.getByLabel("Username").fill("alex")
      for (const name of ["Password", "Repeat password"]) await page.getByLabel(name, { exact: true }).fill("an example password")
    },
    only: (page) => page.locator("main > div"),
  },
  "setup-add-host": {
    ...SMALL,
    as: setup.alex,
    path: "/hosts",
    shows: "No hosts yet",
    first: async (page) => {
      await press(page, "Add host")
      await dialog(page).getByLabel("Name").fill("Linux tower")
    },
    only: dialog,
  },
  "setup-host-code": { ...HOST, first: (page) => press(page, "Create a code") },
  "setup-machine": { ...MACHINE, only: section("Settings") },
  "setup-machine-sandboxes": {
    ...MACHINE,
    first: (page) => press(page, "Set up sandboxes"),
    only: dialog,
  },
  "setup-machine-network": {
    ...MACHINE,
    first: async (page) => {
      await press(page, "Choose network")
      await dialog(page).getByLabel("Through the proxy").check()
    },
    only: dialog,
  },
  "setup-machine-access": {
    ...MACHINE,
    first: async (page) => {
      await page.getByRole("combobox", { name: "Person or group" }).click()
      await page.getByRole("option", { name: "riley" }).click()
    },
    only: section("Who can use it"),
  },
  "setup-model-server": {
    ...SMALL,
    as: setup.alex,
    path: "/shared-models",
    shows: "No model servers yet.",
    first: async (page) => {
      await press(page, "Add model server")
      await dialog(page).getByLabel("Name").fill("Ollama in the office")
      await dialog(page).getByLabel("Address").fill("http://192.168.1.30:11434")
    },
    only: dialog,
  },
  "setup-model-access": {
    ...SMALL,
    as: setup.alex,
    path: `/shared-models/${setup.MODEL_SERVER}/models/${setup.MODEL}`,
    shows: "Who can use it",
    first: async (page) => {
      await page.getByRole("combobox", { name: "Person or group" }).click()
      await page.getByRole("option", { name: "Greenhouse team" }).click()
    },
    only: section("Who can use it"),
  },
  "setup-person": {
    ...SMALL,
    as: setup.alex,
    path: `/people/${setup.RILEY}`,
    shows: "They need a link",
    first: (page) => press(page, "Create a link"),
    only: dialog,
  },
  "setup-approve-opencode": {
    ...SMALL,
    as: setup.riley,
    path: "/device",
    shows: "Enter the code",
    first: (page) => page.getByLabel("Code", { exact: true }).fill(setup.DEVICE_CODE),
    only: (page) => page.locator("main > div"),
    around: 24,
  },
  "setup-phone": {
    ...SMALL,
    as: setup.riley,
    path: "/phones/add",
    shows: "1. Have the phone trust the swarm",
    only: (page) => page.locator("main > div"),
    around: 24,
  },
}

const web = fileURLToPath(new URL("../", import.meta.url))
const folder = fileURLToPath(new URL("../../docs/pictures/", import.meta.url))
const problems = new Set<string>()
/** Who is signed in right now. */
let answers: Record<string, unknown> = riley

function answer(request: IncomingMessage, response: ServerResponse) {
  const path = new URL(request.url ?? "/", "http://localhost").pathname.replace(/^\/api/, "")
  const [, open] = /^\/sessions\/([^/]+)\/entries$/.exec(path) ?? []
  if (open && entries[open]) {
    response.setHeader("content-type", "application/x-ndjson")
    // Stays open, as in a session that goes on.
    return void response.write(entries[open].map((entry) => `${JSON.stringify(entry)}\n`).join(""))
  }
  const asked = `${request.method} ${path}`
  if (!Object.hasOwn(answers, asked)) {
    problems.add(`data.ts has no answer to ${asked}`)
    response.statusCode = 404
  }
  response.setHeader("content-type", "application/json")
  response.end(JSON.stringify(answers[asked] ?? { error: "Nothing here." }))
}

async function take(browser: Browser, url: string, name: string, colorScheme: "light" | "dark") {
  const { as, path, shows, first, width = 1200, height, phone, only, around = 0 } = PICTURES[name]!
  answers = as
  const size = phone ? PHONE : { width, height: height ?? 750 }
  const options: BrowserContextOptions = { viewport: size, deviceScaleFactor: 2, colorScheme, locale: "en-US", timezoneId: "UTC", reducedMotion: "reduce" }
  const context = await browser.newContext(phone ? { ...options, isMobile: true, hasTouch: true } : options)
  // Whatever a page may ever load from elsewhere, it doesn't get it here.
  await context.route(
    (asked) => asked.origin !== url,
    (route) => {
      problems.add(`${name} asked for ${route.request().url()}`)
      return route.abort()
    },
  )
  const page = await context.newPage()
  page.on("pageerror", (error) => problems.add(`${name}: ${error.message}`))
  await page.clock.setFixedTime(NOW)
  await page.goto(url + path)
  await page.getByText(shows).first().waitFor()
  if (!phone && !height) {
    // The window grows or shrinks to what is there.
    const end = await page.evaluate(() => document.querySelector("main > *:last-child")!.getBoundingClientRect().bottom + window.scrollY)
    await page.setViewportSize({ width, height: Math.ceil(end) + MARGIN })
  }
  await first?.(page)
  // Nothing looks as if someone was just about to press it.
  await page.mouse.move(0, 0)
  await page.waitForTimeout(400)
  const clip = only ? await cut(page, only(page), around) : { x: 0, y: 0, ...page.viewportSize()! }
  const taken = await page.screenshot({ animations: "disabled", caret: "hide", clip })
  await context.close()
  // A part that goes up to its own edge has the corners of a dialog or a section.
  const radius = phone ? 24 : only && !around ? 8 : 12
  await frame(browser, taken, { width: clip.width, height: clip.height }, `${folder}${name}${colorScheme === "light" ? "-light" : ""}.png`, radius)
}

/** Where a part of the page is, in whole pixels and without anything from behind it. */
async function cut(page: Page, part: Locator, around: number) {
  // Fields that someone filled in don't look different from the others.
  await page.evaluate(() => document.activeElement instanceof HTMLElement && document.activeElement.blur())
  await page.waitForTimeout(200)
  await part.scrollIntoViewIfNeeded()
  const box = await part.boundingBox()
  if (!box) throw new Error("The part for the picture isn't on the page.")
  const [x, y] = [Math.ceil(box.x) - around, Math.ceil(box.y) - around]
  const [width, height] = [Math.floor(box.x + box.width) + around - x, Math.floor(box.y + box.height) + around - y]
  const window = page.viewportSize()!
  if (x < 0 || y < 0 || x + width > window.width || y + height > window.height) throw new Error("The part doesn't fit into the window.")
  return { x, y, width, height }
}

/** Rounds the corners and adds a thin line, because a dark picture may be on a white page. */
async function frame(browser: Browser, picture: Buffer, viewport: { width: number; height: number }, file: string, radius: number) {
  const context = await browser.newContext({ viewport, deviceScaleFactor: 2 })
  const page = await context.newPage()
  const shape = `position:fixed;inset:0;border-radius:${radius}px`
  await page.setContent(
    `<img style="${shape};width:100%;height:100%" src="data:image/png;base64,${picture.toString("base64")}">` +
      `<div style="${shape};box-shadow:inset 0 0 0 1px rgb(128 128 128 / 45%)"></div>`,
  )
  await page.screenshot({ path: file, omitBackground: true })
  await context.close()
  // A third of the size, and looks the same. Without ImageMagick, the files only stay larger. Its `PNG8:` or a color
  // type would make the corners jagged or black.
  spawnSync("magick", [file, "-strip", "-dither", "None", "-colors", "256", "-define", "png:compression-level=9", file])
}

const asked = process.argv.slice(2)
const names = asked.filter((one) => one !== "--light")
const unknown = names.filter((name) => !Object.hasOwn(PICTURES, name))
if (unknown.length) throw new Error(`There is no picture ${unknown.join(", ")}. There are: ${Object.keys(PICTURES).join(", ")}`)

mkdirSync(folder, { recursive: true })
// Without the usual settings, which lead to a real server.
const vite = await createServer({
  root: web,
  configFile: false,
  logLevel: "warn",
  server: { host: "127.0.0.1", port: 0, hmr: false, forwardConsole: false, fs: { allow: [".", "../plugin/src"] } },
  plugins: [react(), { name: "sample-answers", configureServer: ({ middlewares }) => void middlewares.use("/api", answer).use(SITE, (_, response) => void response.setHeader("content-type", "text/html").end(site)) }],
})
await vite.listen()
const address = vite.httpServer?.address()
if (!address || typeof address === "string") throw new Error("Vite has no port.")
const browser = await chromium.launch()
try {
  for (const name of names.length ? names : Object.keys(PICTURES))
    for (const color of asked.includes("--light") ? (["dark", "light"] as const) : (["dark"] as const)) {
      await take(browser, `http://127.0.0.1:${address.port}`, name, color)
      if (color === "dark") console.log(`${name}.png: ${Math.round(statSync(`${folder}${name}.png`).size / 1024)} KB`)
    }
} finally {
  await browser.close()
  await vite.close()
}
if (problems.size) throw new Error([...problems].join("\n"))
