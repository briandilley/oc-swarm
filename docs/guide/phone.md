# OpenCode Mobile

People can see their remote sessions on their phone, go on with them, answer agents and start new ones, while
their own computers are off. Everyone adds their own phone: on the web page, open "Where you're signed in" in the menu with your
name, and press **Add a phone**. Nobody has a phone in the swarm before that. If you don't want this at all, [turn it off](#turn-it-off).

**Without a domain, each phone needs a certificate first**, because the app only connects to servers that the phone
trusts. The page shows each step, and you do them once:

1. Scan the first QR code with the phone's camera, and tap "Get the certificate".
2. Install it. On an iPhone, that is Settings > Profile Downloaded > Install.
3. **On an iPhone, turn it on too.** Go to Settings > General > About > Certificate Trust Settings, and turn on the
   switch next to "OpenCode Swarm for phones". Installing alone isn't enough.

**Then scan the second QR code with the app,** and not with the camera. Tap **Scan Code** at the bottom of the app's first page. If the app
has a server already, tap the gear, the card at the top, **Add Server**, and then **Scan Code**. Some versions call it **Scan Pairing
Code**. The app also talks about `opencode pair`, which isn't for a swarm.

**If an iPhone can't connect at the first try,** allow OpenCode under Settings > Privacy & Security > Local Network, turn off a VPN that it
doesn't need for the swarm, and scan again. A code works for five minutes, as long as no phone got through with it.

**If the server has several addresses,** the app tries all that are in the code at once, and later uses whichever answers first. The code has
the usual one, one for each other network card, up to three, and the server's name. If you chose one with `SWARM_ADDRESS`, it
only has that one and the name. If you chose a name there, it has all of these.

The certificate only vouches for the addresses of your server, and the server deleted the key that made it. So nobody
can use it to look into your other connections. It works for ten years. If the server's address changes, run
`oc-swarm server`, install the new certificate and add the phone again. The page tells you. In most routers you can give
the server a fixed address, which avoids this. To remove the certificate from an iPhone, go to Settings > General > VPN &
Device Management.

Phones use port 28088 for this, next to the usual one. A firewall on the server has to let it through.
If something else has it, `oc-swarm server` says so, and the swarm runs without phones. Choose another, such as with
`oc-swarm settings SWARM_PHONES_PORT=29088`, run `oc-swarm server`, and add the phones again.

We tried these steps on an iPhone. We haven't tried them on Android yet, where they should work too.

**Phones can also connect without any encryption**, if an administrator turns on "Allow phones without encryption" under
"People". Nobody installs a certificate then, but anyone in the same network can read everything that these phones send
and get, and use the swarm as their owners. In another network, such a phone may even send its sign-in to a stranger's
device that has the same address there. Only do this in a network where you trust everyone, and use the certificate for
phones that leave the house.

- It only works at addresses of private networks, including VPNs such as Tailscale. With Docker Desktop, the server may
  not see where a phone really is, so there it only checks its own address.
- These phones get no notifications.
- Turning it off signs all of them out at once. Phones with the certificate stay signed in.

**With a domain** and a certificate that phones trust by themselves, such as from Let's Encrypt, nobody installs
anything. Set it up as in [Settings](server.md#settings), with certificate files or a proxy. Phones have to reach that address,
over your network, a VPN or the internet.

This starts one more container, `phones`. It has a stock OpenCode for each person who uses their phone right now, and
no network. It is about 135 MB of what the server downloads. It keeps nothing that the server doesn't have, so backups leave it out.

**No problem with phones stops the server or an update.** If their port is taken, their part can't be downloaded or their container doesn't
start, everything else works as before. `oc-swarm server` then says why, and what to do. The same goes if only the server's own computer
can open it, or at an `http://` address, because the app needs HTTPS. If you chose `SWARM_PHONES=on` yourself, you
want phones for sure. Then a wrong setting or a taken port is an error, and so is a failed download for a new
server or an update. Nothing changes then.

**A proxy** needs nothing more than for the swarm itself. The settings under
[Previews with a domain](domain.md#previews-with-a-domain) work for phones too, and our tests run that. Without previews, leave
out the second name and its ports. With others, make sure that the proxy

- passes on the `Authorization` header, and doesn't ask people to sign in to the proxy itself, because the app can't,
- passes on answers as they arrive, without collecting them first. In nginx, that is `proxy_buffering off`.

If more people use their phones at the same moment than there is room for, the others wait, and their page says why.
Give it more memory with `SWARM_PHONES_MEMORY`.

**The app can't start a session from a repository.** For that, open the swarm's web page on your phone, choose [one of your repositories](sessions.md#start-a-session)
there, and go on with the session in the app.

**If a phone may not use your GitHub accounts,** it was added before the swarm had them. Sign out all such phones under "Where you're signed in",
and add them again. Until then, no phone of yours works in sandboxes that have the login, or starts from your private repositories.

## Agents that don't ask

If one of your agents [works without asking](opencode.md#let-an-agent-work-without-asking), a line in its conversation says so, with a link to the
page that changes it. The app itself can't. New sessions from the phone start as you chose for all new ones. On a machine where you haven't read
yet what that means, they ask first.

If one works for hours without you, such as because it goes round in circles, your phone [can tell you](#notifications).

## If a prompt waits

**If you already run as many sandboxes on a machine as you may,** an unused one of yours [goes to sleep](sessions.md#when-a-sandbox-goes-to-sleep) after
2 minutes, and your prompt starts by itself. Don't delete the other session, because its files would go too.

If it takes longer than 20 seconds, the answer says once what is in the way at that moment. Answer or stop that other agent in its session, or open the
address in the answer to stop a sandbox there. Files stay. A session whose sandbox went to sleep says so in the app with its next
prompt, and before that only on its web page and in OpenCode on a computer.

## Files

**Send videos, PDFs and other files with a prompt**, with the plus button of the app. They arrive in the folder of the session, just like
with [Add files](sessions.md#files) on the web page, and with the same limits: up to 10 files for a prompt, 200 MB together.

- **They wait on the server, encrypted,** until the sandbox can take them. So you can send them while it sleeps. Only while its
  host is offline, the server takes no prompts.
- **Send the prompt within an hour.** The server deletes files that no prompt came for. If one is gone, the session says
  that your prompt wasn't sent. Attach the file again.
- **The agent opens them with its own tools.** Most models can look at pictures, some at PDFs, and few at videos.

**If the app says "Server doesn't support files",** it once talked to an older version of the server and remembers that. Close
the app completely and open it again. You don't need to add your phone again.

**If it says "Couldn't upload",** open the session on the web page. A note there says so if the file was too large, 400 MB of your
files wait already, or the server's disk is nearly full. If there is none, attach the file again. The app has the same words for everything.

- **Every session that you already had on that machine shows the note,** because the app doesn't say for which one the file was. A
  session that began after that doesn't show it. So if the file was for a new session, open an older one on the same machine.
- **It goes away** when you close it, after 20 minutes, or when another file from your phone arrives that you sent at least 10 seconds
  later. Sending the prompt without the file leaves it there.

## Notifications

**Notifications** say on a phone when an agent asks something, is done or [has worked for hours](sessions.md#agents-that-work-for-long) without you, also
while the app is closed.

- **On an iPhone**, everyone turns them on themselves, in the app under the gear, **Notifications**, **Allow
  Notifications**. It then hears of prompts that were sent from it, and of sessions with **Always Notify**.
- **On Android**, the app asks for them with the first prompt. If its person allows them, it hears of **all** their
  sessions. In the app's settings under **Notifications**, they can choose **Only When It Needs Me** or turn them off,
  and they can mute single sessions. We haven't tried this on a real Android phone yet.

**Whether you hear that an agent has worked for hours** follows the same settings. An iPhone hears of it while its own
prompt still runs, and always with **Always Notify**. It stays quiet if you sent the prompt from your computer, or if
the agent only waits for a command that it left in the background. An Android phone with **Only When It Needs Me** stays
quiet too. No phone tells you that an agent of your [bot](bots.md) has worked for hours, because the app doesn't have the sessions of bots. If several of your agents reach their hours at the same moment, you get one notification for all of them,
which opens the first one.

**If an agent is interrupted** and has to be started again, your phone doesn't tell you. The session says so, and waits for
your next prompt.

They go through a service of the app's maker, because only that reaches a closed app. The server has to reach
`opencode-notify-relay.anomalyco.workers.dev` for that. The service can't read them, but it sees which phone gets one,
when, and your server's internet address. With an Android phone, that is each time that any agent of its person asks
something, is done or has worked for hours, so it shows roughly when they work. If you don't want that, an administrator turns them off for
everyone under **People**. An iPhone then says that a plugin isn't installed, and offers to install it. Ignore that,
because it would only start an agent that can't help. An Android phone says that the server doesn't support notifications.

## Turn it off

```sh
oc-swarm settings SWARM_PHONES=off
oc-swarm server
```

This removes the container with all it has, and closes its port. The pages for phones are gone, and no phone gets in. It stays off, also
after updates, which then don't download that part. Phones that people added stay listed until they sign them out, and work
again if you turn it back on within 30 days. For that, use `oc-swarm settings SWARM_PHONES=` and `oc-swarm server`.

In older versions, phones were off without a setting. If you go back to one of those with a copy of the source, set `SWARM_PHONES=on` to
keep them.
