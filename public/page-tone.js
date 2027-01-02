// Before the first paint: a light-theme page must not start on the dark page colour (lib/page-tone.ts takes over).
// A file of its own because the content security policy allows no inline script.
(function () {
  try {
    var theme = localStorage.getItem("burrata.page-theme.v1");
    var printTheme;
    try { printTheme = JSON.parse(localStorage.getItem("burrata.print-theme.v1")); } catch (error) { /* invalid preference */ }
    var colour;
    var preset = printTheme && printTheme.preset;
    if (preset !== "rave" && preset !== "rave-dark" && preset !== "okabe-ito" && preset !== "monochrome" && preset !== "monochrome-dark") {
      preset = printTheme && (printTheme.rave === "rave" || printTheme.rave === "rave-dark") ? printTheme.rave : null;
    }
    function prefersLight() {
      return theme === "light" || theme === "system" && typeof matchMedia === "function" && matchMedia("(prefers-color-scheme: light)").matches;
    }
    if (printTheme && printTheme.enabled === true) {
      colour = printTheme.palette === "rose" ? "#ffdce6" : printTheme.palette === "blue" ? "#d9edff" : "#fff2ad";
    } else if (preset === "rave" || preset === "rave-dark") {
      var dark = preset === "rave-dark";
      colour = dark ? "#000000" : "#fbe53a";
      document.documentElement.style.colorScheme = dark ? "dark" : "light";
    } else if (preset === "okabe-ito") {
      var light = prefersLight();
      colour = light ? "#f7f7f5" : "#141414";
      document.documentElement.style.colorScheme = light ? "light" : "dark";
    } else if (preset === "monochrome" || preset === "monochrome-dark") {
      var darkMono = preset === "monochrome-dark";
      colour = darkMono ? "#121212" : "#f5f5f5";
      document.documentElement.style.colorScheme = darkMono ? "dark" : "light";
    } else if (prefersLight()) {
      colour = "#f2f5ef";
    }
    if (!colour) return;
    document.documentElement.style.backgroundColor = colour;
    document.querySelector('meta[name="theme-color"]').setAttribute("content", colour);
  } catch (error) { /* no storage: the dark default stays */ }
})();
