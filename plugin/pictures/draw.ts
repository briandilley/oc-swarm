// Draws the pictures in `docs/pictures` from what `take.ts` recorded: `node plugin/pictures/draw.ts`, with names to
// draw only those. Every character and color comes from the recording. Only the frame around it is ours.

import xterm, { type IBufferCell, type Terminal } from "@xterm/headless"
import { execFileSync } from "node:child_process"
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises"
import { createRequire } from "node:module"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { COLUMNS, RECORDINGS, type Recording, ROWS } from "./recording.ts"

type Browser = { newPage(): Promise<Page>; close(): Promise<void> }
type Page = { setContent(html: string): Promise<void>; evaluate<T, R>(run: (input: T) => R | Promise<R>, input: T): Promise<R> }
const { chromium } = createRequire(new URL("../../web/package.json", import.meta.url))("@playwright/test") as {
  chromium: { launch(): Promise<Browser> }
}

const PICTURES = new URL("../../docs/pictures/", import.meta.url).pathname
const FILM = "opencode-flow"
/** Neither moves nor waits longer than this in the film, in milliseconds. */
const LONGEST_REST = 1_400
/** How often the film changes at most. */
const STEP = 80
const LAST = 3_500

/** The colors of a terminal that programs ask for by number. */
const NAMED = ["#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#a9b1d6", "#414868", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#c0caf5"]
const [TEXT, GROUND] = ["#eeeeee", "#0a0a0a"]

type Cell = { text: string; width: number; color: string; ground: string; bold: boolean; italic: boolean; dim: boolean; underline: boolean }
type Drawing = { rows: Cell[][]; cursor?: { x: number; y: number } }

function colorOf(cell: IBufferCell, which: "Fg" | "Bg", usual: string) {
  if (cell[`is${which}Default`]()) return usual
  const value = cell[`get${which}Color`]()
  if (cell[`is${which}RGB`]()) return `#${value.toString(16).padStart(6, "0")}`
  if (value < 16) return NAMED[value]!
  const parts = value < 232 ? [36, 6, 1].map((by) => Math.floor((value - 16) / by) % 6).map((one) => (one ? 55 + one * 40 : 0)) : Array(3).fill(8 + (value - 232) * 10)
  return `#${parts.map((one) => one.toString(16).padStart(2, "0")).join("")}`
}

function read(screen: Terminal): Drawing {
  const { active } = screen.buffer
  const rows = Array.from({ length: ROWS }, (_, y) => {
    const line = active.getLine(active.viewportY + y)!
    return Array.from({ length: COLUMNS }, (_, x): Cell => {
      const cell = line.getCell(x)!
      const [color, ground] = [colorOf(cell, "Fg", TEXT), colorOf(cell, "Bg", GROUND)]
      const turned = Boolean(cell.isInverse())
      return {
        text: cell.isInvisible() ? "" : cell.getChars(),
        width: cell.getWidth(),
        color: turned ? ground : color,
        ground: turned ? color : ground,
        bold: Boolean(cell.isBold()),
        italic: Boolean(cell.isItalic()),
        dim: Boolean(cell.isDim()),
        underline: Boolean(cell.isUnderline()),
      }
    })
  })
  const hidden = (screen as unknown as { _core: { coreService: { isCursorHidden: boolean } } })._core.coreService.isCursorHidden
  return { rows, ...(!hidden && { cursor: { x: active.cursorX, y: active.cursorY } }) }
}

/** Runs in the browser. Lines and blocks are drawn as shapes, as terminals do it, so that they join without gaps. */
function draw({ drawing: { rows, cursor }, scale }: { drawing: Drawing; scale: number }) {
  const [WIDTH, HEIGHT, SIZE, MARGIN, BAR, ROUND] = [8.5, 18, 14, 14, 34, 11]
  const [wide, high] = [rows[0]!.length * WIDTH + 2 * MARGIN, rows.length * HEIGHT + BAR + MARGIN]
  const canvas = document.createElement("canvas")
  canvas.width = Math.round(wide * scale)
  canvas.height = Math.round(high * scale)
  const ink = canvas.getContext("2d")!
  ink.scale(scale, scale)
  // Next to the text, below the tabs.
  const ground = rows[1]![0]!.ground
  ink.beginPath()
  ink.roundRect(0, 0, wide, high, ROUND)
  ink.clip()
  ink.fillStyle = ground
  ink.fillRect(0, 0, wide, high)
  ink.fillStyle = "#3c3c3c"
  for (const at of [0, 1, 2]) {
    ink.beginPath()
    ink.arc(20 + at * 20, 17, 6, 0, 7)
    ink.fill()
  }
  // On whole pixels, or neighbours would have a thin line between them.
  const edge = (value: number) => Math.round(value * scale) / scale
  const fill = (x: number, y: number, w: number, h: number) => ink.fillRect(edge(x), edge(y), edge(x + w) - edge(x), edge(y + h) - edge(y))
  /** Blocks in eighths of a character: from the left and the top, and how wide and high. */
  const BLOCKS: Record<string, [number, number, number, number]> = {
    "█": [0, 0, 8, 8], "▀": [0, 0, 8, 4], "▄": [0, 4, 8, 4], "▌": [0, 0, 4, 8], "▐": [4, 0, 4, 8], "▁": [0, 7, 8, 1], "▔": [0, 0, 8, 1], "▏": [0, 0, 1, 8], "▕": [7, 0, 1, 8], "▎": [0, 0, 2, 8], "▍": [0, 0, 3, 8],
    "▂": [0, 6, 8, 2], "▃": [0, 5, 8, 3], "▅": [0, 3, 8, 5], "▆": [0, 2, 8, 6], "▇": [0, 1, 8, 7], "▖": [0, 4, 4, 4], "▗": [4, 4, 4, 4], "▘": [0, 0, 4, 4], "▝": [4, 0, 4, 4],
  }
  /** Lines that go from the middle to the left, right, top and bottom, and how thick. */
  const LINES: Record<string, [string, number]> = {
    "│": ["tb", 1], "─": ["lr", 1], "┃": ["tb", 2.5], "━": ["lr", 2.5], "╹": ["t", 2.5], "╻": ["b", 2.5], "╷": ["b", 1], "╵": ["t", 1], "┌": ["rb", 1], "┐": ["lb", 1], "└": ["rt", 1], "┘": ["lt", 1], "├": ["rtb", 1], "┤": ["ltb", 1], "┬": ["lrb", 1], "┴": ["lrt", 1], "┼": ["lrtb", 1], "╭": ["rb", 1], "╮": ["lb", 1], "╰": ["rt", 1], "╯": ["lt", 1],
  }
  /** Squares in the middle, and how wide. Fonts have them in all sizes. */
  const SQUARES: Record<string, number> = { "■": 6.5, "⬝": 2.5 }
  for (const [y, row] of rows.entries()) {
    const top = BAR + y * HEIGHT
    // Grounds first, because letters can be a little wider than their place.
    for (const [x, cell] of row.entries()) {
      if (cell.ground === ground) continue
      ink.fillStyle = cell.ground
      fill(MARGIN + x * WIDTH, top, WIDTH, HEIGHT)
    }
    for (const [x, cell] of row.entries()) {
      if (!cell.text.trim()) continue
      const left = MARGIN + x * WIDTH
      ink.globalAlpha = cell.dim ? 0.6 : 1
      ink.fillStyle = cell.color
      const [block, line, square] = [BLOCKS[cell.text], LINES[cell.text], SQUARES[cell.text]]
      if (block) fill(left + (block[0] * WIDTH) / 8, top + (block[1] * HEIGHT) / 8, (block[2] * WIDTH) / 8, (block[3] * HEIGHT) / 8)
      else if (square) fill(left + (WIDTH - square) / 2, top + (HEIGHT - square) / 2, square, square)
      else if (line) {
        const [to, thick] = line
        const [middle, center] = [left + WIDTH / 2 - thick / 2, top + HEIGHT / 2 - thick / 2]
        if (to.includes("t")) fill(middle, top, thick, HEIGHT / 2 + thick / 2)
        if (to.includes("b")) fill(middle, center, thick, HEIGHT / 2 + thick / 2)
        if (to.includes("l")) fill(left, center, WIDTH / 2 + thick / 2, thick)
        if (to.includes("r")) fill(middle, center, WIDTH / 2 + thick / 2, thick)
      } else {
        ink.font = `${cell.italic ? "italic " : ""}${cell.bold ? "bold " : ""}${SIZE}px "JetBrains Mono", Menlo, "DejaVu Sans Mono", "Liberation Mono", monospace`
        ink.textBaseline = "alphabetic"
        ink.fillText(cell.text, left, top + 13.5)
      }
      if (cell.underline) fill(left, top + HEIGHT - 2.5, WIDTH, 1)
      ink.globalAlpha = 1
    }
  }
  if (cursor) {
    const under = rows[cursor.y]?.[cursor.x]
    ink.fillStyle = "#eeeeee"
    fill(MARGIN + cursor.x * WIDTH, BAR + cursor.y * HEIGHT, WIDTH, HEIGHT)
    ink.fillStyle = ground
    if (under?.text.trim()) ink.fillText(under.text, MARGIN + cursor.x * WIDTH, BAR + cursor.y * HEIGHT + 13.5)
  }
  // Shows where the window ends, also on a page that is as dark.
  ink.strokeStyle = "rgb(128 128 128 / 45%)"
  ink.lineWidth = 2
  ink.beginPath()
  ink.roundRect(0, 0, wide, high, ROUND)
  ink.stroke()
  return canvas.toDataURL("image/png").split(",")[1]!
}

const asked = process.argv.slice(2)
const wanted = (name: string) => !asked.length || asked.includes(name)
const browser = await chromium.launch()
const page = await browser.newPage()
await page.setContent("")
const picture = async (screen: Terminal, scale: number) => Buffer.from(await page.evaluate(draw, { drawing: read(screen), scale }), "base64")
const load = async (name: string) => JSON.parse(await readFile(join(RECORDINGS, `${name}.json`), "utf8")) as Recording
const blank = () => new xterm.Terminal({ cols: COLUMNS, rows: ROWS, allowProposedApi: true })
const write = (screen: Terminal, data: string) => new Promise<void>((done) => screen.write(data, done))
const saved = async (name: string) => console.log(`${name}: ${Math.round((await stat(join(PICTURES, name))).size / 1024)} KB`)

async function stills(recording: string) {
  const { data, stills } = await load(recording)
  for (const [name, end] of Object.entries(stills)) {
    if (!wanted(name)) continue
    const screen = blank()
    await write(screen, data.slice(0, end).map(([, text]) => text).join(""))
    await writeFile(join(PICTURES, `${name}.png`), await picture(screen, 2))
    await saved(`${name}.png`)
  }
}

async function film() {
  const { data, stills } = await load("flow")
  const folder = await mkdtemp(join(tmpdir(), "swarm-film-"))
  try {
    const screen = blank()
    await write(screen, data.slice(0, stills.start).map(([, text]) => text).join(""))
    const frames: { file: string; lasts: number }[] = []
    let last = ""
    const shoot = async (lasts: number) => {
      const image = await picture(screen, 1)
      const now = image.toString("base64")
      if (now === last) return void (frames.at(-1)!.lasts += lasts)
      last = now
      const file = `${frames.length}.png`
      await writeFile(join(folder, file), image)
      frames.push({ file, lasts })
    }
    const rest = data.slice(stills.start, stills.end)
    let shown = rest[0]![0]
    for (const [index, [after, text]] of rest.entries()) {
      await write(screen, text)
      const next = rest[index + 1]?.[0]
      if (next !== undefined && next - shown < STEP) continue
      await shoot(next === undefined ? LAST : Math.min(next - after, LONGEST_REST))
      shown = next ?? after
    }
    const list = [...frames, { ...frames.at(-1)!, lasts: 0 }].map(({ file, lasts }) => `file '${file}'\nduration ${lasts / 1000}`)
    await writeFile(join(folder, "list"), list.join("\n"))
    const filter = "split[a][b];[a]palettegen=max_colors=64:stats_mode=full[p];[b][p]paletteuse=dither=none:diff_mode=rectangle"
    execFileSync("ffmpeg", ["-y", "-v", "error", "-f", "concat", "-i", join(folder, "list"), "-vf", filter, "-fps_mode", "vfr", join(PICTURES, `${FILM}.gif`)])
    console.log(`${frames.length} frames, ${Math.round(frames.reduce((sum, { lasts }) => sum + lasts, 0) / 1000)} s`)
    await saved(`${FILM}.gif`)
  } finally {
    await rm(folder, { recursive: true, force: true })
  }
}

try {
  await mkdir(PICTURES, { recursive: true })
  await stills("day")
  if (wanted(FILM)) await film()
  await stills("plan")
  await stills("usage")
  await stills("bot")
  await stills("repositories")
} finally {
  await browser.close()
}
