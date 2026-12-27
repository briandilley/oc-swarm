import { common, createLowlight } from "lowlight"

import type { Colored } from "./colors"

const lowlight = createLowlight(common)
type Node = ReturnType<typeof lowlight.highlight>["children"][number]

/** What each part of a text is, line by line. Nothing if it doesn't know the language. */
function color(language: string, text: string): Colored | null {
  if (!lowlight.registered(language)) return null
  const lines: Colored = [[]]
  const walk = (node: Node, kind: string) => {
    if (node.type === "element") {
      const [name] = (node.properties.className ?? []) as string[]
      for (const child of node.children) walk(child, name?.replace("hljs-", "") ?? kind)
    } else if (node.type === "text") {
      node.value.split("\n").forEach((part, index) => {
        if (index > 0) lines.push([])
        if (part) lines.at(-1)?.push([part, kind])
      })
    }
  }
  for (const node of lowlight.highlight(language, text).children) walk(node, "")
  // Colors are nice, but what the file says has to be right.
  const same = lines.map((line) => line.map(([part]) => part).join("")).join("\n") === text
  return same ? lines : null
}

onmessage = ({ data }: MessageEvent<{ language: string; text: string }>) => postMessage(color(data.language, data.text))
