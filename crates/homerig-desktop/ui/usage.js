// How much the models were used, over the last day, week or month.

import { $, button, call, el } from "./dom.js";
import { ColumnChart } from "./charts.js";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
const PERIODS = { "24 hours": [24, HOUR], "7 days": [7, DAY], "30 days": [30, DAY] };
const short = (number) => new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 }).format(number);
const sum = (entries, read) => entries.reduce((total, entry) => total + read(entry), 0);
const METRICS = {
  "Tokens written": [(entries) => sum(entries, (e) => e.outputTokens), short],
  "Tokens read": [(entries) => sum(entries, (e) => e.promptTokens), short],
  Requests: [(entries) => entries.length, short],
  Speed: [(entries) => {
    const speeds = entries.map((e) => e.tokensPerSecond).filter((s) => s != null);
    return speeds.length ? speeds.reduce((a, b) => a + b, 0) / speeds.length : 0;
  }, (value) => `${value < 10 ? value.toFixed(1) : Math.round(value)} tok/s`],
};

let period = "7 days";
let metric = "Tokens written";
let chart = null;

/** The start of each hour or day, ending with the current one. */
function buckets() {
  const [count, size] = PERIODS[period];
  const start = new Date();
  start.setMinutes(0, 0, 0);
  if (size === DAY) start.setHours(0);
  return Array.from({ length: count }, (_, index) => {
    const at = new Date(start);
    if (size === DAY) at.setDate(at.getDate() - (count - 1 - index));
    else at.setHours(at.getHours() - (count - 1 - index));
    return at.getTime();
  });
}

const choices = (names, chosen, choose) => names.map((name) => button(name, () => choose(name), { class: "choice", "aria-pressed": String(name === chosen) }));

export function setup() {
  chart = new ColumnChart(190, "Usage over time");
  $("usage-chart").append(chart.node);
}

export async function draw() {
  const starts = buckets();
  const report = await call("usage", { sinceMs: starts[0] });
  if (!report) return;
  $("usage-periods").replaceChildren(...choices(Object.keys(PERIODS), period, (name) => { period = name; draw(); }));
  $("usage-metrics").replaceChildren(...choices(Object.keys(METRICS), metric, (name) => { metric = name; draw(); }));
  const [measure, format] = METRICS[metric];
  const label = (at) => (PERIODS[period][1] === DAY ? new Date(at).toLocaleDateString([], { day: "numeric", month: "short" }) : new Date(at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }));
  const columns = starts.map((at, index) => ({ label: label(at), value: measure(report.entries.filter((e) => e.atMs >= at && e.atMs < (starts[index + 1] ?? Infinity))) }));
  chart.show({ columns, format });
  $("usage-empty").hidden = report.entries.length > 0;
  $("usage-models").hidden = report.models.length === 0;
  $("usage-models").querySelector("tbody").replaceChildren(...report.models.map((m) => el("tr", {},
    el("td", { text: m.model }), el("td", { text: m.requests.toLocaleString() }), el("td", { text: short(m.promptTokens) }),
    el("td", { text: m.promptTokens ? `${Math.round((m.cachedTokens / m.promptTokens) * 100)}%` : "–" }), el("td", { text: short(m.outputTokens) }),
    el("td", { text: m.tokensPerSecond ? `${m.tokensPerSecond.toFixed(1)} tok/s` : "–" }))));
}

/** What is left of the ChatGPT plan, if it is connected. */
export async function drawLimits(settings) {
  const isConnected = settings.connections.some((c) => c.kind === "codex");
  $("limits").hidden = !isConnected;
  if (!isConnected) return;
  const account = await call("codex_account");
  if (!account) return;
  const windowName = (minutes) => (!minutes ? "Limit" : minutes >= 1440 ? `${Math.round(minutes / 1440)}-day limit` : `${Math.round(minutes / 60)}-hour limit`);
  const reset = (at) => (at ? `Starts over ${new Date(at).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" })}` : "");
  $("limit-tiles").replaceChildren(...account.limits.map(({ usedPercent, windowMinutes, resetsAtMs }) => el("div", { class: "tile" },
    el("span", { class: "name", text: windowName(windowMinutes) }), el("strong", { text: `${Math.round(usedPercent)}% used` }), el("small", { text: reset(resetsAtMs) }),
    el("div", { class: "bar" }, el("i", { style: `width: ${Math.min(usedPercent, 100)}%` })))));
  if (account.limits.length === 0) $("limit-tiles").replaceChildren(el("p", { class: "muted", text: account.signedIn ? "Codex reports no limits for this account." : "Codex is signed out. Connect it again in Settings." }));
}
