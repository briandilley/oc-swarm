/**
 * Ends this daemon at once, and the worker starts it again. Node 24 can hang forever in
 * `process.exit()`, because a thread of V8 waits for the main one (nodejs/node#64274). With
 * SIGKILL, the worker could think that memory ran out.
 */
export function endBySignal() {
  // Whoever listens for it could keep the daemon running.
  process.removeAllListeners("SIGTERM")
  process.kill(process.pid, "SIGTERM")
}
