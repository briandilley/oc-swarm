# Phones only reach a list of an OpenCode's routes

Alex wants to see their sessions in OpenCode Mobile while all their own computers are off. The app only
knows computers with OpenCode, so the swarm has to look like one. A stock OpenCode with our plugin runs
for each person in a container next to the server, and the server stands between it and the phones.

All of this is only there if the installation has that container, which `SWARM_PHONES=off` leaves out. Without
it, there are no such routes, and no page mentions phones.

## The server pairs phones itself

OpenCode's own pairing gives every phone the same access, which can do everything, never ends and can't
be taken back for one phone. So we don't use it. Each phone gets a token of its own from our server and
is a **Sign-in** like a device: it has a name, ends after 30 days without use, and its person can sign it
out alone. The database has only the token's hash.

**A token only works for the kind of thing it was given to.** Browsers, devices and phones can't use each
other's. A phone's request names itself with `Authorization: Basic`, and from there on only the part for
phones answers it, which never looks at cookies.

1. Alex opens **Add a phone** and gets a QR code. It works once, for five minutes, and a new one ends the
   last one. It also ends with the browser sign-in that made it.
2. The app sends the code. The code is used up before anything else happens, so two phones can't both get
   in with it.
3. **The page asks "A phone read your code. Is it yours?"** Otherwise, whoever scans the code first would
   be Alex. The app gives up after 15 seconds, so the server waits for 12. That is too short to type a
   name, so the page asks for the name before.

On the phone itself, a button opens the app with a code. It doesn't ask, because the code never leaves
the phone. A browser that opens such an address uses nothing up, and neither does a preview in a chat.

Codes are only in the server's memory. After a restart, Alex makes a new one.

## Everything is refused unless it is listed

OpenCode 2.6.7 has 214 routes. Many run programs or read files on the computer where it is, and here that
is the swarm's own. Plugins can't close them. So the server lets 36 through: sessions, their messages,
prompts, stopping, questions, events, and lists such as machines and models. It answers all others with
404, as if this OpenCode didn't have them.

**A list of routes isn't enough.** A normal prompt with an attachment at `file:///etc/hosts` made
OpenCode read that file. So the server also reads what is in each request, and writes a new one that only
has what it knows:

- Only known fields. A phone can't give a session other permissions.
- Attachments have to come with the prompt (`data:`).
- Each folder has to be exactly that of a machine that the person may use, or where they have sessions
  from before.
- Only two headers of the phone go on, and only the type of the answer comes back. No answer can do
  anything if a browser shows it.

`tests/phones/routes.rs` has a decision with a reason for each route. The test gets the routes from
OpenCode itself, so it fails for a new version until someone has decided about each new route. Until then
the server refuses those.

## Files stay on the server

The app sends a video or a PDF before its prompt, with a route that writes a file where OpenCode is. That one never
gets through. **The server takes the file itself**, before anything reads the body, and keeps it like those from **Add
files** ([ADR 0032](0032-files-of-a-prompt-wait-on-the-server.md)), with the same limits. Neither the container nor
the OpenCode in it gets the file, or any way to write one.

The app also says where the file should be. The server only accepts `/tmp/uploads/<uuid>/<name>`, takes the ID and the
name from that, and writes nothing there. The ID only counts among the files of the same person.

It never answers "not found", because the app then takes this for a server without files until someone opens it again.
Who sends more than three files at once gets "try again", which the app does by itself. So does an upload that stood
still for too long. Other refusals are final, such as for a file that is too large.

The prompt names its files twice: in notes that the app has for itself, and as lines in the text, such as ``Attached
file: `/tmp/uploads/…/clip.mov` ``. Nothing is there, so the plugin takes out the lines of the files in the notes, and
sends their IDs instead. A line that someone wrote themselves isn't in the notes, and stays. The server then gives the
files to the prompt like any others. The notes stay in the copy of the session, because the app shows files by them.

A prompt can wait in that OpenCode until the agent is done. So once the server sees such a prompt, its files stay for a
day, and not only for an hour. If the server then refuses the prompt, it is an hour again, because the app sends them
under new IDs with the next one. The server doesn't hear of a prompt that the plugin refuses, such as the first one for
a machine that is offline. Its files stay for the day, and count for the 400 MB of their person.

The app has one text for everything that can go wrong with a file. So the page of a session says it if the last one
was too large, or if there was no room for it. The app doesn't tell for which session a file is, only on which
machine. So the note is in all of the person's sessions there that began before it. A later one has nothing to do with
it, except that the app sends the files of a new session before that exists. Then only older sessions say it.

The note goes once its person closes it, after 20 minutes, or when another file arrives. That one must have begun at
least 10 seconds later, because the app sends all files of a prompt at once, and a small one would take the note away
before anyone read it. A prompt leaves it there, because people often send it without the file and then look for the
reason. The server only remembers it in memory.

## Who an OpenCode belongs to

The server alone decides that, from the phone's token. Nothing in a request can name another person, and
administrators have no way into someone else's either.

The plugin there has no token. The server knows whose it is by the connection that the container opened
for it, and answers only what sessions need. It can't share tools, open ports, add AI keys, sign in to
plans or start several agents at once. Each person's OpenCode can have 64 connections, so that one can't use up what
everyone needs.

**Signing out ends everything at once:** requests under way, the events, and with the last phone also
what the plugin asks. An answer that was cut off looks broken to the app, and not complete.

## Nothing stays of someone without a phone

What the container has is only a copy, but it is a copy of someone's sessions. The server alone knows
who has a phone. So it tells the container:

- **Forget this person**, at once when their last phone is signed out or they are removed.
- **Keep only these people**, after each start of the server, every ten minutes, and again every five
  seconds as long as something didn't work. That finds what was missed while either of them was away,
  and phones that nobody used for 30 days.

Whoever adds a phone again gets new copies of the same sessions.

If more people use their phones than there is room for, the app hears that it should try again. It may
only show that something went wrong, so the web page tells that person why their phone waits. Nobody
else sees that, and the server only remembers it in memory for a minute and a half.

## It is on, and one setting turns it off

At first, an administrator had to set `SWARM_PHONES=on`. Most people never read about the setting, and whoever
wanted to add a phone had to ask an administrator first. **It is on now, because it gives nobody access by
itself:** a phone only gets in after its person added it, with a code and an answer on the web page. Until
then, it costs a download of about 135 MB, a container without a network, and a port where nobody without a
sign-in learns anything but the certificate. `SWARM_PHONES=off` takes all of that away, and no update brings it
back.

**`deploy/start` knows whether somebody chose.** Whoever set `on` wants phones, so a wrong setting or a taken port
is an error for them, and a failed download stops a new server or an update. If nobody chose, no problem with
phones may ever keep a server from starting or an update from going through. Then the server runs without them, and one line says why and what to
do. So their part is downloaded after the others and may be missing, their port is tried by itself, and if
the server doesn't start with them, it starts without. The image is only fetched for the version that the server
really has. An update that goes back brings no phones to a server that had none.

**What passes takes nothing away.** The copies of people's sessions only go if someone chooses `off`, and not if a
port is taken for a day.

Versions before this take "not set" for `off`. We don't write `on` into the settings during an update to
help them, because that would turn every later problem into an error. Whoever goes back by hand sets it
themselves, or loses the copies, which come back by themselves.

**Phones can't take the server down.** `deploy/start` starts the server first and the container after it. Then
it asks the server whether the container answers. If not, it says so and still succeeds, or an upgrade
would go back only because of phones.

**Both images change together,** also when an upgrade goes back or a backup is restored, because the
container refuses a server that speaks another version. If one of another version is left under the server's
name, `deploy/start` gets the right one or goes on without it. Turning phones off deletes the container and
the copies in it.

## The container isn't trusted

The server checks what it says like anything from outside: how long it is, how long it takes, no unknown
fields, a plain version and a plain folder. The password of someone's OpenCode can't be printed, and an
answer that makes no sense is logged without its text. If the container is away or full, the app hears
that it should try again, and everything else in the swarm goes on.

## Consequences

- One swarm can only be one person on each phone, because the app keeps one computer for each address.
- Phones need HTTPS, as everything outside of the server's own computer does
  ([ADR 0022](0022-the-server-makes-its-own-certificate.md)). The app can't accept a certificate that
  the server made itself, and the page says so.
- OpenCode counts a copied session as changed when it was copied. So the server puts in when the session
  was really used, but only for the person's own.
- A phone has a computer's rights to someone's sessions, so whoever has it unlocked can start agents and
  allow what they ask. The page says that before it shows a code.
- A new version of OpenCode needs someone to look at its new routes.
