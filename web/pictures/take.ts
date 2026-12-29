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

import { type Browser, type BrowserContextOptions, chromium, type Page } from "@playwright/test"
import react from "@vitejs/plugin-react"
import { createServer } from "vite"

import { alex, entries, NOW, PLAN, riley, SESSION } from "./data.ts"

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
}

const PHONE = { width: 390, height: 844 }
/** Below the last thing on a page. */
const MARGIN = 32

const PICTURES: Record<string, Picture> = {
  machines: { as: riley, path: "/", shows: "Test VMs" },
  "new-session": {
    as: riley,
    path: "/sessions/new",
    shows: "Start a session",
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
  plan: { as: riley, path: `/plans/${PLAN}`, shows: "Approve and start" },
  "shared-models": { as: alex, path: "/shared-models", shows: "gpt-oss 120B" },
  hosts: { as: alex, path: "/hosts", shows: "Tower" },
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
  "phone-session": { as: riley, path: `/sessions/${SESSION}`, shows: "Allow for this session", phone: true },
  "phone-sessions": { as: riley, path: "/sessions", shows: "Fix the flaky readings test", phone: true },
}

const web = fileURLToPath(new URL("../", import.meta.url))
const folder = fileURLToPath(new URL("../../docs/pictures/", import.meta.url))
const problems = new Set<string>()
/** Who is signed in right now. */
let answers = riley

function answer(request: IncomingMessage, response: ServerResponse) {
  const path = new URL(request.url ?? "/", "http://localhost").pathname.replace(/^\/api/, "")
  if (path === `/sessions/${SESSION}/entries`) {
    response.setHeader("content-type", "application/x-ndjson")
    // Stays open, as in a session that goes on.
    return void response.write(entries.map((entry) => `${JSON.stringify(entry)}\n`).join(""))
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
  const { as, path, shows, first, width = 1200, height, phone } = PICTURES[name]!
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
  const taken = await page.screenshot({ animations: "disabled", caret: "hide" })
  const { width: w, height: h } = page.viewportSize()!
  await context.close()
  await frame(browser, taken, { width: w, height: h }, `${folder}${name}${colorScheme === "light" ? "-light" : ""}.png`, phone ? 24 : 12)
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
  plugins: [react(), { name: "sample-answers", configureServer: ({ middlewares }) => void middlewares.use("/api", answer) }],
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
