// What the daemon runs in threads, each of which needs a file of its own. The daemon has them in
// it, and writes them next to itself. Also for tests.
import { build } from "esbuild"
import { readFile } from "node:fs/promises"
import { fileURLToPath } from "node:url"

const here = (path) => fileURLToPath(new URL(path, import.meta.url))

const FILES = { "swarm:photon-worker": "src/photon-worker.ts", "swarm:claude-copies": "src/claude-copies.ts" }

/** Anthropic's license doesn't let us pass its package on, see that file. */
export const alias = { "@anthropic-ai/claude-agent-sdk": here("src/claude-sdk.ts") }

export const settings = {
  bundle: true,
  minify: true,
  platform: "node",
  target: "node24",
  // Some packages only bundle well in their newer form.
  mainFields: ["module", "main"],
  logLevel: "error",
}

/** The files that got into threads so far, as esbuild names them. */
export const inThreads = new Set()

export const threads = {
  name: "threads",
  setup(on) {
    on.onResolve({ filter: /^swarm:/ }, ({ path }) => ({ path, namespace: "threads" }))
    on.onLoad({ filter: /./, namespace: "threads" }, async ({ path }) => {
      if (path === "swarm:photon-wasm") {
        const { path } = await on.resolve("@silvia-odwyer/photon-node/photon_rs_bg.wasm", {
          kind: "import-statement",
          resolveDir: here("node_modules/@opencode/core"),
        })
        return { contents: await readFile(path), loader: "binary" }
      }
      const thread = await build({
        ...settings,
        entryPoints: [here(FILES[path])],
        format: "esm",
        alias,
        plugins: [threads],
        banner: {
          js: 'import{createRequire as __cr}from"node:module";const require=__cr(import.meta.url),__dirname=import.meta.dirname;',
        },
        metafile: true,
        write: false,
      })
      for (const file of Object.keys(thread.metafile.inputs)) inThreads.add(file)
      return { contents: thread.outputFiles[0].contents, loader: "text" }
    })
  },
}
