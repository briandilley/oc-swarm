# Shared MCP servers at a web address have their own sign-in

Alex also uses MCP servers at a web address, such as an issue tracker, and wants remote agents to
use them. [ADR 0035](0035-devices-share-tools-with-agents.md) decided how devices share tools. The way of a call,
the question and the limits are the same here. This is what a web address changes.

**The plugin has a small MCP client and a sign-in of its own, apart from OpenCode's.** Both only do
what listing and using tools needs. The official SDK would do more, but it needs packages that OpenCode
doesn't give to plugins, and people install ours without a build. The SDK also sends a tool call again
after a new sign-in, which ADR 0035 rules out.

## Why not OpenCode's sign-in

A plugin can read it with `credential.list()`. It is still the wrong one:

- A refresh token works once. If the plugin used OpenCode's, that would be worthless afterwards, and
  a plugin can't save the new one there.
- It wouldn't end when Alex stops sharing.

## Which addresses

- Only `https`, with a certificate that the computer trusts, whatever `NODE_TLS_REJECT_UNAUTHORIZED` says.
  `http` only works for an MCP server on the same computer, and never through a proxy.
- Alex sees the whole address, the file it comes from and the names of its headers. If anything of that or of
  its sign-in settings changes, it isn't shared until Alex chooses it again.
- An agent can choose a tool and its input, never the address.
- A redirect isn't followed, because Alex didn't choose where it leads. The one exception is the same address with
  a slash at the end, and only before the first call.
- An `identity` in the settings can't be shared. It means another sign-in of OpenCode, and no plugin gets that.

The question in the session names the scheme, host and port. The rest of the address stays on the laptop, because
some services put a key there. A server from before version 8 would ask without the address, so the plugin doesn't
share web addresses with one. It learns the version from answers. If somebody puts an older server back while a
device shares, that server can have a shared address for about a second, until its next answer.

What looks like a key in the address is taken out of results, like all values of headers. It goes by the name
of a query, or by a part with 20 or more characters that has letters and digits. So an ID can disappear from results
too. An agent can still use one that Alex writes in the prompt.

## How Alex signs in

As the [MCP specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization) says, in the browser, or over SSH by
pasting the address of the last page. OpenCode shows the address of the sign-in page before it opens it.

The MCP server names its sign-in server, and that names further addresses. Each of them may be hostile, so the plugin is
as strict as the specification, also where OpenCode isn't:

- It stops without PKCE (`S256`), if the sign-in server says it is another one than asked, if an answer has another
  `state` or `iss`, or if the MCP server wants a token for something else than itself.
- Every request for a token says which MCP server it is for.
- These addresses are only looked up while Alex signs in. So nothing that an agent does leads to a new one.
- They need `https`. An MCP server on the internet can't name one in Alex's own network. A company with
  its sign-in only in its own network can name it as `auth_server_metadata_url` in the settings.
- A name can lead to another place between that check and the connection. A device in Alex's network can't use that, because it has
  no valid certificate for the name. The connection then ends before anything of the sign-in is sent.
- They get none of the headers from the settings, no redirect is followed, and an answer has 10 seconds and 1 MB.
- What a sign-in server says in its own words is never shown, only its short error codes.

The client comes from `oauth.client_id` in OpenCode's settings. Without one, the plugin registers "OpenCode Swarm" for each
sign-in, because the port changes. If that isn't allowed, OpenCode says what to add to the settings and where. The
specification prefers a document about the client at a web address. That needs an address of ours that lasts for years,
so it is left for later.

If the settings have an `Authorization` header or `oauth: false`, there is no sign-in.

## Where it is kept, and when it ends

Tokens and the client are in `mcp-<id>.json`, next to the device's token and as safe: only Alex's account on the
computer can read it. It is only used for the address that Alex signed in for. It never goes to the swarm, into a log or into a result.

A token is renewed a minute before it ends. Only one call at a time does that, also with several OpenCodes, because using an old
refresh token again ends the whole sign-in at most services. The new one is saved before anything uses it. If only Alex can help, the agent
and Alex hear that, and `/swarm-share` offers to sign in again.

It ends when Alex stops sharing, chooses the MCP server again or signs the device out of the swarm. The file is deleted
first. Then the plugin asks the service once to end it. It leaves that out if another shared MCP server uses the same client from
the settings, because some services would end both.

At its start, OpenCode ends sign-ins that surely belong to another sign-in to the swarm. It leaves all others alone, also if it
doesn't share them itself. Another version of OpenCode has choices of its own, and OpenCode's storage doesn't say if it couldn't be
read. A sign-in that nobody shares or uses for 30 days is ended.

## No call happens twice

A call is sent once, on a connection of its own. After a refused sign-in, the plugin renews that but leaves the call to
the agent, which hears that nothing happened. The same goes when nobody could be reached. After a broken connection, an unreadable
answer or an error of the service, the agent hears that nobody knows. Older MCP servers may close a connection and
keep the answer. The plugin fetches that, which only reads.

## Consequences

- A service can't tell agents from Alex, and they get everything that Alex can do there. OpenCode says so before sharing.
- Some services work in OpenCode but not here, because they lack something that the specification requires. OpenCode says
  what is missing. We don't know how many do, because no test may ask real ones.
- The older SSE isn't supported. OpenCode doesn't have it either.
- A program that runs on the laptop as Alex can read the tokens, like the device's own.
- If a tool needs more rights than the sign-in has, the agent hears that. Alex can't add rights later without signing in again.
- If the laptop sleeps or loses the network in the moment of a renewal, Alex may have to sign in again.
