// Before the first paint: a light-theme page must not start on the dark page colour (lib/page-tone.ts takes over).
// A file of its own because the content security policy allows no inline script.
(function () {
  try {
    var theme = localStorage.getItem("burrata.page-theme.v1");
    if (theme !== "light" && !(theme === "system" && matchMedia("(prefers-color-scheme: light)").matches)) return;
    document.documentElement.style.backgroundColor = "#f6f8f4";
    document.querySelector('meta[name="theme-color"]').setAttribute("content", "#f6f8f4");
  } catch (error) { /* no storage: the dark default stays */ }
})();
