// A watcher as Node dev servers set one (Vite, webpack, nodemon): chokidar 4, no polling. Prints
// `<kind> <path relative to the folder>`: create, delete, modify (chokidar tells no moves).
import chokidar from "chokidar";
const root = process.argv[2] ?? "/w";
const kinds = { add: "create", addDir: "create", unlink: "delete", unlinkDir: "delete", change: "modify" };
chokidar
  .watch(root, { ignoreInitial: true, usePolling: false })
  .on("all", (event, path) => kinds[event] && console.log(kinds[event], path.slice(root.length + 1)))
  .on("ready", () => console.log("watching"));
