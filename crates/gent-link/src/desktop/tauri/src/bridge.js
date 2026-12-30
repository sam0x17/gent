(() => {
  const file = '__GENT_SHELL_FILE__';
  if (window !== window.top || location.protocol !== 'tauri:' ||
      location.host !== 'localhost' || location.search ||
      !(location.pathname === '/' + file || (file === 'index.html' && location.pathname === '/'))) return;
  const key = '__GENT_SHELL_KEY__';
  const call = (action, value = null) =>
    window.__TAURI_INTERNALS__.invoke('gent_bridge', {key, action, value});
  Object.defineProperty(window, 'gent', { value: Object.freeze({
    showPreparedTray: requestId => call('show_prepared_tray', requestId),
    retryTray: requestId => call('retry_tray', requestId),
    closeTray: () => call('close_tray'),
    setDashboardFullscreen: enabled => call('dashboard_fullscreen', enabled),
    setDashboardReordering: active => call('dashboard_reordering', active),
    openDashboard: (agent, fullscreen) => call('open_dashboard', [agent, fullscreen]),
    displays: () => call("displays").then(JSON.parse),
    openView: (id, grid, fullscreen, display) => call("open_view", [id, grid, fullscreen, display]),
    openDesktop: () => call('open_desktop'),
    startTrayMove: () => call('start_tray_move'),
    startTrayResize: edge => call('start_tray_resize', edge),
    resizeTrayBy: (dx, dy) => call('resize_tray_by', [dx, dy]),
    ready: () => call('ready'),
    hourCycle: () => call('hour_cycle'),
    notificationAccess: __GENT_APPKIT__ ? mode => call("notification_access", mode) : null,
    editMenu: __GENT_APPKIT__ ? mode => call('edit_menu', mode) : null,
    privateViewerKey: (id, expires) => call("private_viewer_key", [id, expires]),
    openPrivateValue: (id, armor) => call("open_private_value", [id, armor]),
    sealEntry: (recipient, input) => call("seal_entry", [recipient, input]),
    send: value => call('send', value),
    open: url => call('open', url),
    openMessageLink: url => call('open_message_link', url),
    board: (html, interactive = false) => window.__TAURI_INTERNALS__.invoke('gent_board', {key, value: {html, interactive}}),
    releaseBoard: url => call('release_board', url)
  }) });
})();
