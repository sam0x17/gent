(() => {
  if (parent === window || parent !== top ||
      !/^gent-board:\/\/localhost\/[0-9a-f]{32}$/.test(location.href)) return;

  const root = document.documentElement;
  // At the end of the document a wheel gesture should continue in the host
  // list. Scrollable widgets within the board keep their authored behavior.
  root.style.setProperty('overscroll-behavior-y', 'auto', 'important');
  const range = document.createRange();
  const sizes = new ResizeObserver(schedule);
  let body, scheduled = false, contentChanged = false;
  let lastWidth, lastViewport, lastHeight, lastReport, lastNaturalBottom;
  let lastFrameWidth, previousReport, repeatedHeight;
  let lastFocus, lastHover;
  let viewportContribution = 0;

  function measure() {
    scheduled = false;
    if (!document.body) return;
    if (body !== document.body) {
      if (body) sizes.unobserve(body);
      body = document.body;
      sizes.observe(body);
    }

    // scrollHeight has a viewport-sized floor. The root border box includes
    // collapsed margins in standards mode and can shrink below the old height.
    const scrollport = document.compatMode === 'BackCompat' ? body : root;
    const viewport = innerHeight, width = scrollport.clientWidth;
    // A classic horizontal scrollbar occupies part of the frame's height.
    const scrollbarHeight = scrollport.scrollWidth > width ? Math.max(0, viewport - scrollport.clientHeight) : 0;
    const scroll = document.scrollingElement?.scrollHeight || 0;
    const rootBox = root.getBoundingClientRect();
    const bodyBox = body.getBoundingClientRect();
    const style = getComputedStyle(body);
    const quirksFloor = document.compatMode === 'BackCompat' && rootBox.height <= viewport;
    let bottom = quirksFloor ? bodyBox.top : rootBox.bottom + (parseFloat(getComputedStyle(root).marginBottom) || 0);
    // Use top-level boxes. A range across the entire document can include
    // text hidden by a closed disclosure or an intentionally clipped widget.
    for (const node of body.childNodes) {
      if (node.nodeType === Node.ELEMENT_NODE) {
        const box = node.getBoundingClientRect();
        if (box.height || box.width) {
          const margin = quirksFloor ? parseFloat(getComputedStyle(node).marginBottom) || 0 : 0;
          bottom = Math.max(bottom, box.bottom + margin);
        }
      } else if (quirksFloor && node.nodeType === Node.TEXT_NODE) {
        range.selectNodeContents(node);
        bottom = Math.max(bottom, range.getBoundingClientRect().bottom);
      }
    }
    if (quirksFloor) {
      bottom += (parseFloat(style.paddingBottom) || 0) + (parseFloat(style.borderBottomWidth) || 0) +
        (parseFloat(style.marginBottom) || 0);
    } else if (body.scrollHeight > body.clientHeight && style.overflowY === 'visible') {
      bottom = Math.max(bottom, bodyBox.top + body.clientTop + body.scrollHeight);
    }
    bottom += scrollY;
    const visibleHeight = viewport - scrollbarHeight;
    const height = Math.max(1, Math.ceil(bottom), scroll > visibleHeight ? scroll : 0);
    const naturalBottom = height === Math.ceil(bottom) ? bottom : null;

    // Static sandboxes can apply :focus and :hover without delivering script
    // events. Read the state that produced this layout before discounting it.
    const hoverPath = document.querySelectorAll(':hover');
    const hover = hoverPath.item(hoverPath.length - 1);
    const focus = document.activeElement;
    const interactionChanged = focus !== lastFocus || hover !== lastHover;
    lastFocus = focus;
    lastHover = hover;

    // With e.g. 100vh plus a footer, increasing the iframe height makes the
    // document grow again. Discount the observed effect of changing only the
    // viewport, so later footer edits report their own delta without ratcheting.
    const heightOnlyResize = width === lastWidth && viewport !== lastViewport;
    // An inverse vh layout can leave spare space. Refit it when a disclosure
    // changes the content independently of the frame.
    if (!heightOnlyResize && viewportContribution < 0 && height !== lastHeight &&
        (interactionChanged || contentChanged)) viewportContribution = 0;
    if (heightOnlyResize) {
      const delta = height - lastHeight;
      const viewportDelta = viewport - lastViewport;
      // A bounded vh chart can grow when its frame grows, but by less than the
      // space just added. Another pass reduces the remaining overflow.
      // Integer reports can hide subpixel progress. Allow for WebKit rounding
      // a box to a 1/64 px layout unit at each end of the measurement.
      const contentDelta = naturalBottom != null && lastNaturalBottom != null
        ? naturalBottom - lastNaturalBottom : delta;
      const converging = height > visibleHeight && delta > 0 && (delta < viewportDelta ||
        (delta === viewportDelta && contentDelta > 0 && viewportDelta - contentDelta > 2 / 64));
      // If shrinking the frame made the document taller, return to the side
      // that fits it before suppressing further resize feedback.
      const shrinkClipped = viewportDelta < 0 && delta > 0 && height > visibleHeight;
      if (!delta || converging || shrinkClipped || (interactionChanged && delta !== viewportDelta)) viewportContribution = 0;
      else if (!contentChanged || delta === viewportDelta) viewportContribution += delta;
    }
    let report = Math.max(1, height - viewportContribution + scrollbarHeight);
    if (innerWidth !== lastFrameWidth || contentChanged || interactionChanged) {
      previousReport = undefined;
      repeatedHeight = undefined;
    }
    // A disappearing vertical scrollbar can rewrap the board back to the
    // height that brought the scrollbar in. Keep the larger of that pair.
    if (width > lastWidth && viewport > lastViewport && viewport === lastReport &&
        report === previousReport && report < viewport) {
      repeatedHeight = report;
    }
    if (report === repeatedHeight && viewport === lastReport) report = viewport;
    else repeatedHeight = undefined;
    lastFrameWidth = innerWidth;
    lastWidth = width;
    lastViewport = viewport;
    lastHeight = height;
    lastNaturalBottom = naturalBottom;
    contentChanged = false;
    if (report !== lastReport) {
      previousReport = lastReport;
      lastReport = report;
      parent.postMessage({gentBoardHeight: report}, 'tauri://localhost');
    }
  }

  function schedule() {
    if (!scheduled) {
      scheduled = true;
      requestAnimationFrame(measure);
    }
  }

  function invalidate() {
    contentChanged = true;
    schedule();
  }

  sizes.observe(root);
  new MutationObserver(invalidate).observe(document, {subtree: true, childList: true, characterData: true, attributes: true});
  // CSS-only disclosures can change height while a previous resize is in flight.
  for (const event of ['focusin', 'focusout', 'pointerover', 'pointerout']) {
    document.addEventListener(event, invalidate, true);
  }
  window.addEventListener('resize', schedule);
  document.addEventListener('load', invalidate, true);
  document.fonts?.addEventListener('loadingdone', invalidate);
  measure();
})();
