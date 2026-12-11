"use strict";

/* ------------------------------------------------------------------ *
 * TeraPlay frontend — no framework, no trackers, no ads.
 * ------------------------------------------------------------------ */

const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));

const els = {
  views: { home: $("#view-home"), library: $("#view-library") },
  navlinks: $$(".navlink"),
  form: $("#link-form"),
  input: $("#link-input"),
  openBtn: $("#open-btn"),
  alert: $("#alert"),
  results: $("#results"),
  resultTitle: $("#result-title"),
  resultMeta: $("#result-meta"),
  back: $("#back-btn"),
  downloadAll: $("#download-all"),
  crumbs: $("#crumbs"),
  grid: $("#file-grid"),
  empty: $("#empty"),
  libraryList: $("#library-list"),
  libraryEmpty: $("#library-empty"),
  clearLibrary: $("#clear-library"),
  tabs: $$(".tab[data-tab]"),
  player: $("#player"),
  video: $("#video"),
  playerTitle: $("#player-title"),
  playerStatus: $("#player-status"),
  playerDownload: $("#player-download"),
  pip: $("#pip"),
  theater: $("#theater"),
  toast: $("#toast"),
};

const state = {
  share: null,
  stack: [],
  files: [],
  tab: "history",
  history: readStore("teraplay.history", []),
  bookmarks: readStore("teraplay.bookmarks", []),
};

let hlsPlayer = null;

function readStore(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : fallback;
  } catch {
    return fallback;
  }
}

function writeStore(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    /* storage may be full or disabled */
  }
}

async function api(path, options = {}) {
  const res = await fetch(path, {
    ...options,
    headers: { "Content-Type": "application/json", ...(options.headers || {}) },
  });
  let data = {};
  try {
    data = await res.json();
  } catch {
    /* non-JSON */
  }
  if (!res.ok) throw new Error(data.error || `Request failed (${res.status})`);
  return data;
}

function showAlert(message, ok = false) {
  els.alert.textContent = message;
  els.alert.classList.toggle("ok", ok);
  els.alert.hidden = !message;
}

function toast(message) {
  els.toast.textContent = message;
  els.toast.hidden = false;
  clearTimeout(toast._t);
  toast._t = setTimeout(() => {
    els.toast.hidden = true;
  }, 3200);
}

function formatSize(bytes) {
  const n = Number(bytes) || 0;
  if (n <= 0) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${v >= 10 || i === 0 ? Math.round(v) : v.toFixed(1)} ${units[i]}`;
}

/* ------------------------------------------------------------------ *
 * Navigation
 * ------------------------------------------------------------------ */

function setView(name) {
  Object.entries(els.views).forEach(([key, node]) => {
    node.hidden = key !== name;
  });
  els.navlinks.forEach((b) => b.classList.toggle("active", b.dataset.view === name));
  if (name === "library") renderLibrary();
}

els.navlinks.forEach((b) => b.addEventListener("click", () => setView(b.dataset.view)));

/* ------------------------------------------------------------------ *
 * Resolve
 * ------------------------------------------------------------------ */

els.form.addEventListener("submit", (event) => {
  event.preventDefault();
  resolveInput(els.input.value);
});

async function resolveInput(value) {
  const url = (value || "").trim();
  if (!url) {
    showAlert("Paste a Terabox share link first.");
    return;
  }
  setBusy(true);
  showAlert("");
  try {
    const share = await api("/api/resolve", {
      method: "POST",
      body: JSON.stringify({ url }),
    });
    state.share = share;
    state.stack = [];
    state.files = share.files || [];
    els.resultTitle.textContent = share.title || "Shared files";
    els.input.value = url;
    rememberHistory(share);
    renderFiles();
    renderCrumbs();
    els.results.hidden = false;
    els.results.scrollIntoView({ behavior: "smooth", block: "start" });
    if (!state.files.length) {
      showAlert("The share opened but it has no files. It may be empty or private.", true);
    }
    const u = new URL(location.href);
    u.searchParams.set("url", url);
    history.replaceState(null, "", u);
  } catch (err) {
    showAlert(err.message || String(err));
    els.results.hidden = true;
  } finally {
    setBusy(false);
  }
}

function setBusy(busy) {
  els.openBtn.disabled = busy;
  els.openBtn.textContent = busy ? "Opening…" : "Open";
}

/* ------------------------------------------------------------------ *
 * File list rendering
 * ------------------------------------------------------------------ */

function glyphFor(file) {
  if (file.isdir) return "📁";
  if (file.is_video) return "🎬";
  return "📄";
}

function renderFiles() {
  els.grid.replaceChildren();
  els.empty.hidden = state.files.length > 0;
  for (const file of state.files) {
    els.grid.append(renderCard(file));
  }
  const folders = state.files.filter((f) => f.isdir).length;
  const parts = [`${state.files.length} item${state.files.length === 1 ? "" : "s"}`];
  if (folders) parts.push(`${folders} folder${folders === 1 ? "" : "s"}`);
  els.resultMeta.textContent = parts.join(" · ");
  els.downloadAll.disabled = !state.files.some((f) => !f.isdir);
}

function renderCard(file) {
  const card = document.createElement("article");
  card.className = "card";

  const thumb = document.createElement("div");
  thumb.className = "thumb";

  const badge = document.createElement("span");
  badge.className = "badge" + (file.isdir ? " folder" : file.is_video ? " video" : "");
  badge.textContent = file.isdir ? "Folder" : file.is_video ? "Video" : "File";
  thumb.append(badge);

  if (file.thumb && !file.isdir) {
    const img = document.createElement("img");
    img.loading = "lazy";
    img.alt = "";
    img.referrerPolicy = "no-referrer";
    img.src = file.thumb;
    img.addEventListener("error", () => {
      img.remove();
      thumb.append(glyphEl(file));
    });
    thumb.append(img);
  } else {
    thumb.append(glyphEl(file));
  }

  if (file.is_video) {
    const play = document.createElement("button");
    play.className = "play";
    play.type = "button";
    play.setAttribute("aria-label", `Play ${file.name}`);
    const circle = document.createElement("span");
    circle.textContent = "▶";
    play.append(circle);
    play.addEventListener("click", () => playFile(file));
    thumb.append(play);
  }

  const body = document.createElement("div");
  body.className = "card-body";

  const name = document.createElement("h3");
  name.className = "card-name";
  name.textContent = file.name;
  name.title = file.name;

  const meta = document.createElement("p");
  meta.className = "card-meta";
  meta.textContent = file.isdir ? "Folder" : formatSize(file.size);

  const actions = document.createElement("div");
  actions.className = "card-actions";

  if (file.isdir) {
    actions.append(
      actionButton("Open", () => openFolder(file)),
    );
  } else if (file.is_video) {
    actions.append(actionButton("Play", () => playFile(file)));
    actions.append(actionButton("Save", () => downloadFile(file)));
  } else {
    actions.append(actionButton("Download", () => downloadFile(file)));
  }

  const bookmark = document.createElement("button");
  bookmark.type = "button";
  bookmark.className = "ghost icon-btn";
  const marked = isBookmarked(file);
  bookmark.textContent = marked ? "★" : "☆";
  bookmark.title = marked ? "Remove bookmark" : "Bookmark";
  bookmark.setAttribute("aria-label", bookmark.title);
  bookmark.addEventListener("click", () => {
    toggleBookmark(file);
    bookmark.textContent = isBookmarked(file) ? "★" : "☆";
    bookmark.title = isBookmarked(file) ? "Remove bookmark" : "Bookmark";
  });
  actions.append(bookmark);

  body.append(name, meta, actions);
  card.append(thumb, body);
  return card;
}

function glyphEl(file) {
  const span = document.createElement("span");
  span.className = "glyph";
  span.textContent = glyphFor(file);
  return span;
}

function actionButton(label, onClick) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "ghost";
  b.textContent = label;
  b.addEventListener("click", onClick);
  return b;
}

function renderCrumbs() {
  els.crumbs.replaceChildren();
  els.crumbs.hidden = state.stack.length === 0;
  els.back.hidden = state.stack.length === 0;
  if (!state.stack.length) return;

  const root = document.createElement("button");
  root.className = "crumb";
  root.textContent = "Root";
  root.addEventListener("click", () => goTo(-1));
  els.crumbs.append(root);

  state.stack.forEach((entry, index) => {
    const sep = document.createElement("span");
    sep.className = "crumb-sep";
    sep.textContent = "/";
    els.crumbs.append(sep);

    if (index === state.stack.length - 1) {
      const span = document.createElement("span");
      span.textContent = entry.name;
      els.crumbs.append(span);
    } else {
      const b = document.createElement("button");
      b.className = "crumb";
      b.textContent = entry.name;
      b.addEventListener("click", () => goTo(index));
      els.crumbs.append(b);
    }
  });
}

async function openFolder(file) {
  state.stack.push({ dir: file.path, name: file.name });
  await loadDir(file.path);
}

async function goTo(index) {
  if (index < 0) {
    state.stack = [];
    await loadDir("");
  } else {
    state.stack = state.stack.slice(0, index + 1);
    await loadDir(state.stack[index].dir);
  }
}

async function loadDir(dir) {
  if (!state.share) return;
  els.grid.replaceChildren();
  els.resultMeta.textContent = "Loading…";
  try {
    const q = new URLSearchParams({
      surl: state.share.surl,
      dir: dir || "",
      page: "1",
      num: "200",
    });
    const data = await api(`/api/list?${q}`);
    state.files = data.files || [];
    renderFiles();
    renderCrumbs();
  } catch (err) {
    toast(err.message || String(err));
    els.resultMeta.textContent = "";
  }
}

/* ------------------------------------------------------------------ *
 * Playback and downloads
 * ------------------------------------------------------------------ */

async function ensureLinks(file) {
  if (file.play_url && file.download_url) return file;
  const q = new URLSearchParams({
    surl: file.surl || state.share?.surl || "",
    fs_id: String(file.fs_id),
    name: file.name,
  });
  const links = await api(`/api/file?${q}`);
  file.play_url = links.play_url;
  file.download_url = links.download_url;
  file.needs_link = false;
  return file;
}

async function playFile(file) {
  try {
    if (!file.play_url) {
      els.playerStatus.textContent = "Preparing stream…";
      await ensureLinks(file);
    }
    els.playerTitle.textContent = file.name;
    attachStream(file.play_url);
    els.playerDownload.href = file.download_url || "#";
    els.playerDownload.setAttribute("download", file.name);
    els.playerStatus.textContent = formatSize(file.size);
    els.player.hidden = false;
    els.video.play().catch(() => {});
    addHistoryEntry(file);
  } catch (err) {
    toast(err.message || String(err));
  }
}

/** Attach a plain file or a TeraPlay HLS playlist to the player. */
function attachStream(url) {
  destroyHls();
  const video = els.video;
  const isHls = url.includes("/api/hls?");
  if (!isHls) {
    video.src = url;
    return;
  }
  if (window.Hls && window.Hls.isSupported()) {
    const hls = new window.Hls({ enableWorker: true, maxBufferLength: 30 });
    hls.on(window.Hls.Events.ERROR, (_evt, data) => {
      if (!data || !data.fatal) return;
      if (data.type === window.Hls.ErrorTypes.NETWORK_ERROR) {
        hls.startLoad();
      } else if (data.type === window.Hls.ErrorTypes.MEDIA_ERROR) {
        hls.recoverMediaError();
      } else {
        destroyHls();
        toast(`Playback failed: ${data.details || "unknown error"}`);
      }
    });
    hls.loadSource(url);
    hls.attachMedia(video);
    hlsPlayer = hls;
  } else {
    // Safari/iOS plays HLS natively; other browsers will at least try.
    video.src = url;
  }
}

function destroyHls() {
  if (hlsPlayer) {
    try {
      hlsPlayer.destroy();
    } catch {
      /* already gone */
    }
    hlsPlayer = null;
  }
}

async function downloadFile(file) {
  try {
    if (!file.download_url) {
      toast("Preparing download…");
      await ensureLinks(file);
    }
    const a = document.createElement("a");
    a.href = file.download_url;
    a.download = file.name;
    document.body.append(a);
    a.click();
    a.remove();
  } catch (err) {
    toast(err.message || String(err));
  }
}

els.downloadAll.addEventListener("click", async () => {
  if (!state.share) return;
  const files = state.files.filter((f) => !f.isdir);
  if (!files.length) return;
  if (files.length > 15) {
    toast("That is a lot of files — saving the first 15. Use the cards for the rest.");
  }
  const batch = files.slice(0, 15);
  for (const file of batch) {
    try {
      await downloadFile(file);
    } catch (err) {
      toast(err.message || String(err));
    }
    await new Promise((r) => setTimeout(r, 600));
  }
});

/* ------------------------------------------------------------------ *
 * Player controls
 * ------------------------------------------------------------------ */

function closePlayer() {
  els.video.pause();
  destroyHls();
  els.video.removeAttribute("src");
  els.video.load();
  els.player.hidden = true;
  els.player.classList.remove("theater");
}

$$("[data-close]").forEach((el) => el.addEventListener("click", closePlayer));

els.pip.addEventListener("click", async () => {
  try {
    if (document.pictureInPictureElement) {
      await document.exitPictureInPicture();
    } else {
      await els.video.requestPictureInPicture();
    }
  } catch {
    toast("Picture-in-picture is not available in this browser.");
  }
});

els.theater.addEventListener("click", () => {
  els.player.classList.toggle("theater");
});

/* ------------------------------------------------------------------ *
 * History and bookmarks
 * ------------------------------------------------------------------ */

function rememberHistory(share) {
  const entry = {
    surl: share.surl,
    title: share.title,
    url: `https://www.terabox.com/s/${share.surl}`,
    at: Date.now(),
  };
  state.history = [entry, ...state.history.filter((h) => h.surl !== share.surl)].slice(0, 50);
  writeStore("teraplay.history", state.history);
}

function addHistoryEntry(file) {
  const entry = {
    surl: file.surl || state.share?.surl,
    fs_id: file.fs_id,
    name: file.name,
    size: file.size,
    is_video: file.is_video,
    at: Date.now(),
  };
  if (!entry.surl) return;
  state.history = [
    entry,
    ...state.history.filter((h) => !(h.fs_id === entry.fs_id && h.surl === entry.surl)),
  ].slice(0, 50);
  writeStore("teraplay.history", state.history);
}

function isBookmarked(file) {
  return state.bookmarks.some(
    (b) => b.fs_id === file.fs_id && b.surl === (file.surl || state.share?.surl),
  );
}

function toggleBookmark(file) {
  const surl = file.surl || state.share?.surl;
  if (!surl) return;
  if (isBookmarked(file)) {
    state.bookmarks = state.bookmarks.filter(
      (b) => !(b.fs_id === file.fs_id && b.surl === surl),
    );
    toast("Bookmark removed");
  } else {
    state.bookmarks.unshift({
      surl,
      fs_id: file.fs_id,
      name: file.name,
      size: file.size,
      is_video: file.is_video,
      at: Date.now(),
    });
    toast("Bookmarked");
  }
  writeStore("teraplay.bookmarks", state.bookmarks);
}

function renderLibrary() {
  els.tabs.forEach((t) => t.classList.toggle("active", t.dataset.tab === state.tab));
  const items = state.tab === "history" ? state.history : state.bookmarks;
  els.libraryList.replaceChildren();
  els.libraryEmpty.hidden = items.length > 0;
  if (!items.length) {
    els.libraryEmpty.textContent =
      state.tab === "history" ? "No history yet." : "No bookmarks yet.";
    return;
  }

  for (const item of items) {
    const row = document.createElement("div");
    row.className = "lib-item";

    const icon = document.createElement("span");
    icon.className = "lib-icon";
    icon.textContent = item.is_video ? "🎬" : item.fs_id ? "📄" : "🔗";

    const main = document.createElement("div");
    main.className = "lib-main";
    const title = document.createElement("p");
    title.className = "lib-title";
    title.textContent = item.name || item.title || item.surl;
    const sub = document.createElement("p");
    sub.className = "lib-sub";
    sub.textContent = item.fs_id
      ? formatSize(item.size)
      : `terabox.com/s/${item.surl}`;
    main.append(title, sub);

    const actions = document.createElement("div");
    actions.className = "card-actions";

    if (item.fs_id) {
      if (item.is_video) actions.append(actionButton("Play", () => playFile(item)));
      actions.append(actionButton("Save", () => downloadFile(item)));
    } else {
      actions.append(
        actionButton("Open", () => {
          els.input.value = item.url;
          setView("home");
          resolveInput(item.url);
        }),
      );
    }

    const remove = document.createElement("button");
    remove.className = "ghost icon-btn";
    remove.type = "button";
    remove.textContent = "✕";
    remove.title = "Remove";
    remove.addEventListener("click", () => {
      if (state.tab === "history") {
        state.history = state.history.filter((h) => h !== item);
        writeStore("teraplay.history", state.history);
      } else {
        state.bookmarks = state.bookmarks.filter((b) => b !== item);
        writeStore("teraplay.bookmarks", state.bookmarks);
      }
      renderLibrary();
    });
    actions.append(remove);

    row.append(icon, main, actions);
    els.libraryList.append(row);
  }
}

els.tabs.forEach((tab) =>
  tab.addEventListener("click", () => {
    state.tab = tab.dataset.tab;
    renderLibrary();
  }),
);

els.clearLibrary.addEventListener("click", () => {
  if (state.tab === "history") {
    state.history = [];
    writeStore("teraplay.history", []);
  } else {
    state.bookmarks = [];
    writeStore("teraplay.bookmarks", []);
  }
  renderLibrary();
  toast("Cleared");
});

/* ------------------------------------------------------------------ *
 * Keyboard shortcuts and boot
 * ------------------------------------------------------------------ */

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && !els.player.hidden) closePlayer();
  if (event.key === "/" && document.activeElement !== els.input) {
    event.preventDefault();
    els.input.focus();
  }
});

const initial = new URL(location.href).searchParams.get("url");
if (initial) {
  els.input.value = initial;
  resolveInput(initial);
}
