// Shared by the trusted Desktop windows. Published dashboards own their CSS.
window.gentTheme = (() => {
  const system = matchMedia("(prefers-color-scheme: dark)");
  let mode = "system";
  function apply(value) {
    mode = value;
    const night = mode === "dark" || (mode === "system" && system.matches);
    document.documentElement.dataset.theme = night ? "dark" : "light";
    for (const image of document.querySelectorAll(".brand img,.about-identity img"))
      image.src = night ? "inkling-night.svg" : "inkling.svg";
    return night;
  }
  if (!document.body.classList.contains("desktop")) {
    system.addEventListener("change", () => apply(mode));
    window.addEventListener("gent-message", ({ detail }) => {
      if (detail?.appearance) apply(detail.appearance);
    });
  }
  apply(mode);
  return { apply, system };
})();
