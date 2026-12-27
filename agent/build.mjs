// Puts the agent daemon in one file, which the worker copies next to a plain Node.
import { build } from "esbuild"

await build({
  entryPoints: ["src/main.ts"],
  outfile: "../target/sandbox/agent-daemon.mjs",
  bundle: true,
  minify: true,
  platform: "node",
  format: "esm",
  target: "node24",
  // Some packages only bundle well in their newer form.
  mainFields: ["module", "main"],
  loader: { ".proto": "text", ".node": "copy" },
  alias: { "@anthropic-ai/claude-agent-sdk": "./src/claude-sdk.ts" },
  banner: { js: 'import{createRequire as __cr}from"node:module";const require=__cr(import.meta.url);' },
  logLevel: "error",
})
