# OpenCode Mobile

People can see their remote sessions on their phone, go on with them, answer agents and start new ones, while
their own computers are off. It is off until you turn it on.

1. On the server's computer, run this:

   ```sh
   oc-swarm settings SWARM_PHONES=on
   oc-swarm server
   ```

2. Everyone adds their own phone under "Where you're signed in" in the menu with their name, with **Add a phone**.

**Without a domain, each phone needs a certificate first**, because the app only connects to servers that the phone
trusts. The page shows each step, and you do them once:

1. Scan the first QR code with the phone's camera, and tap "Get the certificate".
2. Install it. On an iPhone, that is Settings > Profile Downloaded > Install.
3. **On an iPhone, turn it on too.** Go to Settings > General > About > Certificate Trust Settings, and turn on the
   switch next to "OpenCode Swarm for phones". Installing alone isn't enough.

The certificate only vouches for the addresses of your server, and the server deleted the key that made it. So nobody
can use it to look into your other connections. It works for ten years. If the server's address changes, run
`oc-swarm server`, install the new certificate and add the phone again. The page tells you. In most routers you can give
the server a fixed address, which avoids this. To remove the certificate from an iPhone, go to Settings > General > VPN &
Device Management.

Phones use port 28088 for this, next to the usual one. A firewall on the server has to let it through.
If something else has it, choose another, such as with `oc-swarm settings SWARM_PHONES_PORT=29088`, run `oc-swarm server`, and add the
phones again.

We tried these steps on one iPhone. We haven't tried them on Android yet, where they should work too.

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
no network. The first time, it is downloaded, about 135 MB. If it doesn't start, everything else works as before, and
`oc-swarm server` says so. It keeps nothing that the server doesn't have, so backups leave it out.

**A proxy** needs nothing more than for the swarm itself. The settings under
[Previews with a domain](domain.md#previews-with-a-domain) work for phones too, and our tests run that. Without previews, leave
out the second name and its ports. With others, make sure that the proxy

- passes on the `Authorization` header, and doesn't ask people to sign in to the proxy itself, because the app can't,
- passes on answers as they arrive, without collecting them first. In nginx, that is `proxy_buffering off`.

**Notifications** say on a phone when an agent asks something or is done, also while the app is closed.

- **On an iPhone**, everyone turns them on themselves, in the app under the gear, **Notifications**, **Allow
  Notifications**. It then hears of prompts that were sent from it, and of sessions with **Always Notify**.
- **On Android**, the app asks for them with the first prompt. If its person allows them, it hears of **all** their
  sessions. In the app's settings under **Notifications**, they can choose **Only When It Needs Me** or turn them off,
  and they can mute single sessions. We haven't tried this on a real Android phone yet.

They go through a service of the app's maker, because only that reaches a closed app. The server has to reach
`opencode-notify-relay.anomalyco.workers.dev` for that. The service can't read them, but it sees which phone gets one,
when, and your server's internet address. With an Android phone, that is each time that any agent of its person asks
something or is done, so it shows roughly when they work. If you don't want that, an administrator turns them off for
everyone under **People**. An iPhone then says that a plugin isn't installed, and offers to install it. Ignore that,
because it would only start an agent that can't help. An Android phone says that the server doesn't support notifications.

If more people use their phones at the same moment than there is room for, the others wait, and their page says why.
Give it more memory with `SWARM_PHONES_MEMORY`.

`oc-swarm settings SWARM_PHONES=off` and then `oc-swarm server` remove the container with all it has. Phones that people added stay listed
until they sign them out, and work again if you turn it back on within 30 days.
