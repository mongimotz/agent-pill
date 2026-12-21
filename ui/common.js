// Shared helpers for pill and panel.
const T = window.__TAURI__;
const invoke = T.core.invoke;
const listen = T.event.listen;

const PROVIDERS = {
  claude:   { name: "Claude",   color: "var(--claude)" },
  codex:    { name: "Codex",    color: "var(--codex)" },
  opencode: { name: "OpenCode", color: "var(--opencode)" },
};

const LOGO = {
  claude: `<svg viewBox="0 0 24 24"><path fill="currentColor" d="M12 1.5l1.9 7.1 6.9-2.6-4.9 5.6 4.9 5.6-6.9-2.6L12 22.5l-1.9-7.1-6.9 2.6 4.9-5.6-4.9-5.6 6.9 2.6z"/></svg>`,
  codex: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 7l-5 5 5 5M16 7l5 5-5 5M13.5 4.5l-3 15"/></svg>`,
  opencode: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="3"/><path d="M7.5 10l3 2.5-3 2.5M13 15h4"/></svg>`,
};

function logo(id) {
  return `<span class="logo" style="color:${PROVIDERS[id]?.color || "#fff"}">${LOGO[id] || ""}</span>`;
}

function clock(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), r = s % 60;
  const p = (n) => String(n).padStart(2, "0");
  return h ? `${h}:${p(m)}:${p(r)}` : `${m}:${p(r)}`;
}

function until(ms) {
  const min = Math.max(0, Math.round(ms / 60000));
  if (min >= 1440) return `${Math.floor(min / 1440)}d ${Math.floor((min % 1440) / 60)}h`;
  if (min >= 60) return `${Math.floor(min / 60)}h ${min % 60}m`;
  return `${min}m`;
}

function money(v) {
  if (v >= 1000) return "$" + Math.round(v).toLocaleString("en-US");
  return "$" + v.toFixed(2);
}

function tokens(n) {
  if (n >= 1e9) return (n / 1e9).toFixed(1) + "B";
  if (n >= 1e6) return (n / 1e6).toFixed(1) + "M";
  if (n >= 1e3) return Math.round(n / 1e3) + "K";
  return String(n);
}

function esc(s) {
  return String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
}

// settings shared by all windows
let SETTINGS = null;
function onSettings(cb) {
  invoke("get_settings").then((s) => { SETTINGS = s; cb(s); });
  listen("settings", (e) => { SETTINGS = e.payload; cb(e.payload); });
}
function saveSettings(patch) {
  SETTINGS = { ...SETTINGS, ...patch };
  return invoke("set_settings", { settings: SETTINGS });
}

/** Expected use at the reset if the pace so far goes on (percent). */
function projected(w, now = Date.now()) {
  if (!w.resets_at || !w.minutes) return w.used;
  const total = w.minutes * 60000;
  const elapsed = Math.min(1, Math.max(0.15, 1 - (w.resets_at - now) / total)); // early in a window the pace is noisy
  return w.used / elapsed;
}

/** The limit window to show: automatic (the one that gets tight), most used, session or week. */
function focusedLimit(p, focus) {
  if (!p || !p.limits.length) return null;
  const session = p.limits.find((w) => w.label === "Session"), week = p.limits.find((w) => w.label === "Week");
  if (focus === "session") return session || p.limits[0];
  if (focus === "week") return week || p.limits[0];
  if (focus === "most") return p.limits.reduce((a, b) => (b.used > a.used ? b : a));
  // automatic: a window that will run out (or is past the warning) wins, else the 5-hour session
  const at = SETTINGS ? SETTINGS.limit_at : 80;
  const tight = p.limits.filter((w) => projected(w) >= 90 || w.used >= at);
  if (tight.length) return tight.reduce((a, b) => (projected(b) > projected(a) ? b : a));
  return session || p.limits[0];
}
const limitTag = (w) => (w.label === "Week" ? "Woche" : "5h");
function limitTip(w) {
  const left = w.resets_at ? " · Reset in " + until(w.resets_at - Date.now()) : "";
  return `${w.label === "Week" ? "Wochenlimit" : "5h-Limit"}: ${Math.round(w.used)} % verbraucht${left} · Prognose beim Reset ${Math.round(projected(w))} %`;
}
/** Percentage as the settings show it: used or left. */
function shownPct(w) {
  const used = Math.min(100, Math.max(0, w.used));
  return SETTINGS && SETTINGS.limits_as === "left" ? 100 - used : used;
}

const PERIODS = { today: "Heute", week: "7 Tage", month: "30 Tage", all: "Gesamt" };
