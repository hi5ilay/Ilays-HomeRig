// The dashboard: what the model server and this computer are doing.

import { $, button, el } from "./dom.js";
import { LineChart } from "./charts.js";
import { Spark } from "./spark.js";
import * as usage from "./usage.js";

/** Graphics cards report new numbers two to three times a second. */
const SECONDS = 0.4;
const HISTORY_MS = 10 * 60_000;
/** With the dashboard closed only the small readings are left to update. */
const QUIET_TICKS = 4;
const SENSOR_HELP = "https://github.com/LibreHardwareMonitor/LibreHardwareMonitor";
const MISSING = "–";

const percent = (share) => `${Math.round(share * 100)}%`;
const whole = (number) => Math.round(number).toLocaleString();
const degrees = (value) => `${Math.round(value)} °C`;
const speed = (value) => `${value.toFixed(1)} tok/s`;
const gigabytes = (bytes) => `${(bytes / 2 ** 30).toFixed(1)} GB`;
const megabytes = (bytes) => (bytes >= 2 ** 30 ? gigabytes(bytes) : `${(bytes / 2 ** 20).toFixed(bytes < 10 * 2 ** 20 ? 1 : 0)} MB`);
const perSecond = (bytes) => `${megabytes(bytes)}/s`;

class Tile {
  constructor(title, { help, format, max = null, spark = true, bar = false } = {}) {
    Object.assign(this, { title, format, max, history: [] });
    this.value = el("strong", { text: MISSING });
    this.detail = el("small");
    this.spark = spark ? new Spark({ format, max, seconds: SECONDS }) : null;
    this.fill = bar ? el("i") : null;
    const [tag, more] = spark ? ["button", { type: "button", on: { click: () => choose(this) } }] : ["div", {}];
    this.node = el(tag, { class: "tile", ...more }, el("span", { class: "name", text: title, title: help }), this.value, this.detail,
      this.fill && el("div", { class: "bar" }, this.fill), this.spark?.node);
  }

  /** `share` fills the bar. `value` may be missing; then `detail` says why. */
  set(value, detail = "", share = null) {
    const isKnown = value != null;
    this.value.textContent = isKnown ? this.format(value) : MISSING;
    this.node.classList.toggle("missing", !isKnown);
    if (typeof detail === "string") this.detail.textContent = detail;
    else this.detail.replaceChildren(detail);
    if (this.fill) this.fill.style.width = percent(share ?? 0);
    if (!this.spark) return;
    this.spark.push(value ?? null);
    const now = Date.now();
    this.history = [...this.history.filter((p) => p.at > now - HISTORY_MS), { at: now, value: value ?? null }];
    if (chosen === this) drawLive();
  }
}

const tiles = {
  speed: new Tile("Throughput", { format: speed, help: "How fast the model writes its answer" }),
  prompt: new Tile("Prompt reading", { format: speed, help: "How fast the model reads what it is sent" }),
  promptCache: new Tile("Prompt cache hit", { format: percent, spark: false, bar: true, help: "Prompt tokens the server still had and did not read again" }),
  vramHit: new Tile("Expert hit in VRAM", { format: percent, spark: false, bar: true, help: "Model experts that were already on the graphics card, in the last request" }),
  ramHit: new Tile("Expert hit in RAM", { format: percent, spark: false, bar: true, help: "Of the experts not in VRAM, those found in RAM instead of read from the SSD" }),
  ssdRead: new Tile("Read from SSD", { format: megabytes, spark: false, help: "Model data the last request had to read from the SSD" }),
  gpu: new Tile("GPU load", { format: (v) => `${Math.round(v)}%`, max: 100 }),
  gpuTemp: new Tile("GPU temperature", { format: degrees, max: 100 }),
  vram: new Tile("VRAM", { format: gigabytes, spark: false, bar: true }),
  power: new Tile("GPU power", { format: (v) => `${Math.round(v)} W` }),
  cpu: new Tile("CPU load", { format: (v) => `${Math.round(v)}%`, max: 100 }),
  cpuTemp: new Tile("CPU temperature", { format: degrees, max: 100 }),
  ram: new Tile("RAM", { format: gigabytes, spark: false, bar: true }),
  disk: new Tile("Drive reading", { format: perSecond }),
};
const ENGINE = ["speed", "prompt", "promptCache", "vramHit", "ramHit", "ssdRead"];
const COMPUTER = ["gpu", "gpuTemp", "vram", "power", "cpu", "cpuTemp", "ram", "disk"];

/** The tile that is shown large. */
let chosen = tiles.speed;
let live = null;
let ticks = 0;
let options = {};
/** What HomeRig itself measured in the last answer, for any server. */
let measured = null;
let isBusy = false;

export const isOpen = () => !$("dashboard").hidden;
export const measure = (context) => { measured = context.tokensPerSecond ? context : measured; };

export function setup(next) {
  options = next;
  $("engine-tiles").append(...ENGINE.map((name) => tiles[name].node));
  $("computer-tiles").append(...COMPUTER.map((name) => tiles[name].node));
  live = new LineChart(210, "The chosen reading over the last minutes");
  $("live-chart").append(live.node);
  usage.setup();
  choose(tiles.speed);
  setInterval(tick, SECONDS * 1000);
  refresh();
}

function tick() {
  ticks++;
  if (isOpen() || ticks % QUIET_TICKS === 0) refresh();
}

function choose(tile) {
  chosen = tile;
  Object.values(tiles).forEach((t) => t.node.classList.toggle("chosen", t === tile));
  $("live-name").textContent = tile.title;
  drawLive();
}

function drawLive() {
  if (!live || !isOpen()) return;
  const oldest = chosen.history[0]?.at ?? Date.now();
  const span = Date.now() - oldest > 60_000 ? HISTORY_MS / (Date.now() - oldest > 180_000 ? 1 : 3) : 60_000;
  live.show({ points: chosen.history, format: chosen.format, max: chosen.max, span });
}

/** Called when an answer is done, so the statistics include it. */
export function drawUsage() {
  if (!isOpen()) return;
  usage.draw();
  usage.drawLimits(options.settings());
}

export function show(visible) {
  $("dashboard").hidden = !visible;
  $("main").hidden = visible;
  document.body.classList.toggle("on-dashboard", visible);
  $("open-dashboard").classList.toggle("current", visible);
  if (!visible) return;
  refresh();
  drawUsage();
}

const ask = async (command) => {
  try {
    return { value: await window.__TAURI__.core.invoke(command) };
  } catch (problem) {
    return { problem: String(problem) };
  }
};

async function refresh() {
  if (document.hidden || isBusy) return;
  isBusy = true;
  try {
    const engine = isOpen() ? ask("engine") : null;
    const hardware = await ask("hardware");
    if (hardware.value) drawComputer(hardware.value);
    if (engine) drawEngine(await engine);
  } finally {
    isBusy = false;
  }
}

function drawComputer(now) {
  const [gpu] = now.gpus;
  const noCard = "No NVIDIA card found";
  tiles.gpu.set(gpu?.loadPercent, gpu ? gpu.name : noCard);
  tiles.gpuTemp.set(gpu?.temperature, gpu ? (gpu.fanPercent === null ? "" : `Fan at ${gpu.fanPercent}%`) : noCard);
  tiles.vram.set(gpu?.memoryUsed, gpu?.memoryTotal ? `of ${gigabytes(gpu.memoryTotal)}` : noCard, gpu?.memoryTotal ? gpu.memoryUsed / gpu.memoryTotal : 0);
  tiles.power.set(gpu?.powerWatts, gpu?.powerLimitWatts ? `Limit ${Math.round(gpu.powerLimitWatts)} W` : "");
  tiles.cpu.set(now.cpuPercent, now.cpuName);
  tiles.cpuTemp.set(now.cpuTemperature, now.cpuTemperature === null ? sensorHelp() : "From LibreHardwareMonitor");
  tiles.ram.set(now.memoryUsed, `of ${gigabytes(now.memoryTotal)}`, now.memoryUsed / now.memoryTotal);
  // Folders on one drive report the same traffic, so it is not added up.
  const busiest = now.drives.reduce((most, drive) => (drive.readPerSecond > (most?.readPerSecond ?? -1) ? drive : most), null);
  const heat = now.driveTemperature === null ? "" : `, ${degrees(now.driveTemperature)}`;
  tiles.disk.set(busiest?.readPerSecond, busiest ? `${busiest.name} writing ${perSecond(busiest.writtenPerSecond)}${heat}` : "No drive found");
  drawStrip(now, gpu);
}

const sensorHelp = () => button("Needs LibreHardwareMonitor", () => options.explain("CPU temperature", [
  ["Why it is empty", "Windows does not give apps the real CPU temperature. HomeRig reads it from LibreHardwareMonitor, a free open-source program, and shows nothing until that runs."],
  ["What to do", "Start LibreHardwareMonitor as administrator. In its menu choose Options, Remote Web Server, Run. Keep port 8085."],
  ["Get it", SENSOR_HELP],
]), { class: "link" });

function drawStrip(now, gpu) {
  const parts = [
    gpu && ["GPU", degrees(gpu.temperature ?? 0)],
    gpu?.memoryTotal && ["VRAM", percent(gpu.memoryUsed / gpu.memoryTotal)],
    ["RAM", percent(now.memoryUsed / now.memoryTotal)],
  ].filter(Boolean);
  $("strip").replaceChildren(...parts.map(([name, value]) => el("span", {}, `${name} `, el("b", { text: value }))));
}

function drawEngine({ value: stats, problem }) {
  const model = options.model();
  const state = { idle: "Ready", reading: "Reading the prompt", generating: "Writing", unloaded: "Not loaded" }[stats?.state];
  $("engine-name").textContent = model ? model.label || model.model : "";
  $("engine-state").className = problem || stats?.isSlowed ? "slowed" : stats && stats.state !== "idle" && stats.state !== "unloaded" ? "working" : "";
  $("engine-state").textContent = explainState({ model, problem, stats, state });
  $("engine-connect").hidden = Boolean(model);
  const last = stats?.requests[0];
  const isLive = stats?.state === "generating" || stats?.state === "reading";
  const none = !stats ? "Not reported by this server" : "No request yet";
  tiles.speed.set(stats?.state === "generating" ? stats.tokensPerSecond : last?.tokensPerSecond ?? stats?.tokensPerSecond ?? measured?.tokensPerSecond,
    stats?.state === "generating" ? "Now" : stats || measured ? "Last answer" : none);
  tiles.prompt.set(isLive ? stats.promptTokensPerSecond : last?.promptTokensPerSecond ?? stats?.promptTokensPerSecond, progress(stats) ?? (last ? "Last prompt" : none));
  tiles.promptCache.set(stats?.promptCacheShare ?? cachedShare(measured), last ? `${whole(last.cachedTokens ?? 0)} of ${whole(last.promptTokens ?? 0)} tokens last time` : none, stats?.promptCacheShare ?? cachedShare(measured));
  const held = stats?.expertsTotal ? `${whole(stats.expertsHeld ?? 0)} of ${whole(stats.expertsTotal)} experts held` : none;
  tiles.vramHit.set(last?.vramHitShare, held, last?.vramHitShare);
  tiles.ramHit.set(last?.ramHitShare, last?.ramHitShare != null ? "The rest came from the SSD" : none, last?.ramHitShare);
  tiles.ssdRead.set(last?.ssdReadBytes, last?.ssdReadBytes != null ? "Last request" : none);
  drawRequests(stats?.requests ?? []);
}

function explainState({ model, problem, stats, state }) {
  if (!model) return "Pick a model to see what its engine is doing.";
  if (problem) return problem;
  if (!stats) return "This server does not report engine numbers. Speed is measured by HomeRig.";
  return stats.summary ?? state ?? stats.state;
}

const cachedShare = (context) => (context?.cachedTokens != null && context.used > 0 ? Math.min(context.cachedTokens / context.used, 1) : null);
const progress = (stats) => (stats?.state === "reading" && stats.promptTotal ? `${whole(stats.promptRead ?? 0)} of ${whole(stats.promptTotal)} tokens` : null);

function drawRequests(requests) {
  $("requests").hidden = requests.length === 0;
  const show = (value, format) => el("td", { text: value == null ? MISSING : format(value) });
  $("requests").querySelector("tbody").replaceChildren(...requests.map((r) => el("tr", {},
    show(r.startedMs, (ms) => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })),
    show(r.promptTokens, whole), show(r.cachedTokens, whole), show(r.outputTokens, whole), show(r.tokensPerSecond, speed),
    show(r.vramHitShare, percent), show(r.ramHitShare, percent), show(r.ssdReadBytes, megabytes), show(r.seconds, (s) => `${s.toFixed(1)} s`))));
}
