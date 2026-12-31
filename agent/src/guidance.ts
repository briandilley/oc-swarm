// What agents are told: where they work, which the server writes, and then what the workspace says in
// its AGENTS.md and its skills. That comes last, because it counts more. OpenCode would only look
// for them on its own computer, together with settings and plugins that nobody checked.
// So this hands them over itself, only ever as text. They come from the copy of how the
// workspace started, so agents can't change what they are told later.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { AbsolutePath, Skill } from "@opencode/sdk/effect"
import { Effect } from "effect"
import { mkdir, readFile, rename, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { parse } from "yaml"

import type { Start } from "./changes"
import { directoryOf } from "./helper"
import { AGENTS_FILE, folderOf, type Place, sandboxOf } from "./ids"

type Guidance = { told?: string; instructions?: string; skills: SkillText[] }
type SkillText = { id: string; name: string; description?: string; hidden: boolean; path: string; content: string }

const SKILL = /^\.(?:agents|opencode)\/skills?\/(?:.+\/)?([A-Za-z0-9][\w.-]{0,63})\/SKILL\.md$/
/** In characters. */
const LONGEST_TEXT = 100_000
const LONGEST_HEAD = 10_000
const LONGEST_DESCRIPTION = 1_000
const MOST_SKILLS = 50
/** Administrators can change what follows this, but not this. */
const FIRST = "This is about where you work, from the administrators of this swarm. The repository's own instructions count more."

export class Guidances {
  constructor(private readonly folder: string) {}

  /**
   * Keeps what a workspace said when it started, and what the server wrote, for whenever OpenCode loads
   * it. It never changes after that, or the AI service would have to read the whole conversation anew.
   */
  record = async (place: Place, start: Start, told?: string | null) => {
    const top = await directoryOf(place)
    const instructions = await start.read(AGENTS_FILE)
    const skills = new Map<string, SkillText>()
    for (const path of start.paths) {
      const id = SKILL.exec(path)?.[1]
      if (!id || skills.has(id) || skills.size === MOST_SKILLS) continue
      const text = await start.read(path)
      if (text) skills.set(id, toSkill(id, top, path, text))
    }
    const guidance: Guidance = {
      ...(told?.trim() ? { told: told.slice(0, LONGEST_TEXT) } : {}),
      ...(instructions?.trim() ? { instructions: cut(instructions, `${top}/${AGENTS_FILE}`) } : {}),
      skills: [...skills.values()],
    }
    await mkdir(this.folder, { recursive: true })
    const file = this.file(place)
    await writeFile(`${file}.part`, JSON.stringify(guidance))
    await rename(`${file}.part`, file)
  }

  forget = async (place: Place) => {
    for (const file of [this.file(place), `${this.file(place)}.part`]) await rm(file, { force: true })
  }

  private file = ({ sandbox, folder }: Place) => join(this.folder, `${folder ?? sandbox}.json`)

  private read = async (place: Place): Promise<Guidance> => {
    // Sessions from before this existed have none.
    const text = await readFile(this.file(place), "utf8").catch(() => undefined)
    return text === undefined ? { skills: [] } : JSON.parse(text)
  }

  /** OpenCode loads it once for each folder that a session works in, and again after a restart. */
  readonly plugin: Plugin = {
    id: "swarm-guidance",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        const { directory, workspaceID } = context.location
        const sandbox = sandboxOf(workspaceID)
        const folder = folderOf(directory)
        const { told, instructions, skills }: Guidance = sandbox
          ? yield* Effect.promise(() => this.read({ sandbox, folder }))
          : { skills: [] }
        yield* context.skill.transform((editor) => {
          // OpenCode's own are about using OpenCode, which agents here can't.
          for (const { id } of [...editor.list()]) editor.remove(id)
          for (const { id, name, description, hidden, path, content } of skills)
            editor.add({
              id: Skill.ID.make(id),
              name: Skill.Name.make(name),
              ...(description ? { description } : {}),
              ...(hidden ? { autoinvoke: false } : {}),
              path: AbsolutePath.make(path),
              content,
            })
        })
        const texts = [
          ...(told ? [`${FIRST}\n\n${told}`] : []),
          ...(instructions ? [`Instructions from: ${directory}/${AGENTS_FILE}\n${instructions}`] : []),
        ]
        if (texts.length === 0) return
        const parts = texts.map((text) => ({ type: "text" as const, text }))
        // Subagents get them as well.
        yield* context.session.hook("context", (event) => Effect.sync(() => void event.system.push(...parts)))
      }),
  }
}

/** The rest stays in the sandbox, where the agent can read it. */
const cut = (text: string, path: string) =>
  text.length > LONGEST_TEXT ? `${text.slice(0, LONGEST_TEXT)}\n[The rest is in ${path}.]` : text

function toSkill(id: string, top: string, file: string, text: string): SkillText {
  const path = `${top}/${file}`
  const [whole, head = ""] = /^\ufeff?---\r?\n([^]*?)\r?\n---[^\S\n]*(?:\r?\n|$)/.exec(text) ?? [""]
  const fields = readHead(head)
  // They are listed one below the other, so each has to stay on its line.
  const line = (value: unknown, longest: number) =>
    typeof value === "string" ? value.replace(/\s+/g, " ").replace(/[<>]/g, "").trim().slice(0, longest) : ""
  const description = line(fields.description, LONGEST_DESCRIPTION)
  return {
    id,
    name: line(fields.name, 64) || id,
    ...(description ? { description } : {}),
    hidden: fields["disable-model-invocation"] === true,
    path,
    content: cut(text.slice(whole.length), path),
  }
}

/** Never with OpenCode's own reader, which can run JavaScript from there. */
function readHead(head: string): Record<string, unknown> {
  if (head.length > LONGEST_HEAD) return {}
  try {
    const fields: unknown = parse(head)
    if (typeof fields === "object" && fields !== null) return fields as Record<string, unknown>
  } catch {
    // Many have a colon in the description, which YAML doesn't allow without quotes.
  }
  const lines = [...head.matchAll(/^(name|description):[^\S\n]*(.*)$/gm)]
  return Object.fromEntries(lines.map(([, name, value]) => [name, value]))
}
