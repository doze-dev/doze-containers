// A UDP echo on this Mac for names-e2e-darwin.sh's checks 9b (decision 0026): every datagram goes back to its sender.
//
//   bun spikes/e0-containers/names/udp-echo.ts PORT [ADDRESS]    (ADDRESS defaults to 127.0.0.1)
//
// It runs until it is killed.

const port = Number(Bun.argv[2] ?? "47811");
const hostname = Bun.argv[3] ?? "127.0.0.1";
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  console.error("usage: bun udp-echo.ts PORT [ADDRESS]");
  process.exit(2);
}
const socket = await Bun.udpSocket({
  hostname,
  port,
  socket: {
    data(socket, data, fromPort, fromAddress) {
      socket.send(data, fromPort, fromAddress);
    },
  },
});
console.log(`udp echo on ${hostname}:${socket.port}`);
