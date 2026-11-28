const hostDot = document.getElementById("host-dot");
const hostStatus = document.getElementById("host-status");
const toggleIntercept = document.getElementById("toggle-intercept");
const mediaList = document.getElementById("media-list");
const minSizeInput = document.getElementById("min-size-kb");
const blacklistInput = document.getElementById("domain-blacklist");

chrome.storage.local.get(
  ["interceptEnabled", "sniffedMedia", "minFileSizeKb", "domainBlacklist"],
  (data) => {
    if (typeof data.interceptEnabled === "boolean") {
      toggleIntercept.checked = data.interceptEnabled;
    }
    if (typeof data.minFileSizeKb === "number") {
      minSizeInput.value = String(data.minFileSizeKb);
    }
    if (typeof data.domainBlacklist === "string") {
      blacklistInput.value = data.domainBlacklist;
    }
    const fallback = Array.isArray(data.sniffedMedia) ? data.sniffedMedia : [];
    loadActiveTabStreams(fallback);
  }
);

function loadActiveTabStreams(fallback) {
  chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
    const activeTab = tabs && tabs[0];
    if (!activeTab || typeof activeTab.id !== "number") {
      renderMediaList(fallback);
      return;
    }
    chrome.runtime.sendMessage({ action: "get_tab_media", tabId: activeTab.id }, (resp) => {
      const items = (resp && Array.isArray(resp.items) && resp.items.length > 0)
        ? resp.items
        : fallback.filter((m) => !m.tab_id || m.tab_id === activeTab.id);
      renderMediaList(items.slice(0, 15));
    });
  });
}

toggleIntercept.addEventListener("change", () => {
  chrome.storage.local.set({ interceptEnabled: toggleIntercept.checked });
});

minSizeInput.addEventListener("change", () => {
  const val = Math.max(0, parseInt(minSizeInput.value, 10) || 0);
  minSizeInput.value = String(val);
  chrome.storage.local.set({ minFileSizeKb: val });
});

blacklistInput.addEventListener("change", () => {
  chrome.storage.local.set({ domainBlacklist: blacklistInput.value });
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

function formatBytes(bytes) {
  if (typeof bytes !== "number" || bytes <= 0) {
    return "";
  }
  const mb = bytes / (1024 * 1024);
  if (mb >= 1) {
    return `${mb.toFixed(1)} MB`;
  }
  return `${(bytes / 1024).toFixed(0)} KB`;
}

function renderMediaList(items) {
  mediaList.innerHTML = "";
  if (items.length === 0) {
    mediaList.textContent = "No streams detected on recent tabs.";
    return;
  }
  for (const entry of items.slice(0, 15)) {
    const row = document.createElement("div");
    row.className = "item";

    const label = document.createElement("div");
    label.className = "item-url";
    label.title = entry.media_url;
    const baseName = entry.media_url.split("/").pop().split("?")[0] || entry.media_url;
    const tag = entry.tag || "[Video]";
    const sizeText = formatBytes(entry.size_bytes);
    label.textContent = sizeText ? `${tag} ${baseName} (${sizeText})` : `${tag} ${baseName}`;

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
