// Ways to get a model: PolyStrata, subscriptions and services with a key.

import { $, button, call, el, toast } from "./dom.js";
import * as shell from "./shell.js";

/** Services that need nothing but a key. */
const SERVICES = [
  ["Claude API", "anthropic", "https://api.anthropic.com/v1"],
  ["OpenAI API", "api", "https://api.openai.com/v1"],
  ["Google Gemini", "api", "https://generativelanguage.googleapis.com/v1beta/openai"],
  ["OpenRouter", "api", "https://openrouter.ai/api/v1"],
  ["DeepSeek", "api", "https://api.deepseek.com/v1"],
  ["xAI", "api", "https://api.x.ai/v1"],
  ["Groq", "api", "https://api.groq.com/openai/v1"],
  ["Mistral", "api", "https://api.mistral.ai/v1"],
];

let app = {};
export const setup = (options) => { app = options; };

export const entry = (title, detail, ...actions) => el("div", { class: "entry" }, el("div", { text: title }, el("small", { text: detail })), ...actions);

export async function draw(settings) {
  const known = new Set(settings.connections.map((c) => c.baseUrl));
  $("services").replaceChildren(...SERVICES.filter(([, , url]) => !known.has(url)).map(([name, kind, baseUrl]) => (
    button(name, () => app.edit({ id: "", kind, name, baseUrl, contextTokens: null }, true), { class: "service" }))),
  button("Another server", () => app.edit({ id: "", kind: "local", name: "", baseUrl: "", contextTokens: null }), { class: "service" }));
  $("plans").replaceChildren(await polyStrata(), drawCodex(settings), drawClaude());
}

async function polyStrata() {
  const drawn = drawPolyStrata(await call("polystrata"));
  drawn.id = "polystrata";
  return drawn;
}

const PHASES = { starting: "Starting", ready: "Running in the background" };
const scriptName = (script) => script.replace(/^run-/, "").replace(/\.(bat|sh)$/, "");
let look;

function drawPolyStrata(installed) {
  if (!installed) return entry("PolyStrata", "Start your models from here. The key is set up for you.", button("Choose its folder", pickPolyStrata, { class: "solid" }));
  const { folder, scripts, status, start } = installed;
  clearTimeout(look);
  // Loading takes a while, and it can end by itself later.
  if (status && status.phase !== "ended") look = setTimeout(redrawPolyStrata, status.phase === "starting" ? 700 : 3000);
  return el("div", {}, entry("PolyStrata", folder, button("Change folder", pickPolyStrata)),
    ...scripts.map((script) => drawScript(script, status)), drawAutoStart(scripts, start));
}

function drawScript(script, status) {
  const isMine = status?.script === script;
  const log = isMine && button("Log", () => call("open_polystrata_log"));
  if (isMine && status.phase !== "ended") return entry(scriptName(script), PHASES[status.phase], log, button("Stop", stopPolyStrata));
  const isBusy = status && status.phase !== "ended";
  const idle = isBusy ? "Stop the other one to start this" : "Runs in the background until you stop it or close HomeRig";
  const detail = isMine ? `It ended: ${status.problem ?? "it did not say why"}` : idle;
  return entry(scriptName(script), detail, log, !isBusy && button("Start", (event) => checkAndStart(event.currentTarget, script), { class: "solid" }));
}

function drawAutoStart(scripts, start) {
  const choice = el("select", { on: { change: (event) => setAutoStart(event.target.value || null) } },
    el("option", { value: "", text: "Off" }), ...scripts.map((script) => el("option", { value: script, text: scriptName(script), selected: script === start })));
  return el("label", { class: "switch" }, el("span", { text: "Start with HomeRig" }, el("small", { text: "Loads this model in the background each time HomeRig opens" })), choice);
}

const setAutoStart = async (script) => app.use(await call("set_polystrata_start", { script }));

async function redrawPolyStrata() {
  const shown = $("polystrata");
  if (!shown || !$("settings").open) return;
  // An open menu would close if it were drawn again.
  if (shown.contains(document.activeElement) && document.activeElement.tagName === "SELECT") look = setTimeout(redrawPolyStrata, 1500);
  else shown.replaceWith(await polyStrata());
}

async function pickPolyStrata() {
  app.use(await call("pick_polystrata"));
}

/** Two at once take twice the memory, so the second one needs a second click. */
async function checkAndStart(pressed, script) {
  const isSure = pressed.textContent === "Start anyway";
  if (!isSure && await call("polystrata_runs")) {
    pressed.textContent = "Start anyway";
    toast("PolyStrata is already running outside HomeRig. A second one needs the same memory again, so close the other one first, or connect to it with Another server.", 9);
    return;
  }
  pressed.disabled = true;
  if (app.use(await call("start_polystrata", { script }))) toast("PolyStrata is starting. Pick its model once it is running.");
  else pressed.disabled = false;
}

async function stopPolyStrata(event) {
  event.currentTarget.disabled = true;
  await call("stop_polystrata");
  await redrawPolyStrata();
}

function drawCodex(settings) {
  const connection = settings.connections.find((c) => c.kind === "codex");
  const detail = "Uses your plan through the Codex app on this PC";
  if (connection) return entry("ChatGPT plan", detail, button("Disconnect", async () => app.use(await call("delete_connection", { id: connection.id }))));
  return entry("ChatGPT plan", detail, button("Connect", connectCodex, { class: "solid" }));
}

async function connectCodex(event) {
  const pressed = event.currentTarget;
  pressed.disabled = true;
  pressed.textContent = "Connecting";
  const account = await call("codex_account");
  if (account && !account.signedIn) await signIn();
  else if (account) await addCodex();
  pressed.disabled = false;
  pressed.textContent = "Connect";
}

async function addCodex() {
  const connection = { id: "codex", kind: "codex", name: "ChatGPT plan", baseUrl: "", contextTokens: null };
  if (app.use(await call("save_connection", { connection, key: null }))) toast("Connected. Its models are in the model menu now.");
}

/** Signing in happens on OpenAI's page; this only waits for it. */
async function signIn() {
  if ((await call("codex_sign_in")) === undefined) return;
  toast("Sign in on the page that just opened.");
  for (let tries = 0; tries < 100 && $("settings").open; tries++) {
    await new Promise((done) => { setTimeout(done, 3000); });
    if ((await call("codex_account"))?.signedIn) {
      await addCodex();
      return;
    }
  }
}

function drawClaude() {
  return entry("Claude plan", "Opens Claude Code itself in the shell panel. Anthropic does not allow its plans in other apps' chats.",
    button("Open", () => { $("settings").close(); shell.open("claude"); }, { class: "solid" }));
}
