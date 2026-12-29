// Stands in for a model server in the own network, such as Ollama, for ./check-install. A prompt "$ ls" has the agent run
// `ls`, and then say what came out.
export async function ai(request, answer) {
  const parts = []
  for await (const part of request) parts.push(part)
  if (request.url !== "/v1/chat/completions") {
    answer.writeHead(200, { "content-type": "application/json" })
    return answer.end(JSON.stringify({ object: "list", data: [{ id: "real-coder", object: "model" }] }))
  }
  const { messages, tools } = JSON.parse(Buffer.concat(parts).toString())
  const textOf = ({ content }) => (typeof content === "string" ? content : (content ?? []).map(({ text }) => text ?? "").join("\n"))
  const last = messages.findLastIndex(({ role }) => role === "user")
  const command = /^\$ (.+)$/m.exec(textOf(messages[last]))?.[1]
  const said = messages.slice(last).find(({ role }) => role === "tool")
  answer.writeHead(200, { "content-type": "text/event-stream" })
  const send = (delta, finish_reason = null) => {
    const choices = [{ index: 0, delta, finish_reason }]
    answer.write(`data: ${JSON.stringify({ id: "x", created: 1, model: "real-coder", object: "chat.completion.chunk", choices })}\n\n`)
  }
  if (tools && command && !said) {
    const call = { name: "shell", arguments: JSON.stringify({ command }) }
    send({ tool_calls: [{ index: 0, id: `call-${last}`, type: "function", function: call }] })
    send({}, "tool_calls")
  } else {
    // Without tools, OpenCode wants a title.
    send({ content: !tools ? "Reading a note" : said ? `The command said: ${textOf(said).trim()}` : "There is nothing to run." })
    send({}, "stop")
  }
  answer.end("data: [DONE]\n\n")
}
