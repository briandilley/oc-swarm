import react from "@vitejs/plugin-react"
import { defineConfig } from "vite"

export default defineConfig({
  plugins: [react()],
  build: {
    // The security policy only allows separate files.
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    chunkSizeWarningLimit: 1000,
  },
  server: {
    // The plugin has the parts that both use.
    fs: { allow: [".", "../plugin/src"] },
    // `npm run dev` uses a server started with ./deploy/start.
    // That made its certificate itself, and is on this computer.
    proxy: { "/api": { target: "https://localhost:8080", secure: false } },
  },
})
