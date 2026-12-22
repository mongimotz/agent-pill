"use strict";

const $ = (id) => document.getElementById(id);
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

/* ---- Artwork scale: whole device pixels, so the pixel grid stays even ---- */

const stage = $("stage");

function fitStage() {
  const narrow = innerWidth <= 560;
  const dpr = devicePixelRatio || 1;
  // The outer 4 columns on each side are empty and may leave the screen.
  const wide = document.documentElement.clientWidth / 192;
  // The space left for the artwork, without header, question and labels.
  const high = (innerHeight - (narrow ? 230 : 190)) / 188;
  const px = Math.floor(Math.max(1.25, Math.min(wide, high)) * dpr) / dpr;
  document.documentElement.style.setProperty("--px", `${Math.max(px, 1)}px`);

  // Centring can leave the artwork between two device pixels: move it onto one.
  stage.style.left = stage.style.top = "0px";
  const box = stage.getBoundingClientRect();
  const nudge = (at) => `${Math.round(at * dpr) / dpr - at}px`;
  stage.style.left = nudge(box.left + scrollX);
  stage.style.top = nudge(box.top + scrollY);
}

/* ---- Digital rain ---- */

const GLYPHS = "ｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾅﾆﾇﾈﾊﾋﾌﾍﾎﾏﾐﾑﾒﾓﾔﾕﾗﾘﾜ0123456789/%$";
const CELL = 16;
const glyph = () => GLYPHS[Math.floor(Math.random() * GLYPHS.length)];

function fitCanvas(canvas) {
  const dpr = devicePixelRatio || 1;
  canvas.width = Math.round(innerWidth * dpr);
  canvas.height = Math.round(innerHeight * dpr);
  const ctx = canvas.getContext("2d");
  ctx.scale(dpr, dpr);
  ctx.font = `${CELL - 2}px "Cascadia Mono", Consolas, "MS Gothic", monospace`;
  ctx.textBaseline = "top";
  return ctx;
}

const rain = { ctx: null, drops: [], last: 0 };

function newDrop(anywhere) {
  const length = 6 + Math.floor(Math.random() * 14);
  return {
    x: Math.floor(Math.random() * (innerWidth / CELL)) * CELL,
    y: anywhere ? Math.floor(Math.random() * (innerHeight / CELL)) : -Math.floor(Math.random() * 20),
    glyphs: Array.from({ length }, glyph),
  };
}

function drawRain() {
  const { ctx, drops } = rain;
  ctx.clearRect(0, 0, innerWidth, innerHeight);
  for (const drop of drops) {
    drop.glyphs.forEach((g, i) => {
      ctx.fillStyle = i ? `rgba(60, 170, 100, ${1 - i / drop.glyphs.length})` : "#cfe8d8";
      ctx.fillText(g, drop.x, (drop.y - i) * CELL);
    });
  }
}

function setupRain() {
  rain.ctx = fitCanvas($("rain"));
  rain.drops = Array.from({ length: Math.ceil(innerWidth / 55) }, () => newDrop(true));
  drawRain();
}

function rainLoop(now) {
  if (calm.matches) return;
  if (now - rain.last > 110) {
    rain.last = now;
    rain.drops.forEach((drop, i) => {
      drop.y++;
      drop.glyphs.unshift(glyph());
      drop.glyphs.pop();
      if ((drop.y - drop.glyphs.length) * CELL > innerHeight) rain.drops[i] = newDrop(false);
    });
    drawRain();
  }
  requestAnimationFrame(rainLoop);
}

/* ---- Transitions: `swap` runs while the screen is covered ---- */

// Red: rain floods down over the scene, then drains away.
function flood(swap) {
  const canvas = $("wipe");
  const ctx = fitCanvas(canvas);
  canvas.style.display = "block";
  const rows = Math.ceil(innerHeight / CELL) + 1;
  const lag = Array.from({ length: Math.ceil(innerWidth / CELL) }, () => Math.random() * 0.4);
  const IN = 520, OUT = 480;
  return new Promise((done) => {
    let start, swapped = false;
    requestAnimationFrame(function frame(now) {
      start ??= now;
      const t = now - start;
      if (t >= IN && !swapped) { swapped = true; swap(); }
      ctx.clearRect(0, 0, innerWidth, innerHeight);
      lag.forEach((late, i) => {
        const at = (ms) => Math.max(0, Math.min(1, ms * 1.4 - late)) * rows;
        const head = Math.floor(swapped ? rows : at(t / IN));
        const tail = Math.floor(swapped ? at((t - IN) / OUT) : 0);
        if (head <= tail) return;
        ctx.fillStyle = "#000";
        ctx.fillRect(i * CELL, tail * CELL, CELL, (head - tail) * CELL);
        for (let y = tail; y < head; y++) {
          const near = swapped ? 0.35 : Math.max(0.2, 1 - (head - y) / 18);
          ctx.fillStyle = y === head - 1 && !swapped ? "#e8fff0" : `rgba(60, 190, 110, ${near})`;
          ctx.fillText(glyph(), i * CELL, y * CELL);
        }
      });
      if (t < IN + OUT) return requestAnimationFrame(frame);
      canvas.style.display = "none";
      done();
    });
  });
}

// Blue: the eyes close and open again.
async function blink(swap) {
  const lids = document.querySelector(".eyelids");
  lids.classList.add("shut");
  await sleep(480);
  swap();
  lids.classList.remove("shut");
  await sleep(380);
}

/* ---- Views, addressed by the URL hash so the Back button works ---- */

const VIEWS = {
  "#agent-pill": { name: "awake", pill: "red", transition: flood },
  "#usage": { name: "asleep", pill: "blue", transition: blink },
};
const CHOICE = { name: "choice" };
const wanted = () => VIEWS[location.hash] ?? CHOICE;
let current = CHOICE;
let busy = false;

function show(view) {
  const from = current;
  current = view;
  locked = false;
  document.body.dataset.view = view.name;
  for (const v of [CHOICE, ...Object.values(VIEWS)]) $(`view-${v.name}`).hidden = v !== view;
  scrollTo(0, 0);
  if (view === CHOICE) fitStage();
  if (view.name === "awake") $("awake-title").focus();
  if (view.name === "asleep") { resetTerminal(); $("prompt").focus(); }
  if (view === CHOICE && from.pill) document.querySelector(`.pick.${from.pill}`).focus();
  offer();
}

async function route() {
  if (busy || wanted() === current) return;
  busy = true;
  const view = wanted();
  if (view.transition && !calm.matches) {
    if (current === CHOICE) {
      locked = true;
      stage.dataset.offer = view.pill;
      await sleep(260);
    }
    await view.transition(() => show(view));
  } else {
    show(view);
  }
  busy = false;
  if (view.name === "asleep" && current === view) runUsage();
  route(); // the hash may have changed during the transition
}

const goHome = () => { location.hash = ""; };

addEventListener("hashchange", route);
addEventListener("keydown", (e) => {
  if (e.key === "Escape" && current !== CHOICE) goHome();
});
document.querySelectorAll("[data-home]").forEach((el) => el.addEventListener("click", goHome));
$("switch").addEventListener("click", () => { location.hash = "agent-pill"; });

/* ---- The two hands ---- */

let hovered = null;
let locked = false; // a pill was taken; the hand stays up until the view changes

// The hand under the pointer wins; otherwise the one with keyboard focus.
function offer() {
  if (locked) return;
  const pill = hovered ?? document.querySelector(".pick:focus-visible")?.dataset.pill;
  if (pill) stage.dataset.offer = pill;
  else delete stage.dataset.offer;
}

document.querySelectorAll(".pick").forEach((pick) => {
  const { pill } = pick.dataset;
  pick.addEventListener("pointerenter", () => { hovered = pill; offer(); });
  pick.addEventListener("pointerleave", () => { hovered = null; offer(); });
  pick.addEventListener("focus", offer);
  pick.addEventListener("blur", offer);
  pick.addEventListener("click", () => {
    hovered = null;
    location.hash = pill === "red" ? "agent-pill" : "usage";
  });
});

/* ---- The blue pill's terminal. All numbers are made up. ---- */

const RUNS = [
  { bars: [["Current session", 61], ["Current week", 48]], text: "Resets in 2h 29m." },
  { bars: [["Current session", 61], ["Current week", 48]], text: "Same as four seconds ago." },
  { bars: [["Current session", 62], ["Patience", 23]], text: "The extra 1% was you, checking." },
  { bars: [["Current session", 62], ["Current session", 62]], text: "Déjà vu. It happens when they change the limits." },
  { bars: [["Spoon", 0]], text: "There is no spoon. There is also no reset before 17:00." },
  { bars: [["Tab switching", 94], ["Actual work", 6]], text: "Your agent finished ten minutes ago. Nobody told you." },
];
const terminal = { count: 0, session: 0, typing: false };

function resetTerminal() {
  terminal.count = 0;
  terminal.typing = false;
  terminal.session++;
  $("log").replaceChildren();
  $("typed").textContent = "";
}

function line(text, className) {
  const el = document.createElement("p");
  el.textContent = text;
  if (className) el.className = className;
  return el;
}

function printRun(count) {
  const run = RUNS[count - 1] ?? {
    bars: [["Current session", 62]],
    text: `That was /usage number ${count}. A pill in the taskbar would just show you.`,
  };
  const out = document.createElement("div");
  out.append(line("> /usage"));
  for (const [label, used] of run.bars) {
    const full = Math.round(used / 5);
    const bar = line("█".repeat(full) + "░".repeat(20 - full), "bar");
    bar.setAttribute("aria-hidden", "true");
    out.append(line(`${label}: ${used}% used`), bar);
  }
  out.append(line(run.text));
  $("log").append(out);
  while ($("log").children.length > 4) $("log").firstChild.remove();
}

async function runUsage() {
  if (terminal.typing) return;
  terminal.typing = true;
  const { session } = terminal;
  if (!calm.matches) {
    for (let i = 1; i <= 6; i++) {
      $("typed").textContent = "/usage".slice(0, i);
      await sleep(45);
      if (session !== terminal.session) return;
    }
    await sleep(160);
    if (session !== terminal.session) return;
  }
  $("typed").textContent = "";
  printRun(++terminal.count);
  terminal.typing = false;
}

$("prompt").addEventListener("click", runUsage);

/* ---- Start ---- */

// Types the question once. Screen readers get the full text from the label.
async function typeQuestion() {
  const h1 = $("question");
  const text = h1.textContent;
  h1.setAttribute("aria-label", text);
  const rest = document.createElement("span");
  rest.className = "rest";
  const shown = document.createTextNode("");
  h1.replaceChildren(shown, rest);
  // By the clock, not by steps, so a busy browser does not slow it down.
  const start = performance.now();
  for (let i = 0; i < text.length; ) {
    i = Math.min(text.length, Math.floor((performance.now() - start) / 38));
    shown.data = text.slice(0, i);
    rest.textContent = text.slice(i);
    await sleep(38);
  }
  h1.textContent = text;
}

function tick() {
  $("clock").textContent = new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

fitStage();
setupRain();
let size = [innerWidth, innerHeight];
addEventListener("resize", () => {
  fitStage();
  // A phone hiding its address bar is not worth a restart of the rain.
  if (innerWidth === size[0] && Math.abs(innerHeight - size[1]) < 120) return;
  size = [innerWidth, innerHeight];
  setupRain();
});
requestAnimationFrame(rainLoop);
calm.addEventListener("change", () => requestAnimationFrame(rainLoop));
tick();
setInterval(tick, 10000);

if (wanted() !== CHOICE) {
  // Opened by a direct link: no transition.
  show(wanted());
  if (current.name === "asleep") runUsage();
} else if (!calm.matches) {
  typeQuestion();
}
