// Puts the agent daemon in one file, which the worker copies next to a plain Node.
import { build } from "esbuild"
import { mkdirSync, writeFileSync } from "node:fs"
import { dirname } from "node:path"

import { labelLine } from "./label.mjs"
import { alias, inThreads, settings, threads } from "./threads.mjs"

const { metafile, outputFiles } = await build({
  ...settings,
  entryPoints: ["src/main.ts"],
  outfile: "../target/sandbox/agent-daemon.mjs",
  format: "esm",
  loader: { ".proto": "text", ".node": "copy" },
  alias,
  banner: { js: 'import{createRequire as __cr}from"node:module";const require=__cr(import.meta.url);' },
  plugins: [threads],
  metafile: true,
  write: false,
})
// Hosts with another processor get the same program. This package is the only one that has a part for
// one, which no host gets: OpenCode finds files without it.
const native = Object.keys(metafile.inputs).filter((file) => file.endsWith(".node") && !file.includes("/@yuuang/ffi-rs-"))
if (native.length > 0) throw new Error(`This only works on one kind of processor: ${native.join(", ")}`)
// Those of threads have a name of ours instead of a path.
const files = new Set([...Object.keys(metafile.inputs), ...inThreads].filter((file) => !/node_modules\/|^threads:/.test(file)))
const label = labelLine([...files], !process.argv.includes("--without-older"))
for (const { path, contents } of outputFiles) {
  mkdirSync(dirname(path), { recursive: true })
  writeFileSync(path, path.endsWith(".mjs") ? Buffer.concat([Buffer.from(label), contents]) : contents)
}
