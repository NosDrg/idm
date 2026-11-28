const NATIVE_HOST_NAME = "com.idm.native_host";
const MEDIA_EXTENSIONS = [".mp4", ".m3u8", ".webm", ".mkv", ".ts", ".mpd"];
const MEDIA_MIMES = [
  "video/mp4",
  "video/webm",
  "application/vnd.apple.mpegurl",
  "application/x-mpegurl",
  "audio/mpegurl"
];

let interceptEnabled = true;

chrome.storage.local.get(["interceptEnabled"], (res) => {
  if (typeof res.interceptEnabled === "boolean") {
    interceptEnabled = res.interceptEnabled;
  }
});

chrome.storage.onChanged.addListener((changes) => {
  if (changes.interceptEnabled) {
    interceptEnabled = changes.interceptEnabled.newValue;
  }
});

function sendNativeRequest(payload) {
  return new Promise((resolve) => {
    try {
      chrome.runtime.sendNativeMessage(NATIVE_HOST_NAME, payload, (response) => {
        if (chrome.runtime.lastError) {
          resolve({ status: "error", message: chrome.runtime.lastError.message });
        } else {
          resolve(response || { status: "ok" });
        }
      });
    } catch (err) {
      resolve({ status: "error", message: String(err) });
    }
  });
}

async function getCookieHeader(url) {
  try {
    const cookies = await chrome.cookies.getAll({ url });
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch (_) {
    return "";
  }
}

chrome.downloads.onCreated.addListener(async (item) => {
  const targetUrl = (item.finalUrl || item.url || "").trim();
  const isHttp = targetUrl.startsWith("http://") || targetUrl.startsWith("https://");
  if (!interceptEnabled || !isHttp) {
    return;
  }
  if (item.state && item.state !== "in_progress") {
    return;
  }

  try {
    await chrome.downloads.cancel(item.id);
    await chrome.downloads.erase({ id: item.id });
  } catch (_) {}

  const cookies = await getCookieHeader(targetUrl);
  const filename = item.filename ? item.filename.split(/[\\/]/).pop() : null;

  await sendNativeRequest({
    type: "intercept_download",
    url: targetUrl,
    filename: filename || null,
    referrer: item.referrer || null,
    cookies: cookies || null,
    user_agent: navigator.userAgent,
    headers: {}
  });
});

function isSniffableMedia(url, contentType) {
  const lowerUrl = url.toLowerCase().split("?")[0];
  if (MEDIA_EXTENSIONS.some((ext) => lowerUrl.endsWith(ext))) {
    return true;
  }
  if (contentType) {
    const lowerMime = contentType.toLowerCase();
    return MEDIA_MIMES.some((m) => lowerMime.includes(m));
  }
  return false;
}

chrome.webRequest.onHeadersReceived.addListener(
  (details) => {
    if (details.tabId < 0 || !details.url.startsWith("http")) {
      return;
    }
    let contentType = "";
    if (details.responseHeaders) {
      const hdr = details.responseHeaders.find((h) => h.name.toLowerCase() === "content-type");
      if (hdr && hdr.value) {
        contentType = hdr.value;
      }
    }
    if (!isSniffableMedia(details.url, contentType)) {
      return;
    }

    chrome.tabs.get(details.tabId, async (tab) => {
      const tabUrl = (tab && tab.url) ? tab.url : details.initiator || "";
      const mediaEntry = {
        tab_url: tabUrl,
        media_url: details.url,
        mime_type: contentType || "video/unknown",
        timestamp: Date.now()
      };

      chrome.storage.local.get(["sniffedMedia"], (data) => {
        const list = Array.isArray(data.sniffedMedia) ? data.sniffedMedia : [];
        if (!list.some((m) => m.media_url === mediaEntry.media_url)) {
          const updated = [mediaEntry, ...list].slice(0, 30);
          chrome.storage.local.set({ sniffedMedia: updated });
        }
      });

      await sendNativeRequest({
        type: "report_media_stream",
        tab_url: tabUrl,
        media_url: details.url,
        mime_type: contentType || "video/unknown",
        headers: {}
      });
    });
  },
  { urls: ["<all_urls>"] },
  ["responseHeaders"]
);

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg && msg.action === "native_rpc") {
    sendNativeRequest(msg.payload).then(sendResponse);
    return true;
  }
  if (msg && msg.action === "trigger_media_download") {
    getCookieHeader(msg.url).then((cookies) => {
      return sendNativeRequest({
        type: "intercept_download",
        url: msg.url,
        filename: msg.filename || null,
        referrer: msg.referrer || null,
        cookies: cookies || null,
        user_agent: navigator.userAgent,
        headers: {}
      });
    }).then(sendResponse);
    return true;
  }
  return false;
});
