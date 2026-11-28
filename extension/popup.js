const hostDot = document.getElementById("host-dot");
const hostStatus = document.getElementById("host-status");
const toggleIntercept = document.getElementById("toggle-intercept");
const mediaList = document.getElementById("media-list");

chrome.storage.local.get(["interceptEnabled", "sniffedMedia"], (data) => {
  if (typeof data.interceptEnabled === "boolean") {
    toggleIntercept.checked = data.interceptEnabled;
  }
  renderMediaList(Array.isArray(data.sniffedMedia) ? data.sniffedMedia : []);
});

toggleIntercept.addEventListener("change", () => {
  chrome.storage.local.set({ interceptEnabled: toggleIntercept.checked });
});

chrome.runtime.sendMessage({ action: "native_rpc", payload: { type: "ping" } }, (resp) => {
  if (resp && resp.status === "pong") {
    hostDot.classList.add("online");
    hostStatus.textContent = "IDM Core Connected";
  } else {
    hostDot.classList.remove("online");
    hostStatus.textContent = "Host Offline";
  }
});

function renderMediaList(items) {
  mediaList.innerHTML = "";
  if (items.length === 0) {
    mediaList.textContent = "No streams detected on recent tabs.";
    return;
  }
  for (const entry of items.slice(0, 10)) {
    const row = document.createElement("div");
    row.className = "item";

    const label = document.createElement("div");
    label.className = "item-url";
    label.title = entry.media_url;
    label.textContent = entry.media_url.split("/").pop().split("?")[0] || entry.media_url;

    const btn = document.createElement("button");
    btn.textContent = "Download";
    btn.addEventListener("click", () => {
      btn.disabled = true;
      btn.textContent = "Sent";
      chrome.runtime.sendMessage({
        action: "trigger_media_download",
        url: entry.media_url,
        referrer: entry.tab_url
      });
    });

    row.appendChild(label);
    row.appendChild(btn);
    mediaList.appendChild(row);
  }
}
