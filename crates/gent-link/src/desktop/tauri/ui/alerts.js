// No inbox contents or device key are stored by the worker.
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(
    (async () => {
      const windows = await clients.matchAll({ type: "window", includeUncontrolled: true });
      if (!windows.length) return clients.openWindow("/");
      const client = await windows[0].focus();
      client.postMessage(event.notification.data);
    })(),
  );
});
