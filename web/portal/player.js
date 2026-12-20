"use strict";
const select = document.querySelector("#channel");
const video = document.querySelector("video");
const status = document.querySelector("#status");
const catalogError = document.querySelector("#catalog-unavailable");
const retry = document.querySelector("#retry");
const POLL_INTERVAL_MS = 15000;
const RECONNECT_DELAY_MS = 3500;
const requested = () => new URL(location.href).searchParams.get("channel");

let player;
let reconnectTimer;
let catalogTimer;
let active = null;
let version = 0;
let intent = false;
let resumeOnCanPlay = false;
let catalogRequest = 0;
let channels = [];

function channelName(id) {
  const channel = channels.find((candidate) => candidate.id === id);
  return channel ? channel.name : id;
}

function tune(id, resume = false) {
  clearTimeout(reconnectTimer);
  reconnectTimer = undefined;
  const v = ++version;
  if (player) player.destroy();
  player = undefined;
  active = id;
  video.hidden = id === null;
  video.removeAttribute("src");
  video.load();
  intent = resume;
  resumeOnCanPlay = resume;
  if (id === null) return;
  select.value = id;
  status.hidden = false;
  const url = "./" + encodeURIComponent(id) + "/live.m3u8";
  status.textContent = "Connecting to " + channelName(id) + "…";
  if (window.Hls && Hls.isSupported()) {
    player = new Hls();
    player.on(Hls.Events.ERROR, (_, data) => { if (data.fatal && v === version) reconnect(); });
    player.loadSource(url);
    player.attachMedia(video);
  } else if (video.canPlayType("application/vnd.apple.mpegurl")) {
    video.src = url;
  } else {
    video.hidden = true;
    status.textContent = "This browser cannot play the station’s live video.";
  }
}

function reconnect() {
  if (active === null) return;
  status.hidden = false;
  status.textContent = "Waiting for the channel to reconnect…";
  clearTimeout(reconnectTimer);
  const v = version;
  reconnectTimer = setTimeout(() => { if (v === version) tune(active, intent); }, RECONNECT_DELAY_MS);
}

video.addEventListener("error", reconnect);
video.addEventListener("play", () => { if (active !== null) intent = true; });
video.addEventListener("pause", () => {
  if (active !== null && video.readyState >= 1 && !video.error) intent = false;
});
video.addEventListener("playing", () => {
  if (active !== null) status.textContent = channelName(active) || "";
});
video.addEventListener("canplay", () => {
  if (active === null) return;
  const v = version;
  if (resumeOnCanPlay) {
    resumeOnCanPlay = false;
    video.play().catch(() => {
      if (v === version && active !== null && video.paused) {
        status.textContent = "Press play to watch " + channelName(active) + ".";
      }
    });
  } else if (video.paused) {
    status.textContent = "Press play to watch " + channelName(active) + ".";
  }
});

select.addEventListener("change", () => {
  if (!select.value) return;
  catalogRequest += 1;
  const url = new URL(location.href);
  url.searchParams.set("channel", select.value);
  history.pushState({}, "", url);
  tune(select.value);
});

function showCatalogUnavailable() {
  catalogError.hidden = false;
  if (active !== null) return;
  video.hidden = true;
  status.hidden = true;
}

function applyChannels(nextChannels, routeChannel) {
  channels = nextChannels;
  catalogError.hidden = true;
  status.hidden = false;
  select.replaceChildren(...channels.map((channel) => new Option(channel.name, channel.id)));

  if (!channels.length) {
    select.disabled = true;
    select.selectedIndex = -1;
    if (active !== null) tune(null);
    video.hidden = true;
    status.textContent = "No channels are on air right now.";
    return;
  }

  select.disabled = false;
  reconcileRoute(routeChannel);
}

function reconcileRoute(routeChannel) {
  status.hidden = false;
  const target = routeChannel === null ? channels[0].id : routeChannel;
  if (channels.some((channel) => channel.id === target)) {
    select.value = target;
    if (target !== active) tune(target);
    return;
  }

  select.selectedIndex = -1;
  if (active !== null) tune(null);
  video.hidden = true;
  status.textContent = "This channel is unavailable. Choose another channel.";
}

function scheduleCatalogRefresh() {
  clearTimeout(catalogTimer);
  catalogTimer = setTimeout(() => { void refreshCatalog(); }, POLL_INTERVAL_MS);
}

async function refreshCatalog() {
  clearTimeout(catalogTimer);
  const request = ++catalogRequest;
  const routeChannel = requested();
  scheduleCatalogRefresh();
  try {
    const response = await fetch("./channels.json", {cache:"no-store"});
    if (!response.ok) throw Error("channel list unavailable");
    const nextChannels = await response.json();
    if (
      !Array.isArray(nextChannels) ||
      !nextChannels.every((channel) => channel && typeof channel.id === "string" && typeof channel.name === "string")
    ) {
      throw Error("invalid channel list");
    }
    if (request !== catalogRequest || requested() !== routeChannel) return;
    applyChannels(nextChannels, routeChannel);
  } catch {
    if (request !== catalogRequest || requested() !== routeChannel) return;
    showCatalogUnavailable();
  }
}

retry.addEventListener("click", () => { void refreshCatalog(); });
window.addEventListener("popstate", () => {
  if (channels.length) reconcileRoute(requested());
  void refreshCatalog();
});
void refreshCatalog();
