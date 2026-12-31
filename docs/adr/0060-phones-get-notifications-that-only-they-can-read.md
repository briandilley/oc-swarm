# Phones get notifications that only they can read

An agent that asks something waits, and its owner may only have their phone. A closed app hears of that only
through Apple or Google, and only the app's maker can send something there for OpenCode Mobile. The maker runs a small
service for it, `opencode-notify-relay.anomalyco.workers.dev`, which passes on what it gets.

**The server sends each notification itself, encrypted for one phone.** The phone and the server agree on a key over
the swarm's own HTTPS address. The service gets a box that it can't open. This is what the app does with other
OpenCodes too, so the app needs nothing from us.

## What leaves the swarm

One request for each notification, and nothing else. In the box are the session's title, its ID in the app, and one of four fixed texts: the
agent has a question, is done, stopped with an error, or has worked for some hours ([ADR
0085](0085-the-server-counts-how-long-agents-work.md)). If several agents reach their hours at the same moment, it says how many. Nothing of
the conversation is in it, and no machine, person or name of the swarm. **All boxes have the same size,** so that it tells nothing either.

| Who | Learns | Doesn't learn |
| --- | --- | --- |
| The app's maker, and Cloudflare, which runs the service | The server's internet address, which phone gets something, when and how often | Titles, texts, names, the swarm's web address |
| Apple or Google | That this phone gets a message of OpenCode, and when | The above, and where the server is |

From that, someone there could work out which phones belong to one swarm, and when agents work. The maker says that the
service keeps nothing. We can't check that, so an administrator can turn notifications off for everyone. They start as
on, because each person also has to allow them in the app.

**With an Android phone, the service learns more.** An iPhone only hears of prompts that were sent from it and of sessions
that its person picked. An Android phone hears of all of its person's sessions, also of those that they began on a
computer. So the service sees each time that any of their agents asks something, is done, fails or has worked for hours, which comes close to
when that person works and how much. It still doesn't learn which of these it was, or in which session. Google learns
as much as the service about when that phone gets something. This is what the app offers there, and a server
that quietly sent less would make its settings untrue. People can limit it in the app: only questions, not this session,
or nothing.

The switch doesn't stop the phone itself. If its person allowed notifications, the app asks the service for an
address for each computer, also for one that never uses it.

## Who hears of what

- Only phones of the session's own owner, which the server checks right before each try, and not only when it began.
- An iPhone: prompts that were sent from it, until the agent is done with them, and sessions with "Always Notify".
- An Android phone: all sessions, or only questions if its person chose that, and never a session that they muted. It
  asks for this by itself once Android allows the app notifications.
- Nothing if the owner stopped the agent, or answered within five seconds. They are there already.
- Nothing yet if an agent daemon ends while its agent works. The next daemon ends that work as if its owner had stopped it.

**The person's OpenCode never sees any of it.** The server answers what the app sends about notifications, and takes it out
of prompts and changes to sessions. In OpenCode itself, the address would be in the session, where each of the person's
other phones could read it.

## Android only shows them

OpenCode's own notifications on Android can be answered without opening the app. Ours can't, because they don't say what
the agent wants to do. They have a type that the app doesn't know, for which it shows the title and the text, and opens the
session. The app keeps one of them for each session, so "is done" takes the place of "has a question".

OpenCode also takes notifications away again that were answered elsewhere. That needs a message with a mark that the
service can read, so ours stay until the app is open.

An Android phone also sends its model. The server doesn't save it.

## A phone can't choose where the server sends something

The service's address is in our program. Of what the phone names, the server only keeps the last part, and only if all before
it is exactly that address. It follows no redirects, and reads nothing of an answer but the status.

## They are only hints

Nothing waits for a notification. While the service is busy or away, the server tries again for five minutes. That ends at once if the
question is answered, the session is deleted, the phone is signed out or an administrator turns them off. At most 20 wait for a phone, and
it gets at most 20 a minute. After a restart, those that waited are lost, except those about long work. They are saved, and tried again
until the service took them, for an hour at most, because nothing else would bring them back.

## What is saved

The key and the address of each phone, encrypted like AI keys. They go in the same change as the phone's sign-in, also
if a person is removed. A backup that is restored has none, and neither has a server with a new encryption key. The app brings
new ones by itself.

## Tests never reach the real service

`SWARM_TEST_NOTIFY` names a stand-in, only in builds for tests. If such a build is about to send something without it, the
whole server ends with an error. A test that forgot the stand-in can't pass then.

## Consequences

- The server has to reach the service. Without that, only notifications are missing.
- If notifications are off, an iPhone says that the app's plugin isn't installed, and offers to have an agent install it.
  We can't hide that. The README says to ignore it. An Android phone says that the server doesn't support them.
- Someone else can use the swarm on the same phone later. The first person's access stays until they sign that phone out,
  but their notifications there end with the second one's first prompt or "Always Notify", or once the app agrees on a
  key for the second one. That can take a day, and the second one gets none until then.
- On Android, prompts don't say which phone they are from. So there, only the new key ends the first person's
  notifications. That happens when the app starts again, and otherwise within a day of use. **Until then, the phone shows the
  titles of the first person's sessions.** They end at once if that person signs the phone out on the swarm's page.
- An iPhone doesn't tell the server that its person removed the swarm from the app. Until they sign that phone out, or
  its address ends after 30 days, it can show "New activity" without saying where. An Android phone tells the server.
- What Android does is from the app's source. Nobody has tried it on a real Android phone yet, and we don't know whether
  the maker's service already passes anything on to Google.
