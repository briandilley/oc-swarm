# Phones get notifications that only they can read

An agent that asks something waits, and its owner may only have their phone. A closed app hears of that only
through Apple or Google, and only the app's maker can send something there for OpenCode Mobile. The maker runs a small
service for it, `opencode-notify-relay.anomalyco.workers.dev`, which passes on what it gets.

**The server sends each notification itself, encrypted for one phone.** The phone and the server agree on a key over
the swarm's own HTTPS address. The service gets a box that it can't open. This is what the app does with other
OpenCodes too, so the app needs nothing from us.

## What leaves the swarm

One request for each notification, and nothing else. In the box are the session's title, its ID in the app, and one of
three fixed texts: the agent has a question, is done, or stopped with an error. Nothing of the conversation is in it, and
no machine, person or name of the swarm. **All boxes have the same size,** so that it tells nothing either.

| Who | Learns | Doesn't learn |
| --- | --- | --- |
| The app's maker, and Cloudflare, which runs the service | The server's internet address, which phone gets something, when and how often | Titles, texts, names, the swarm's web address |
| Apple or Google | That this phone gets a message of OpenCode, and when | The above, and where the server is |

From that, someone there could work out which phones belong to one swarm, and when agents work. The maker says that the
service keeps nothing. We can't check that, so an administrator can turn notifications off for everyone. They start as
on, because each person also has to allow them in the app.

The switch doesn't stop the phone itself. If its person allowed notifications, an iPhone asks the service for an
address for each computer, also for one that never uses it.

## Who hears of what

- Only phones of the session's own owner, which the server checks right before each try, and not only when it began.
- Prompts that were sent from that phone, until the agent is done with them, and sessions with "Always Notify".
- Nothing if the owner stopped the agent, or answered within five seconds. They are there already.

**The person's OpenCode never sees any of it.** The server answers what the app sends about notifications, and takes it out
of prompts and changes to sessions. In OpenCode itself, the address would be in the session, where each of the person's
other phones could read it.

## A phone can't choose where the server sends something

The service's address is in our program. Of what the phone names, the server only keeps the last part, and only if all before
it is exactly that address. It follows no redirects, and reads nothing of an answer but the status.

## They are only hints

Nothing waits for a notification. While the service is busy or away, the server tries again for five minutes. That ends
at once if the question is answered, the session is deleted, the phone is signed out or an administrator turns them off. At
most 20 wait for a phone, and it gets at most 20 a minute. After a restart, those that waited are lost.

## What is saved

The key and the address of each phone, encrypted like AI keys. They go in the same change as the phone's sign-in, also
if a person is removed. A backup that is restored has none, and neither has a server with a new encryption key. The app brings
new ones by itself.

## Tests never reach the real service

`SWARM_TEST_NOTIFY` names a stand-in, only in builds for tests. If such a build is about to send something without it, the
whole server ends with an error. A test that forgot the stand-in can't pass then.

## Consequences

- The server has to reach the service. Without that, only notifications are missing.
- If notifications are off, the app says that its plugin isn't installed, and offers to have an agent install it. We can't
  hide that. The README says to ignore it.
- Someone else can use the swarm on the same phone later. The first person's access stays until they sign that phone out,
  but their notifications there end with the second one's first prompt or "Always Notify", or once the app agrees on a
  key for the second one. That can take a day, and the second one gets none until then.
- An iPhone doesn't tell the server that its person removed the swarm from the app. Until they sign that phone out, or
  its address ends after 30 days, it can show "New activity" without saying where.
- Android has another way to ask for notifications, which the server refuses until it knows it.
