import { useEffect, useState } from "react"

/** For each line, its parts and what they are. */
export type Colored = [text: string, kind: string][][]

/** Some files would take minutes. */
const LONGEST = 2000

const shade = (color: string) => `light-dark(var(--mantine-color-${color}-9), var(--mantine-color-${color}-4))`
const COLORS: Record<string, string> = {
  comment: "var(--mantine-color-dimmed)",
  quote: "var(--mantine-color-dimmed)",
  ...Object.fromEntries(["keyword", "built_in", "literal", "selector-tag", "name"].map((kind) => [kind, shade("violet")])),
  ...Object.fromEntries(["string", "regexp", "addition", "code"].map((kind) => [kind, shade("green")])),
  ...Object.fromEntries(["number", "symbol", "bullet", "meta"].map((kind) => [kind, shade("orange")])),
  ...Object.fromEntries(["title", "section", "type", "class", "link"].map((kind) => [kind, shade("blue")])),
  ...Object.fromEntries(["attr", "attribute", "property", "variable", "selector-class"].map((kind) => [kind, shade("cyan")])),
  deletion: shade("red"),
}
export const colorOf = (kind: string) => COLORS[kind]

/**
 * Finds the parts of a program that get a color, or nothing if that takes too long. It
 * runs beside the page, which stays usable meanwhile and shows the text already.
 */
export function useColors(name: string, text: string) {
  const [colored, setColored] = useState<Colored>()
  useEffect(() => {
    const worker = new Worker(new URL("./colors.worker.ts", import.meta.url), { type: "module" })
    const end = () => worker.terminate()
    const timer = setTimeout(end, LONGEST)
    worker.onmessage = ({ data }: MessageEvent<Colored | null>) => {
      setColored(data ?? undefined)
      end()
    }
    // A name without an ending can also say it, such as Makefile.
    worker.postMessage({ language: name.split(".").at(-1)?.toLowerCase() ?? "", text })
    return () => {
      clearTimeout(timer)
      setColored(undefined)
      end()
    }
  }, [name, text])
  return colored
}
