// Starts the window and connects its parts.

import * as chat from "./chat.js";
import { $, button, call, el, folderName, toast } from "./dom.js";
import * as settingsView from "./settings.js";

let settings = null;
let sessions = [];
const working = new Set();
/** Updates that arrive before the window knows which chat they belong to. */
let held = null;

function drawSessions() {
  const groups = Map.groupBy(sessions, (session) => session.workspace);
  const nodes = [...groups].flatMap(([folder, list]) => [
    el("div", { class: "group", text: folderName(folder), title: folder }),
    ...list.map(drawSession),
  ]);
  $("sessions").replaceChildren(...nodes);
}

function drawSession(session) {
  const classes = ["session", session.id === chat.currentId() && "current", working.has(session.id) && "running"];
  return el("div", { class: classes.filter(Boolean).join(" ") },
    button(session.title, () => openChat(session.id), { class: "open", title: session.title }),
    button("Delete", (event) => deleteChat(event.currentTarget, session.id), { class: "delete", "aria-label": `Delete ${session.title}` }));
}

async function openChat(id) {
  await chat.open(id);
  drawSessions();
}

/** The first click asks, the second one deletes. */
async function deleteChat(target, id) {
  if (target.textContent !== "Sure?") {
    target.textContent = "Sure?";
    return;
  }
  if ((await call("delete_session", { id })) === undefined) return refreshSessions();
  if (id === chat.currentId()) chat.startNew();
  await refreshSessions();
}

async function refreshSessions() {
  sessions = (await call("sessions")) ?? sessions;
  drawSessions();
}

function drawSettings(next) {
  settings = next;
  const folder = settings.lastFolder;
  $("folder").textContent = folder ? folderName(folder) : "Pick a folder";
  $("folder").title = folder ?? "";
  $("folder").classList.toggle("missing", !folder);
  $("model").textContent = settings.model?.model ?? "Pick a model";
  $("model").title = settings.model?.model ?? "";
  $("model").classList.toggle("missing", !settings.model);
  $("mode").value = settings.mode;
  $("mode").classList.toggle("full", settings.mode === "full");
  chat.drawWelcome();
}

function welcome() {
  if (!settings) return null;
  const steps = [
    settings.connections.length === 0 && button("Connect a model server", settingsView.openSettings, { class: "primary" }),
    settings.connections.length > 0 && !settings.model && button("Pick a model", settingsView.openModels, { class: "primary" }),
    !settings.lastFolder && button("Pick a project folder", pickFolder),
  ].filter(Boolean);
  return el("div", { class: "welcome" },
    el("h2", { text: steps.length ? "Let's set up your rig" : "What are we building?" }),
    el("p", { class: "muted", text: steps.length ? "HomeRig works with the models on your own computer." : `Working in ${settings.lastFolder}` }),
    el("div", { class: "row" }, ...steps));
}

async function pickFolder() {
  const next = await call("pick_folder");
  if (!next) return;
  settingsView.use(next);
  // A chat belongs to one folder, so another folder means another chat.
  if (chat.currentId() !== null) newChat();
}

function newChat() {
  chat.startNew();
  drawSessions();
  $("message").focus();
}

async function send(event) {
  event?.preventDefault();
  const message = $("message").value.trim();
  if (!message || chat.isRunning() || $("send").disabled) return;
  if (!settings.model) return settingsView.openModels();
  $("send").disabled = true;
  held = [];
  const info = await call("send", { id: chat.currentId(), message });
  $("send").disabled = false;
  if (info) {
    $("message").value = "";
    fitMessage();
    working.add(info.id);
    chat.begin(info, message);
  }
  const waiting = held;
  held = null;
  waiting.forEach(receive);
  if (!info) return;
  // A new chat is listed at once, before it has been saved.
  const title = message.replace(/\s+/g, " ").slice(0, 60);
  if (!sessions.some((s) => s.id === info.id)) sessions = [{ ...info, title }, ...sessions];
  drawSessions();
}

function fitMessage() {
  const box = $("message");
  box.style.height = "auto";
  box.style.height = `${box.scrollHeight}px`;
}

function onKey(event) {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) send(event);
}

async function onClick(event) {
  const link = event.target.closest(".body a");
  if (link) {
    event.preventDefault();
    if (link.getAttribute("href")) await call("open_link", { url: link.href });
  }
  const copy = event.target.closest("[data-copy]");
  if (copy) {
    await navigator.clipboard.writeText(copy.closest(".code").querySelector("code").textContent);
    toast("Copied");
  }
}

function receive(payload) {
  if (held) return held.push(payload);
  if (payload.update.type === "finished") working.delete(payload.sessionId);
  return chat.update(payload);
}

async function start() {
  chat.setup({ welcome, onChanged: refreshSessions });
  settingsView.setup({ onSettings: drawSettings });
  $("new-chat").addEventListener("click", newChat);
  $("open-settings").addEventListener("click", settingsView.openSettings);
  $("model").addEventListener("click", settingsView.openModels);
  $("folder").addEventListener("click", pickFolder);
  $("mode").addEventListener("change", async (event) => {
    if (!settingsView.use(await call("set_mode", { mode: event.target.value }))) event.target.value = settings.mode;
  });
  $("composer").addEventListener("submit", send);
  $("message").addEventListener("keydown", onKey);
  $("message").addEventListener("input", fitMessage);
  $("stop").addEventListener("click", () => call("stop", { id: chat.currentId() }));
  document.addEventListener("click", onClick);
  await window.__TAURI__.event.listen("update", ({ payload }) => receive(payload));
  const boot = await call("boot");
  if (!boot) return;
  sessions = boot.sessions;
  settingsView.use(boot.settings);
  newChat();
}

start();
