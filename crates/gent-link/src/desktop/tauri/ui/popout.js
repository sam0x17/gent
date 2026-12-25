(() => {
  const {byId, notice, setupDashboardFullscreen} = window.gentUI;
  const dashboards = window.gentDashboards;
  const multi = document.body.classList.contains("grid-window");
  dashboards.mount(byId("dashboard-content"), multi ? {multi: true} : {single: true, header: byId("popout-info")});
  setupDashboardFullscreen();
  byId("close-dashboard").addEventListener("click", () => {
    window.gent.send({op: "close_dashboard_window"})
      .catch(() => notice("bridge-error", "Could not close dashboard window.", true));
  });
  window.addEventListener("gent-message", ({detail}) => {
    if (detail?.appearance) return;
    if (detail?.dashboard_invalidated) {
      // Retire the iframe and outstanding controls before the new scoped read.
      dashboards.visible(false);
      dashboards.visible(true);
    } else if (detail && !("dashboard_fullscreen" in detail)) {
      if (multi && detail.grid_name) byId("popout-info").textContent = detail.grid_name;
      dashboards.receive(detail);
    }
  });
  window.gent.ready().then(() => dashboards.visible(true))
    .catch(() => notice("bridge-error", "Could not connect to Gent Desktop.", true));
})();
