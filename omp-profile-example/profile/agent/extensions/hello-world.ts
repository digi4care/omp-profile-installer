// Hello World — the example extension bundled with the omp-profile-example
// package. An OMP extension is an ES module whose default export is called
// with the extension context when the agent loads it; from there it can
// register commands and subscribe to agent events.
export default function helloWorld(pi) {
  pi.registerCommand("hello-world", {
    description: "Say hello from the profile's bundled extension.",
    handler: async (_args, ctx) => {
      // The UI is absent in headless runs, so guard the notification.
      ctx.ui?.notify?.("Hello, world!");
    },
  });

  pi.on("session_start", async (_event, ctx) => {
    ctx.ui?.notify?.("Hello, world! (hello-world extension loaded)");
  });
}
