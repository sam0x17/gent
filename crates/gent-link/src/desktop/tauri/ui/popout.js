(() => {
  const {byId, notice, setupDashboardFullscreen} = window.gentUI;
  const dashboards = window.gentDashboards;
  dashboards.mount(byId("dashboard-content"), {single: true, header: byId("popout-info")});
  setupDashboardFullscreen();
  byId("close-dashboard").addEventListener("click", () => {
    window.gent.send({op: "close_dashboard_window"})
      .catch(() => notice("bridge-error", "Could not close dashboard window.", true));
  });
  window.addEventListener("gent-message", ({detail}) => {
    if (detail?.dashboard_invalidated) {
      // Retire the iframe and outstanding controls before the new scoped read.
      dashboards.visible(false);
      dashboards.visible(true);
    } else if (detail && !("dashboard_fullscreen" in detail)) {
      dashboards.receive(detail);
    }
  });
  window.gent.ready().then(() => dashboards.visible(true))
    .catch(() => notice("bridge-error", "Could not connect to Gent Desktop.", true));
})();
