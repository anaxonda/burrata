// Before the first paint: a light-theme page must not start on the dark page colour (lib/page-tone.ts takes over).
// A file of its own because the content security policy allows no inline script.
(function () {
  try {
    var theme = localStorage.getItem("burrata.page-theme.v1");
    var printTheme;
    try { printTheme = JSON.parse(localStorage.getItem("burrata.print-theme.v1")); } catch (error) { /* invalid preference */ }
    var colour;
    if (printTheme && printTheme.enabled === true) {
      colour = printTheme.palette === "rose" ? "#ffdce6" : printTheme.palette === "blue" ? "#d9edff" : "#fff2ad";
    } else if (printTheme && (printTheme.rave === "rave" || printTheme.rave === "rave-dark")) {
      var dark = printTheme.rave === "rave-dark";
      colour = dark ? "#000000" : "#ffe94d";
      document.documentElement.style.colorScheme = dark ? "dark" : "light";
    } else if (theme === "light" || theme === "system" && matchMedia("(prefers-color-scheme: light)").matches) {
      colour = "#f6f8f4";
    }
    if (!colour) return;
    document.documentElement.style.backgroundColor = colour;
    document.querySelector('meta[name="theme-color"]').setAttribute("content", colour);
  } catch (error) { /* no storage: the dark default stays */ }
})();
