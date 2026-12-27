// The window an iOS home-screen app opens to save a file (see save_window.rs). It does all the waiting itself: iOS may
// stop the app's page as long as this window covers it. Everything from the address is only ever shown as text.
"use strict";
(function () {
  var given = new URLSearchParams(location.hash.slice(1));
  var ticket = given.get("ticket") || "";
  var zip = given.get("kind") === "zip";
  var el = function (id) { return document.getElementById(id); };
  var pause = function (ms) { return new Promise(function (done) { setTimeout(done, ms); }); };
  var AGAIN = 500, UNASKED = 180, UNREACHABLE = 60;
  var WORDS = {
    BUSY: "The server is busy with other downloads.",
    LOOKUP_TIMEOUT: "Finding this song is taking longer than usual.",
    RATE_LIMITED: "Too many requests in a short time. Wait a moment.",
    TOO_LARGE: "This song is too large to prepare for download.",
    LIVE_SOURCE: "A live station cannot be downloaded.",
    SOURCE_UNAVAILABLE: "No source was found for this song.",
    TOKEN_SCOPE_DENIED: "The host does not allow downloading this song.",
    GUEST_SHARING_CLOSED: "Sharing is closed right now.",
    LINK_EXPIRED: "This took too long.",
    ZIP_GONE: "This zip file is no longer there.",
    UNREACHABLE: "Burrata cannot be reached.",
    NO_ANSWER: "Burrata did not say what to save."
  };

  function show(title, note, help) {
    el("title").textContent = title;
    el("note").textContent = note || "";
    el("help").textContent = help || "";
  }
  function fail(error) {
    document.body.className = "failed";
    el("busy").hidden = true;
    el("save").hidden = true;
    var own = error && error.own && error.message;
    show(zip ? "The zip file could not be saved" : "The song could not be saved",
      own || WORDS[error && error.code] || "Something went wrong on the server.", "Tap X to go back, then try again.");
  }
  function refusal(code, message, own) { return { code: code, message: message, own: own }; }

  // A phone that wakes up has no network for a moment.
  async function ask(url) {
    for (var tries = 0; ; tries++) {
      try {
        var response = await fetch(url, { cache: "no-store", credentials: "omit" });
        // A long preparation starts its answer early, so only the JSON tells whether it worked.
        var answer = JSON.parse(await response.text());
        if (!response.ok || answer.error && answer.state === undefined) throw refusal((answer.error || {}).code || "FAILED");
        return answer;
      } catch (failure) {
        if (failure && failure.code && !(failure instanceof Error)) throw failure;
        if (tries >= UNREACHABLE) throw refusal("UNREACHABLE");
        await pause(1000);
      }
    }
  }

  async function made() {
    for (var unasked = 0; ;) {
      var answer = await ask("/v1/save-window/" + encodeURIComponent(ticket));
      if (answer.state === "ready") return answer;
      // The server's sentences about zip files are written for people.
      if (answer.state === "failed") throw refusal(answer.error.code, answer.error.message, answer.error.shown);
      if (answer.state === "running") el("title").textContent = "Preparing the zip file: " + answer.done + " of " + answer.total + " songs";
      else if (++unasked > UNASKED) throw refusal("NO_ANSWER");
      await pause(AGAIN);
    }
  }

  // The file itself; only after its link was asked and will not answer with an error.
  function save(link) {
    var anchor = document.createElement("a");
    anchor.href = link;
    anchor.download = "";
    anchor.hidden = true;
    document.body.append(anchor);
    anchor.click();
    anchor.remove();
  }

  async function run() {
    show(zip ? "Preparing the zip file…" : "Preparing your song…");
    el("name").textContent = (given.get("name") || "").slice(0, 300);
    var opened = Date.now();
    if (!/^[0-9a-f]{32}$/.test(ticket)) throw refusal("NO_ANSWER");
    var answer = await made();
    var link = answer.downloadUrl;
    if (!/^\/v1\/stream\/[^/?#]+\/download\?/.test(link)) throw refusal("FAILED");
    await ask(link + "&prepare=1");
    // iOS does nothing with a download in a window that has only just opened.
    await pause(Math.max(0, 700 - (Date.now() - opened)));
    var again = el("save"), busy = false;
    again.onclick = function (event) {
      event.preventDefault();
      if (busy) return;
      busy = true;
      ask(link + "&prepare=1").then(function () { save(link); }).catch(fail).then(function () { busy = false; });
    };
    el("busy").hidden = true;
    again.hidden = false;
    show(zip ? "Saving your zip file" : "Saving your song",
      answer.failed ? answer.failed + " of " + answer.total + " songs could not be added; the list is in the file." : "",
      "Tap More, then Save to Files. X at the top goes back to Burrata.");
    save(link);
  }
  run().catch(fail);
})();
