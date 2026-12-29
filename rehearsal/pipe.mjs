// QEMU starts this for each connection that a machine makes, with the connection as its input and output:
//   node pipe.mjs <socket>
import net from "node:net"
const to = net.connect(process.argv[2])
process.stdin.pipe(to).pipe(process.stdout)
to.on("error", () => process.exit(1))
to.on("close", () => process.exit(0))
process.stdout.on("error", () => process.exit(0))
