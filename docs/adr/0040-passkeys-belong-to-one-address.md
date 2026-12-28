# Passkeys belong to the server's one address

People can sign in with passkeys instead of a password, or with both. A browser keeps a passkey for
one name and offers it nowhere else. That is why nobody can be tricked out of one, and also why a
server that moves to another name loses them.

## Where they work

Only at `SWARM_URL`, and only if one of these is true:

- Its host is a name, and the certificate for it comes from someone else: your own files or a proxy.
- It is `http://localhost`, which browsers trust on the server's own computer.

A server on a home network usually is `https://192.168.1.10:8080`, with a certificate that it made
itself ([ADR 0022](0022-the-server-makes-its-own-certificate.md)). Browsers allow no passkeys for
numbers. With a name such as `home-server.local` and our certificate, some would and some wouldn't. A
page can't find out whether the browser trusts the certificate or the person only accepted a warning.
So our own certificate never counts, and the page says what is missing instead of offering a button
that fails.

The server never looks at the address that a request claims to be for. It compares what the browser
signed with `SWARM_URL`, including the port, because another program on the same computer can have
the same name. At its other addresses, the page says where passkeys work and leads there.

## Nobody is locked out

- Nobody can remove their last way to sign in, and only what works at the current address counts.
  Two removals at the same time wait for each other.
- The last administrator who can sign in can't be removed. That also counts only what works here.
- An administrator can make a link for anyone. Whoever uses it chooses a password or a passkey, and
  everything from before ends: password, passkeys, sign-ins, devices and terminals. Someone else may
  have the lost device.
- If no administrator can sign in, `./deploy/sign-in-link <username>` prints a link on the server
  itself. Whoever can run it can read and change the database anyway. The audit log has it.
- When the server starts at a name where no administrator can sign in, it says so in its log, with
  that command. It never offers the setup again, because then a stranger could take over the server.
- Passkeys for an earlier name stay in the list and are marked. They work again if the name returns.

## What counts as a recent sign-in

Whoever adds, renames or removes a passkey, or chooses or removes a password, must have proved who they are
in that browser in the last ten minutes: by signing in, or by confirming with their password or a
passkey. It is one rule for both, so a browser that someone left open can't be made into a way in
that stays. Confirming is audited. A wrong password there counts together with those for signing in.

Whoever began to add a passkey in time has five more minutes to finish it.

## A new password without a link

People choose a new password themselves, under the same rule, also if they had only passkeys. They
may do that because someone else knew the old one. So all their other browsers are signed out, and
the terminals of those end. The browser where they do it stays, with its terminals.

Their devices with OpenCode stay too. A device can't change how someone signs in, and ending it
stops people's work for what is mostly a routine change. But whoever knew the password could have
connected one, or added a passkey. The page says both before, and where to end them. A link is for
when someone doesn't know who has what, so it still ends everything.

## What the server checks

[`webauthn-rs`](https://github.com/kanidm/webauthn-rs) 0.6 checks the answers. It is maintained,
widely used, and written in Rust without OpenSSL. Its license, MPL 2.0, asks only that changes to
its own files stay open, and we make none. `webauthn_rp` has a license like ours, but few people
use it, and it had no release for a long time. Checking signatures ourselves was never a choice.

- **A question counts once**, for five minutes, in the browser that got it, and only for what it was
  asked for: signing in, confirming, adding, or one link. It is used up before the answer is checked.
- **The device must check the person**, by a PIN, a finger or a face. So a passkey is as good as a
  password and something that they have.
- **The counter has to grow** if a device has one. Otherwise there may be a copy. That is refused and
  audited. Passkeys that are synced between devices have none.
- **Nobody learns who has a passkey.** Signing in asks for no username, the question is the same for
  everyone, and every wrong answer gets the same reply.
- **Wrong tries slow down one passkey**, like wrong passwords do for a username. They count apart. So
  someone who guesses Alex's password can keep Alex's password from working for a minute at a time,
  but not the passkey.
- Strangers can ask as often as they like. The server keeps the newest 1000 questions for signing in.
- **A restored server lets only administrators in**, also with a passkey. It says so only after the
  passkey was right. A passkey that was removed after the backup is back, and works again.

We don't ask what kind of device it is. That would need lists from the internet, and would keep out
password managers. Nothing here calls any service, so it all works without internet.

## Consequences

- To use passkeys on a home network, someone needs a domain or an authority that all their devices
  trust. Then hosts and OpenCode have to join again, as with any new address.
- `/api/status` says where passkeys work. Everyone may know that, because the page needs it.
- Someone with a passkey as their only way in, who opens the server at another of its addresses,
  can't sign in there.
- Removing a passkey doesn't end sign-ins that it started, because the server doesn't note which
  one started what. The page says so, and where to end them.
- The library may only change its major version together with a look at saved passkeys, because they
  are in its own format.
