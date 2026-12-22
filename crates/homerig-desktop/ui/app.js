// Starts the window and connects its parts.

import * as chat from "./chat.js";
import * as commands from "./commands.js";
import * as dashboard from "./dashboard.js";
import { $, button, call, drawIcons, el, folderName, toast } from "./dom.js";
import { setupInfo, showInfo } from "./info.js";
import { menuItem, openMenu, setupMenu } from "./menu.js";
import * as pictures from "./pictures.js";
import * as settingsView from "./settings.js";
import * as shell from "./shell.js";
import * as sidebar from "./sidebar.js";
import * as suggest from "./suggest.js";
import * as voice from "./voice.js";

let settings = null;
/** Updates that arrive before the window knows which chat they belong to. */
let held = null;
/** Whether the next new chat gets its own copy of the project. */
let isSeparate = false;

function drawSettings(next) {
  settings = next;
  sidebar.useSettings(settings);
  const { model, mode, connections } = settings;
  drawFolder();
  setControl("model", model ? model.label || model.model : "Choose model", model);
  $("mode").querySelector("span").textContent = settingsView.modeName(mode);
  $("hint").replaceChildren(connections.length > 0 ? "Type / for commands and @ to mention a file"
    : button("Connect a model to start", () => settingsView.openSettings(), { class: "text-button wanted" }));
}

/** A chat stays in its own folder; a new one uses the current project. */
function drawFolder() {
  const folder = chat.folder() ?? settings.lastFolder;
  const copy = chat.branch() ?? (isSeparate && !chat.currentId() ? "separate copy" : null);
  setControl("folder", folder ? `${folderName(folder)}${copy ? `, ${copy}` : ""}` : "Choose project", folder);
  $("headline").textContent = folder ? `What should we build in ${folderName(folder)}?` : "What should we build?";
}

function setControl(id, text, isSet) {
  $(id).querySelector("span").textContent = text;
  $(id).title = text;
  $(id).classList.toggle("wanted", !isSet);
}

function openProjects() {
  const current = chat.folder() ?? settings.lastFolder;
  openMenu($("folder"),
    ...(settings.projects ?? []).map((folder) => menuItem({ title: folderName(folder), detail: folder, checked: folder === current, click: () => newChatIn(folder) })),
    settings.projects?.length > 0 && el("hr"),
    menuItem({ title: "Work in a separate copy", detail: "A new Git branch from the last commit, so chats can work side by side", checked: isSeparate && !chat.currentId(), click: () => (isSeparate && !chat.currentId() ? newChat() : newSeparateChat()) }),
    menuItem({ title: "Add a folder", click: addProject }));
}

async function addProject() {
  if (settingsView.use(await call("pick_folder"))) newChat();
}

async function newChatIn(folder) {
  if (settingsView.use(await call("use_project", { folder }))) newChat();
}

function newSeparateChat() {
  newChat();
  isSeparate = true;
  drawFolder();
}

function newChat() {
  isSeparate = false;
  dashboard.show(false);
  chat.startNew();
  drawFolder();
  sidebar.draw();
  $("message").focus();
}

async function openChat(id) {
  dashboard.show(false);
  await chat.open(id);
  drawFolder();
  fitMessage();
  sidebar.draw();
}

function showDashboard() {
  dashboard.show(true);
  sidebar.draw();
}

async function submit(event) {
  event?.preventDefault();
  const text = $("message").value.trim();
  if ((!text && !pictures.any()) || held) return;
  suggest.close();
  const outcome = text.startsWith("/") ? await commands.run(text) : "send";
  if (outcome === "done") clearMessage();
  else if (outcome === "send") await send(text);
}

function clearMessage() {
  $("message").value = "";
  fitMessage();
}

async function send(message) {
  if (chat.isRunning() || held) return undefined;
  if (!settings.model) return settingsView.openModels();
  if (!chat.folder() && !settings.lastFolder) return openProjects();
  held = [];
  const info = await call("send", { id: chat.currentId(), message, images: pictures.names(), separate: isSeparate && !chat.currentId() });
  if (info) {
    const images = pictures.urls();
    $("message").value = "";
    pictures.clear();
    sidebar.working.add(info.id);
    await chat.begin(info, message, images);
    isSeparate = false;
    drawFolder();
    fitMessage();
    sidebar.addSession({ ...info, title: info.title === "New chat" ? message.replace(/\s+/g, " ").slice(0, 60) : info.title });
  }
  return release();
}

/** Runs something in a chat that is not a message, such as /compact. */
async function work(id, start) {
  held = [];
  if ((await start()) !== undefined) {
    sidebar.working.add(id);
    chat.beginWork();
    sidebar.draw();
  }
  release();
}

function release() {
  const waiting = held;
  held = null;
  waiting.forEach(receive);
}

function receive(payload) {
  if (held) return held.push(payload);
  const { sessionId, update } = payload;
  if (update.type === "finished") {
    sidebar.working.delete(sessionId);
    dashboard.drawUsage();
  }
  if (update.event?.type === "context") dashboard.measure(update.event);
  return chat.update(payload);
}

function fitMessage() {
  const box = $("message");
  box.style.height = "auto";
  box.style.height = `${box.scrollHeight}px`;
  $("send").disabled = !box.value.trim() && !pictures.any();
}

async function onClick(event) {
  const link = event.target.closest(".body a, #info a");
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

function connectControls() {
  const clicks = {
    "new-chat": newChat, "open-dashboard": showDashboard, strip: showDashboard, "add-project": addProject, folder: openProjects,
    "open-settings": () => settingsView.openSettings(), "engine-connect": () => settingsView.openSettings(), model: settingsView.openModels, mode: settingsView.openModes,
    dictate: voice.dictate,
    "toggle-sidebar": () => document.body.classList.toggle("no-sidebar"),
    stop: () => call("stop", { id: chat.currentId() }),
  };
  for (const [id, click] of Object.entries(clicks)) $(id).addEventListener("click", () => click());
  $("composer").addEventListener("submit", submit);
  $("message").addEventListener("input", fitMessage);
  $("message").addEventListener("keydown", (event) => {
    if (event.isComposing || suggest.onKey(event)) return;
    if (event.key === "Enter" && !event.shiftKey) submit(event);
  });
  document.addEventListener("click", onClick);
  const appWindow = window.__TAURI__.window.getCurrentWindow();
  document.querySelectorAll("[data-window]").forEach((b) => b.addEventListener("click", () => appWindow[b.dataset.window]()));
}

async function start() {
  drawIcons();
  setupMenu();
  setupInfo();
  sidebar.setup({ newChat, newChatIn, openChat, useSettings: settingsView.use, isDashboard: dashboard.isOpen });
  chat.setup({ onChanged: sidebar.refresh });
  settingsView.setup({ onSettings: drawSettings });
  commands.setup({ newChat, newSeparateChat, addProject, showDashboard, send, work, settings: () => settings, refreshSessions: sidebar.refresh });
  suggest.setup({
    commands: commands.suggestions,
    files: async (query) => ((await call("suggest", { id: chat.currentId(), query })) ?? []).map((path) => ({ title: folderName(path), detail: path, insert: path })),
  });
  connectControls();
  pictures.setup({ onChange: fitMessage });
  await voice.setup({ use: settingsView.use, openSettings: settingsView.openSettings });
  await shell.setup();
  const { listen } = window.__TAURI__.event;
  await listen("update", ({ payload }) => receive(payload));
  await listen("problem", ({ payload }) => toast(payload));
  await listen("scheduled", ({ payload }) => { sidebar.working.add(payload.id); sidebar.addSession(payload); toast(`${payload.title} started`); });
  const boot = await call("boot");
  if (!boot) return;
  sidebar.useSessions(boot.sessions);
  settingsView.use(boot.settings);
  dashboard.setup({ model: () => settings.model, settings: () => settings, explain: showInfo });
  newChat();
}

start();
