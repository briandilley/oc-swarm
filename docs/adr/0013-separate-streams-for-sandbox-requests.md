# Each sandbox request has its own stream

Every command or file request gets its own stream from the server, through the
worker, to the helper inside the sandbox. We use Yamux to carry these streams over
the worker's existing connection and over one connection to each helper. A slow or
large request then can't hold up others, and closing a stream cancels its request.

The worker checks who owns the sandbox and then only passes bytes along. Helpers run
next to untrusted code, so each has its own connection. A broken or hostile one can
only harm requests to its own sandbox.

The worker puts its own version of the helper in a sandbox when it connects, so
sandboxes keep working after the worker is updated.
