const NATIVE_HOST_NAME = "com.idm.native_host";
const MEDIA_EXTENSIONS = [".mp4", ".m3u8", ".webm", ".mkv", ".ts", ".mpd", ".m4a", ".aac", ".mp3"];
const PLAYLIST_EXTENSIONS = [".m3u8", ".mpd"];
const MEDIA_MIMES = [
  "video/",
  "audio/",
  "application/vnd.apple.mpegurl",
  "application/x-mpegurl",
  "application/dash+xml"
];
const RANGE_QUERY_KEYS = new Set(["bytestart", "byteend", "range", "sq", "rn", "rbuf"]);
const MIN_MEDIA_SIZE_BYTES = 100 * 1024;
const MAX_STREAMS_PER_TAB = 15;
const ALT_BYPASS_WINDOW_MS = 3500;

let interceptEnabled = true;
let minFileSizeKb = 500;
let domainBlacklist = [];
let lastAltPressedAt = 0;
let isAltCurrentlyHeld = false;
const tabMediaMap = new Map();

function parseBlacklist(rawText) {
  if (typeof rawText !== "string") {
    return [];
  }
  return rawText
    .split(/[\n,]+/)
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean);
}

chrome.storage.local.get(["interceptEnabled", "minFileSizeKb", "domainBlacklist"], (res) => {
  if (typeof res.interceptEnabled === "boolean") {
    interceptEnabled = res.interceptEnabled;
  }
  if (typeof res.minFileSizeKb === "number" && res.minFileSizeKb >= 0) {
    minFileSizeKb = res.minFileSizeKb;
  }
  if (typeof res.domainBlacklist === "string") {
    domainBlacklist = parseBlacklist(res.domainBlacklist);
  }
});

chrome.storage.onChanged.addListener((changes) => {
  if (changes.interceptEnabled) {
    interceptEnabled = changes.interceptEnabled.newValue;
  }
  if (changes.minFileSizeKb && typeof changes.minFileSizeKb.newValue === "number") {
    minFileSizeKb = changes.minFileSizeKb.newValue;
  }
  if (changes.domainBlacklist) {
    domainBlacklist = parseBlacklist(changes.domainBlacklist.newValue || "");
  }
});

chrome.tabs.onRemoved.addListener((tabId) => {
  tabMediaMap.delete(tabId);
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

function isDomainBlacklisted(urlStr) {
  if (domainBlacklist.length === 0) {
    return false;
  }
  try {
    const host = new URL(urlStr).hostname.toLowerCase();
    return domainBlacklist.some((d) => host === d || host.endsWith(`.${d}`));
  } catch (_) {
    return false;
  }
}

function shouldSkipBySmartFilters(item, targetUrl) {
  if (isAltCurrentlyHeld || (Date.now() - lastAltPressedAt) < ALT_BYPASS_WINDOW_MS) {
    return true;
  }
  if (isDomainBlacklisted(targetUrl) || (item.referrer && isDomainBlacklisted(item.referrer))) {
    return true;
  }
  const knownSize = typeof item.fileSize === "number" ? item.fileSize : (item.totalBytes || 0);
  if (knownSize > 0 && minFileSizeKb > 0 && knownSize < minFileSizeKb * 1024) {
    return true;
  }
  return false;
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
  if (shouldSkipBySmartFilters(item, targetUrl)) {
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

function normalizeMediaUrl(rawUrl) {
  try {
    const parsed = new URL(rawUrl);
    for (const key of Array.from(parsed.searchParams.keys())) {
      if (RANGE_QUERY_KEYS.has(key.toLowerCase())) {
        parsed.searchParams.delete(key);
      }
    }
    return parsed.toString();
  } catch (_) {
    return rawUrl;
  }
}

function isPlaylistUrlOrMime(url, contentType) {
  const cleanPath = url.toLowerCase().split("?")[0];
  if (PLAYLIST_EXTENSIONS.some((ext) => cleanPath.endsWith(ext))) {
    return true;
  }
  const lowerMime = (contentType || "").toLowerCase();
  return lowerMime.includes("mpegurl") || lowerMime.includes("dash+xml");
}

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

function classifyMediaTag(url, contentType) {
  if (isPlaylistUrlOrMime(url, contentType)) {
    return "[HLS]";
  }
  const lowerUrl = url.toLowerCase().split("?")[0];
  const lowerMime = (contentType || "").toLowerCase();
  if (lowerMime.startsWith("audio/") || [".m4a", ".aac", ".mp3"].some((e) => lowerUrl.endsWith(e))) {
    return "[Audio]";
  }
  if (lowerMime.includes("mp4") || lowerUrl.endsWith(".mp4")) {
    return "[MP4]";
  }
  return "[Video]";
}

function extractHeaderValue(headers, targetName) {
  if (!Array.isArray(headers)) {
    return "";
  }
  const found = headers.find((h) => h.name && h.name.toLowerCase() === targetName);
  return (found && found.value) ? found.value : "";
}

function parseTotalBytes(headers) {
  const cr = extractHeaderValue(headers, "content-range");
  if (cr && cr.includes("/")) {
    const totalPart = parseInt(cr.split("/").pop(), 10);
    if (!Number.isNaN(totalPart) && totalPart > 0) {
      return totalPart;
    }
  }
  const cl = parseInt(extractHeaderValue(headers, "content-length"), 10);
  return (!Number.isNaN(cl) && cl > 0) ? cl : null;
}

function upsertTabStream(tabId, entry) {
  let tabMap = tabMediaMap.get(tabId);
  if (!tabMap) {
    tabMap = new Map();
    tabMediaMap.set(tabId, tabMap);
  }
  const existing = tabMap.get(entry.media_url);
  if (existing && existing.size_bytes && !entry.size_bytes) {
    entry.size_bytes = existing.size_bytes;
  }
  tabMap.delete(entry.media_url);
  tabMap.set(entry.media_url, entry);

  while (tabMap.size > MAX_STREAMS_PER_TAB) {
    const oldestKey = tabMap.keys().next().value;
    tabMap.delete(oldestKey);
  }

  const flattened = [];
  for (const map of tabMediaMap.values()) {
    for (const item of Array.from(map.values()).reverse()) {
      flattened.push(item);
    }
  }
  flattened.sort((a, b) => b.timestamp - a.timestamp);
  chrome.storage.local.set({ sniffedMedia: flattened.slice(0, 30) });
}

chrome.webRequest.onHeadersReceived.addListener(
  (details) => {
    if (details.tabId < 0 || !details.url.startsWith("http")) {
      return;
    }
    const contentType = extractHeaderValue(details.responseHeaders, "content-type");
    if (!isSniffableMedia(details.url, contentType)) {
      return;
    }

    const isPlaylist = isPlaylistUrlOrMime(details.url, contentType);
    const sizeBytes = parseTotalBytes(details.responseHeaders);
    if (!isPlaylist && sizeBytes !== null && sizeBytes < MIN_MEDIA_SIZE_BYTES) {
      return;
    }

    const cleanUrl = normalizeMediaUrl(details.url);
    const tag = classifyMediaTag(cleanUrl, contentType);

    chrome.tabs.get(details.tabId, async (tab) => {
      const tabUrl = (tab && tab.url) ? tab.url : details.initiator || "";
      const mediaEntry = {
        tab_id: details.tabId,
        tab_url: tabUrl,
        media_url: cleanUrl,
        mime_type: contentType || "video/unknown",
        tag,
        size_bytes: sizeBytes,
        timestamp: Date.now()
      };

      upsertTabStream(details.tabId, mediaEntry);

      await sendNativeRequest({
        type: "report_media_stream",
        tab_url: tabUrl,
        media_url: cleanUrl,
        mime_type: contentType || "video/unknown",
        headers: {}
      });
    });
  },
  { urls: ["<all_urls>"] },
  ["responseHeaders"]
);

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg && msg.action === "update_alt_key") {
    isAltCurrentlyHeld = Boolean(msg.altPressed);
    if (isAltCurrentlyHeld) {
      lastAltPressedAt = Date.now();
    }
    return false;
  }
  if (msg && msg.action === "native_rpc") {
    sendNativeRequest(msg.payload).then(sendResponse);
    return true;
  }
  if (msg && msg.action === "get_tab_media") {
    const tabMap = tabMediaMap.get(msg.tabId);
    const list = tabMap ? Array.from(tabMap.values()).reverse() : [];
    sendResponse({ items: list });
    return false;
  }
  if (msg && msg.action === "trigger_media_download") {
    const cleanUrl = normalizeMediaUrl(msg.url);
    getCookieHeader(cleanUrl).then((cookies) => {
      return sendNativeRequest({
        type: "intercept_download",
        url: cleanUrl,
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
