# Devices can add AI keys, but only when their owner confirms it

Alex uses an API key in OpenCode, and wants remote agents to use it too. The plugin offers to
copy it to the swarm's server, where it becomes an AI connection like any other. Alex picks the
account and confirms a page that names the key's service, the server that gets it, and that it
stays there until Alex disconnects it. The account in OpenCode stays as it was.

The other way is to open the web page and paste the key, which still works. But people often
don't have it any more, because services show a new key only once.

## Reading the key

The plugin only uses OpenCode's public client. `integration.list` names the accounts without
their secrets, and that is all the plugin reads until Alex has confirmed.

Then it calls `credential.list`, because OpenCode's client has no call for a single account.
That returns the secrets of all accounts, also tokens of sign-ins. The plugin takes the one key
at once and lets go of the rest. None of it is kept, saved, logged, shown or put into an error.

A server plugin could read just one account, with `connection.resolve`, and send it to our
server itself. We don't do that. It would need a call that every other program with access to
OpenCode could make too, without anyone confirming it, and a second installation next to ours.

## Only API keys

Plans and other sign-ins belong to the programs that made them, as with
[Claude plans](0023-claude-plans-stay-in-the-agent-daemon.md). OpenCode doesn't tell them apart
for certain. It also calls it a key if a command signed someone in, if they pasted a plan's token,
or if a service sells its plan with a key. So the plugin only copies what it is sure about:

- The service is Anthropic, OpenAI or OpenRouter. These are the ones the server knows by name.
- OpenCode uses the service's usual address. With another one, the key may belong to a proxy.
- The key starts like an API key of that service. If a service starts to make different ones,
  the plugin sends nothing, says so and leads to the web page.

Everything else is on the list with the reason why it can't be copied. The person can still add
a key for other services on the web page, where they enter the address themselves.

## Consequences

- A program that reads the device's token can add a connection too. It can't choose an address,
  or it could have Alex's agents send their work anywhere. It could still add someone else's
  key, and its owner might see work that Alex later gives to that connection. So the web page
  shows which device added a connection. That stays when the device is signed out.
- A device can't see, rename or disconnect a connection that uses a key.
- The device chooses the connection's ID, and the server takes each only once. After a lost
  connection, the plugin asks whether it arrived. It never sends the key again by itself. The
  server also refuses a key that the person already added from anywhere, and says its name.
- Nothing from the server, an agent or a sandbox starts any of this. OpenCode can open
  commands of its terminal through an event, so opening ours isn't consent. Alex has to type
  yes. OpenCode's events can only fill in its usual prompt and not a dialog, and a key press
  that was meant for something else isn't enough either.
- A program that can press keys in Alex's terminal could confirm it. Such a program runs as
  Alex and can ask OpenCode for the keys itself, so this gives it nothing new.
- The audit log says nothing about it, because administrators can't know who has which AI
  connections.
