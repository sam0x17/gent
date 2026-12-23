// A compact view is a bounded, declarative part of one HTML revision.
// Never parse an agent document into the shell or run its scripts here.
window.gentCompact = (() => {
  const { el, button } = window.gentUI;
  const { icon } = window.gentIcons;
  function summary(board) {
    const html = board.html;
    if (typeof html !== "string") return;
    const marker = "<!--gent-compact:";
    const start = html.indexOf(marker);
    if (start < 0) return;
    const end = html.indexOf("-->", start);
    if (end < 0 || end - start > 4096) return;
    const label = (s) => typeof s === "string" && s.length <= 96 && !!s.trim();
    try {
      const {
        label: title,
        value,
        series = [],
        facts = [],
      } = JSON.parse(html.slice(start + marker.length, end));
      if (
        !label(title) ||
        !label(value) ||
        !Array.isArray(series) ||
        series.length > 120 ||
        !series.every((n) => Number.isFinite(n) && Math.abs(n) <= 1e100) ||
        !Array.isArray(facts) ||
        facts.length > 4 ||
        !facts.every((pair) => Array.isArray(pair) && pair.length === 2 && pair.every(label))
      )
        return;
      return { title, value, series, facts };
    } catch {
      return;
    }
  }
  function plot(values) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 240 88");
    svg.setAttribute("aria-label", "Trend from " + values[0] + " to " + values.at(-1));
    svg.setAttribute("role", "img");
    const low = Math.min(...values),
      range = Math.max(...values) - low;
    const points = values.map((n, i) => [
      3 + (i * 234) / (values.length - 1),
      range ? 80 - ((n - low) / range) * 72 : 44,
    ]);
    for (const [shape, path] of [
      ["polygon", [[3, 88], ...points, [237, 88]]],
      ["polyline", points],
    ]) {
      const line = document.createElementNS(ns, shape);
      line.setAttribute("points", path.join(" "));
      svg.append(line);
    }
    return svg;
  }
  function age(row) {
    if (!(row.updated_at > 0)) return "Revision " + row.revision;
    const s = Math.max(0, Date.now() / 1000 - row.updated_at);
    return s < 60
      ? "Just now"
      : s < 3600
        ? Math.floor(s / 60) + "m ago"
        : s < 86400
          ? Math.floor(s / 3600) + "h ago"
          : Math.floor(s / 86400) + "d ago";
  }
  function render(row, open) {
    const card = el("section", null, "compact-board");
    const info = summary(row.board);
    card.append(el("h3", row.board.title), el("small", row.chat + " · " + age(row), "muted"));
    if (info) {
      card.append(el("div", info.title, "muted"), el("strong", info.value));
      if (info.series.length > 1) card.append(plot(info.series));
      for (const [label, value] of info.facts) {
        const pair = el("div", null, "card-line");
        pair.append(el("span", label, "muted"), el("span", value));
        card.append(pair);
      }
    }
    const full = button("Open dashboard", () => open(row.agent));
    full.append(icon("arrow-up-right", 15));
    card.append(full);
    return card;
  }
  return { render, age, summary, plot };
})();
