function reportAltState(altPressed) {
  try {
    chrome.runtime.sendMessage({
      action: "update_alt_key",
      altPressed: Boolean(altPressed)
    });
  } catch (_) {}
}

window.addEventListener("keydown", (e) => {
  if (e.key === "Alt" || e.altKey) {
    reportAltState(true);
  }
}, true);

window.addEventListener("keyup", (e) => {
  if (e.key === "Alt" || !e.altKey) {
    reportAltState(false);
  }
}, true);

window.addEventListener("mousedown", (e) => {
  reportAltState(e.altKey);
}, true);

window.addEventListener("blur", () => {
  reportAltState(false);
});
