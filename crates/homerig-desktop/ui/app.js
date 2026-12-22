// Starts the window and connects its parts.

import * as chat from "./chat.js";
import { $, button, call, drawIcons, el, folderName, icon, toast } from "./dom.js";
import { setupMenu } from "./menu.js";
import * as settingsView from "./settings.js";

let settings = null;
let sessions = [];
const working = new Set();
/** Updates that arrive before the window knows which chat they belong to. */
let held = null;

function age(time) {
  const minutes = Math.floor((Date.now() - time) / 60_000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m`;
  return minutes < 1440 ? `${Math.floor(minutes / 60)}h` : `${Math.floor(minutes / 1440)}d`;
}

function drawSessions() {
  const groups = Map.groupBy(sessions, (session) => session.workspace);
  $("sessions").replaceChildren(...[...groups].flatMap(([folder, list]) => [
    el("div", { class: "group", text: folderName(folder), title: folder }),
    ...list.map(drawSession),
  ]));
}

function drawSession(session) {
  const isRunning = working.has(session.id);
  const classes = ["session", session.id === chat.currentId() && "current", isRunning && "running"];
  const remove = button("", (event) => deleteChat(event.currentTarget, session.id), { class: "delete", "aria-label": `Delete ${session.title}` });
  remove.append(icon("close"));
  return el("div", { class: classes.filter(Boolean).join(" ") },
    button(session.title, () => openChat(session.id), { class: "open", title: session.title }),
    el("span", { class: "age", text: isRunning ? "" : age(session.updatedMs) }), !isRunning && remove);
}

async function openChat(id) {
  await chat.open(id);
  fitMessage();
  drawSessions();
}

/** The first click asks, the second one deletes. */
async function deleteChat(target, id) {
  if (target.textContent !== "Delete?") {
    target.textContent = "Delete?";
    return;
  }
  if ((await call("delete_session", { id })) !== undefined && id === chat.currentId()) chat.startNew();
  await refreshSessions();
}

async function refreshSessions() {
  sessions = (await call("sessions")) ?? sessions;
  drawSessions();
}

function drawSettings(next) {
  settings = next;
  const { lastFolder: folder, model, mode, connections } = settings;
  setControl("folder", folder ? folderName(folder) : "Choose folder", folder);
  setControl("model", model ? model.label || model.model : "Choose model", model);
  $("mode").querySelector("span").textContent = settingsView.modeName(mode);
  $("hint").hidden = connections.length > 0;
  if (connections.length === 0) {
    $("hint").replaceChildren(button("Connect a model server to start", settingsView.openSettings, { class: "text-button wanted", style: "margin: auto" }));
  }
}

function setControl(id, text, isSet) {
  $(id).querySelector("span").textContent = text;
  $(id).title = text;
  $(id).classList.toggle("wanted", !isSet);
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
  if (!message || chat.isRunning() || held) return;
  if (!settings.model) return settingsView.openModels();
  held = [];
  const info = await call("send", { id: chat.currentId(), message });
  if (info) {
    $("message").value = "";
    working.add(info.id);
    await chat.begin(info, message);
    fitMessage();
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
  $("send").disabled = !box.value.trim();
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

function connectControls() {
  $("new-chat").addEventListener("click", newChat);
  $("open-settings").addEventListener("click", settingsView.openSettings);
  $("model").addEventListener("click", settingsView.openModels);
  $("mode").addEventListener("click", settingsView.openModes);
  $("folder").addEventListener("click", pickFolder);
  $("toggle-sidebar").addEventListener("click", () => document.body.classList.toggle("no-sidebar"));
  $("composer").addEventListener("submit", send);
  $("message").addEventListener("input", fitMessage);
  $("message").addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) send(event);
  });
  $("stop").addEventListener("click", () => call("stop", { id: chat.currentId() }));
  document.addEventListener("click", onClick);
  const appWindow = window.__TAURI__.window.getCurrentWindow();
  document.querySelectorAll("[data-window]").forEach((b) => b.addEventListener("click", () => appWindow[b.dataset.window]()));
}

async function start() {
  drawIcons();
  setupMenu();
  chat.setup({ onChanged: refreshSessions });
  settingsView.setup({ onSettings: drawSettings });
  connectControls();
  await window.__TAURI__.event.listen("update", ({ payload }) => receive(payload));
  const boot = await call("boot");
  if (!boot) return;
  sessions = boot.sessions;
  settingsView.use(boot.settings);
  newChat();
}

start();
