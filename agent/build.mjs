// Puts the agent daemon in one file, which the worker copies next to a plain Node.
import { build } from "esbuild"

import { labelLine } from "./label.mjs"
import { alias, settings, threads } from "./threads.mjs"

await build({
  ...settings,
  entryPoints: ["src/main.ts"],
  outfile: "../target/sandbox/agent-daemon.mjs",
  format: "esm",
  loader: { ".proto": "text", ".node": "copy" },
  alias,
  banner: { js: `${labelLine()}import{createRequire as __cr}from"node:module";const require=__cr(import.meta.url);` },
  plugins: [threads],
})
