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
  const installed = await call("polystrata");
  $("plans").replaceChildren(drawPolyStrata(installed), drawCodex(settings), drawClaude());
}

function drawPolyStrata(installed) {
  if (!installed) return entry("PolyStrata", "Start your models from here. The key is set up for you.", button("Choose its folder", pickPolyStrata, { class: "solid" }));
  const name = (script) => script.replace(/^run-/, "").replace(/\.(bat|sh)$/, "");
  return el("div", {}, entry("PolyStrata", installed.folder, button("Change folder", pickPolyStrata)),
    ...installed.scripts.map((script) => entry(name(script), "Runs in the shell panel until you close its tab", button("Start", (event) => checkAndStart(event.currentTarget, script, name(script)), { class: "solid" }))));
}

async function pickPolyStrata() {
  app.use(await call("pick_polystrata"));
}

/** Two at once take twice the memory, so the second one needs a second click. */
async function checkAndStart(pressed, script, name) {
  const isSure = pressed.textContent === "Start anyway";
  if (!isSure && await call("polystrata_runs")) {
    pressed.textContent = "Start anyway";
    toast("PolyStrata is already running. A second one needs the same memory again, so close the other one first, or connect to it with Another server.", 9);
    return;
  }
  await startPolyStrata(script, name);
}

async function startPolyStrata(script, name) {
  $("settings").close();
  await shell.openWith(name, async (cols, rows) => {
    const started = await call("start_polystrata", { script, cols, rows });
    if (!started) return undefined;
    app.use(started.settings);
    toast("PolyStrata is starting. Pick its model once it is ready.");
    return started.terminal;
  });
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
