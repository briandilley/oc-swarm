// Puts the agent daemon in one file, which the worker copies next to a plain Node.
import { build } from "esbuild"
import { readFile } from "node:fs/promises"
import { resolve } from "node:path"

const settings = {
  bundle: true,
  minify: true,
  platform: "node",
  target: "node24",
  // Some packages only bundle well in their newer form.
  mainFields: ["module", "main"],
  logLevel: "error",
}

// What makes pictures smaller runs in a thread, which needs files of its own. The daemon has
// them in it, and writes them next to itself.
const photon = {
  name: "photon",
  setup(on) {
    on.onResolve({ filter: /^swarm:/ }, ({ path }) => ({ path, namespace: "photon" }))
    on.onLoad({ filter: /worker$/, namespace: "photon" }, async () => {
      const worker = await build({
        ...settings,
        entryPoints: ["src/photon-worker.ts"],
        format: "esm",
        banner: {
          js: 'import{createRequire as __cr}from"node:module";const require=__cr(import.meta.url),__dirname=import.meta.dirname;',
        },
        write: false,
      })
      return { contents: worker.outputFiles[0].contents, loader: "text" }
    })
    on.onLoad({ filter: /wasm$/, namespace: "photon" }, async () => {
      const { path } = await on.resolve("@silvia-odwyer/photon-node/photon_rs_bg.wasm", {
        kind: "import-statement",
        resolveDir: resolve("node_modules/@opencode/core"),
      })
      return { contents: await readFile(path), loader: "binary" }
    })
  },
}

await build({
  ...settings,
  entryPoints: ["src/main.ts"],
  outfile: "../target/sandbox/agent-daemon.mjs",
  format: "esm",
  loader: { ".proto": "text", ".node": "copy" },
  alias: { "@anthropic-ai/claude-agent-sdk": "./src/claude-sdk.ts" },
  banner: { js: 'import{createRequire as __cr}from"node:module";const require=__cr(import.meta.url);' },
  plugins: [photon],
})
