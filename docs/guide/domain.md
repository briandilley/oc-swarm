# Use a domain

With a domain and a certificate that browsers trust, nobody sees a warning, and [passkeys](people.md#sign-in-with-passkeys) work.
Set `SWARM_URL`, `SWARM_TLS_CERT` and `SWARM_TLS_KEY` as in the [settings](server.md#settings), and run
`oc-swarm server` after each renewal. The server uses the new one within an hour. Or put an HTTPS
proxy on the same computer and set only `SWARM_URL`. The server then stays at
`http://localhost:8080` for the proxy, which has to pass on WebSockets, or hosts can't connect.

If you change to a domain later, join hosts again with a
new code from their page, and connect OpenCode again. Passkeys only work at the address where people
added them.

## Previews with a domain

People can open a web server that runs in their sandbox in the browser. Without a domain, that needs
no setup. With one, previews need **a second name under another domain**, because pages from a sandbox may be
hostile. Under the swarm's own domain, they could sign people out of the swarm.

1. Get the second name, and have it lead to the same address as the first.
   - **Use a domain for nothing else.** A preview gets the cookies that other pages set for the whole
     domain, such as a login for your home, and opening one can sign you out there.
   - **If you only have one domain,** a free name from a service for dynamic DNS is enough, such as
     `alex-previews.duckdns.org`. It doesn't matter that others have names there too. Names of one tailnet
     (`ts.net`), at `nip.io` or below one router's name aren't separate enough.
   - If you don't want a second name, leave it out. The swarm works, and people bring ports to their own computer
     with [`/swarm-ports` in OpenCode](opencode.md).
2. Get a certificate for the second name too. With certificate files, one certificate needs both names, such as with
   `certbot certonly -d swarm.example -d swarm-previews.example`.
3. Run this. It says so if a name isn't separate enough, and the server that runs goes on:

   ```sh
   oc-swarm settings SWARM_URL=https://swarm.example
   oc-swarm settings SWARM_PREVIEW_NAME=swarm-previews.example
   oc-swarm server
   ```

4. Let the ports 28080 to 28087 through your firewall and VPN. `SWARM_PREVIEW_PORT` chooses eight others. From
   the internet, your router has to forward them too. Without that, previews only work at home or over the VPN.

With certificate files, that is all. A proxy also has to offer those ports, and send everything to the same
address as the swarm. These settings are complete, and our tests run them.

Caddy, which gets the certificates itself if the internet reaches it, or with a plugin for your DNS service:

```caddyfile
swarm.example,
swarm-previews.example:28080,
swarm-previews.example:28081,
swarm-previews.example:28082,
swarm-previews.example:28083,
swarm-previews.example:28084,
swarm-previews.example:28085,
swarm-previews.example:28086,
swarm-previews.example:28087 {
	reverse_proxy 127.0.0.1:8080
}
```

nginx, inside of `http`:

```nginx
map $http_upgrade $connection_upgrade {
  default upgrade;
  '' close;
}
server {
  listen 443 ssl;
  listen 28080-28087 ssl;
  server_name swarm.example swarm-previews.example;
  ssl_certificate /path/to/cert.pem;
  ssl_certificate_key /path/to/key.pem;
  client_max_body_size 0;
  proxy_http_version 1.1;
  proxy_buffering off;
  proxy_read_timeout 1h;
  # With the port. $host would leave it out, and the server couldn't tell previews apart.
  proxy_set_header Host $http_host;
  proxy_set_header Upgrade $http_upgrade;
  proxy_set_header Connection $connection_upgrade;
  location / {
    proxy_pass http://127.0.0.1:8080;
  }
}
```

Traefik needs an entry point for 443 and one for each of the eight ports, and one router for all of them with the rule
``Host(`swarm.example`) || Host(`swarm-previews.example`)``. Its service is `http://127.0.0.1:8080`. It passes on the
host and WebSockets by itself, which we tried once. Our tests don't run it.

Any other proxy has to pass on the `Host` header unchanged with its port, and WebSockets. It must not ask people
to sign in for previews, because programs in sandboxes could get that login. **Cloudflare's proxy and Tailscale Funnel don't work
for previews**, because they don't offer these ports. If one of them is in front of the swarm, have the second name lead
to your computer directly.
