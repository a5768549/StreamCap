// Called by Wry before the deferred app.js runs. WebView2 may inject scripts into
// subframes too: expose the API only to the exact top-level application document.
(function (documentUrl, methods, smoke) {
  "use strict";
  if (window !== window.top || location.href !== documentUrl) return;

  const pending = new Map();
  let sequence = 0;
  const post = (data) => window.ipc.postMessage(JSON.stringify(data));
  function call(method, args) {
    return new Promise((resolve, reject) => {
      const id = ++sequence;
      const body = JSON.stringify({ id, method, args });
      if (new TextEncoder().encode(body).length > 65536) {
        throw new Error("IPC request too large");
      }
      pending.set(id, { resolve, reject });
      try {
        window.ipc.postMessage(body);
      } catch (error) {
        pending.delete(id);
        reject(error);
      }
    });
  }
  Object.defineProperty(window, "__streamcapReply", {
    value({ id, ok, value }) {
      const entry = pending.get(id);
      if (!entry) return;
      pending.delete(id);
      if (ok) entry.resolve(value);
      else entry.reject(new Error(value));
    },
  });

  const api = Object.create(null);
  for (const method of methods) api[method] = (...args) => call(method, args);
  if (smoke) {
    // Observe app.js's own first request. A separate probe could pass even if
    // the real app failed to load, or if the Promise reply never arrived.
    const fail = (error) => post({ smoke: "error", detail: String(error).slice(0, 512) });
    window.addEventListener("error", (event) => fail(event.message || "UI resource failed"), true);
    window.addEventListener("unhandledrejection", (event) => fail(event.reason));
    const loaded = new Promise((resolve) => window.addEventListener("load", resolve, { once: true }));
    api.get_rooms = async (...args) => {
      const rooms = await call("get_rooms", args);
      if (!Array.isArray(rooms)) throw new Error("Invalid get_rooms result");
      loaded.then(() => {
        if (!document.getElementById("room-rows") || document.styleSheets.length < 2) {
          fail("Missing UI markup or styles");
        } else {
          post({ smoke: "ready" });
        }
      });
      return rooms;
    };
  }
  Object.defineProperty(window, "pywebview", {
    value: Object.freeze({ api: Object.freeze(api) }),
  });
  window.addEventListener("DOMContentLoaded", () => window.dispatchEvent(new Event("pywebviewready")), { once: true });
})
