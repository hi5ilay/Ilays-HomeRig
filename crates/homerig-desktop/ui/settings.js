// Model servers, the menus for model and mode, and MCP servers.

import * as automation from "./automation.js";
import * as connect from "./connect.js";
import * as voice from "./voice.js";
import { $, button, call, el, toast } from "./dom.js";
import { menuItem, openMenu, redraw } from "./menu.js";

const MODES = {
  plan: ["Plan only", "Looks around, changes nothing"],
  ask: ["Ask first", "Asks before each edit and command"],
  autoEdit: ["Edit freely", "Edits on its own, asks for commands"],
  full: ["Full access", "Never asks. It can change anything on this PC"],
};

let settings = null;
let onSettings = () => {};
let editing = null;

export const modeName = (mode) => MODES[mode][0];

export function setup(options) {
  onSettings = options.onSettings;
  $("settings").querySelector("[data-close]").addEventListener("click", () => $("settings").close());
  document.querySelectorAll("[data-cancel]").forEach((b) => b.addEventListener("click", closeForms));
  connect.setup({ use, edit });
  automation.setup({ use });
  document.querySelectorAll("#settings nav button").forEach((b) => b.addEventListener("click", () => showPart(b.dataset.part)));
  $("options-form").addEventListener("change", saveOptions);
  $("options-form").addEventListener("submit", (event) => event.preventDefault());
  $("add-mcp").addEventListener("click", () => { closeForms(); $("mcp-form").hidden = false; $("mcp-form").elements.name.focus(); });
  $("connection-form").addEventListener("submit", saveConnection);
  $("mcp-form").addEventListener("submit", addMcpServer);
}

export function use(next) {
  if (!next) return false;
  settings = next;
  drawConnections();
  drawOptions();
  drawMcpServers();
  automation.draw(settings);
  voice.draw(settings);
  onSettings(next);
  return true;
}

function showPart(part) {
  document.querySelectorAll("#settings nav button").forEach((b) => b.setAttribute("aria-current", String(b.dataset.part === part)));
  document.querySelectorAll("#settings section").forEach((section) => { section.hidden = section.dataset.part !== part; });
}

export async function openSettings(part = "models") {
  // Clicked before the app has loaded.
  if (!settings) return;
  showPart(part);
  closeForms();
  if (!$("settings").open) $("settings").showModal();
  connect.draw(settings);
  await drawFound();
}

const { entry } = connect;

function drawConnections() {
  if ($("settings").open) connect.draw(settings);
  $("connections").replaceChildren(...settings.connections.filter((c) => c.kind !== "codex").map((connection) => entry(connection.name, connection.baseUrl,
    button("Edit", () => edit(connection)),
    button("Remove", async () => use(await call("delete_connection", { id: connection.id }))))));
}

const plainAddress = (url) => url.replace("localhost", "127.0.0.1").replace(/\/+$/, "").replace(/\/v1$/, "");

async function drawFound() {
  const found = (await call("detect_servers")) ?? [];
  const known = new Set(settings.connections.map((c) => plainAddress(c.baseUrl)));
  const fresh = found.filter((server) => !known.has(plainAddress(server.baseUrl)));
  $("found").replaceChildren(...fresh.map((server) => entry(`${server.name}, found on this PC`,
    server.needsKey ? `${server.baseUrl}, needs its API key` : server.baseUrl,
    button("Connect", () => edit({ id: "", kind: "local", name: server.name, baseUrl: server.baseUrl, contextTokens: null }, server.needsKey)))));
}

function edit(connection, needsKey = false) {
  closeForms();
  const form = $("connection-form");
  const fields = form.elements;
  editing = connection;
  const isOnline = connection.kind !== "local";
  $("key-help").textContent = isOnline ? "Kept in Windows Credential Manager." : "Leave empty if the server has none. Kept in Windows Credential Manager.";
  fields.baseUrl.closest("label").hidden = isOnline;
  fields.name.value = connection.name;
  fields.baseUrl.value = connection.baseUrl;
  fields.contextTokens.value = connection.contextTokens ?? "";
  fields.key.placeholder = connection.id ? "Unchanged" : "";
  form.hidden = false;
  form.scrollIntoView({ block: "nearest" });
  (needsKey ? fields.key : fields.name).focus();
}

function closeForms() {
  editing = null;
  for (const form of [$("connection-form"), $("mcp-form")]) {
    form.reset();
    form.hidden = true;
  }
}

async function saveConnection(event) {
  event.preventDefault();
  const fields = event.target.elements;
  const connection = {
    id: editing.id,
    kind: editing.kind,
    name: fields.name.value,
    baseUrl: fields.baseUrl.value,
    contextTokens: Number(fields.contextTokens.value) || null,
  };
  if (!use(await call("save_connection", { connection, key: fields.key.value || null }))) return;
  closeForms();
  toast("Saved. Pick a model in the model menu.");
  await drawFound();
}

function drawOptions() {
  const fields = $("options-form").elements;
  for (const [name, value] of Object.entries(settings.options)) fields[name].value = value ?? "";
}

async function saveOptions() {
  const fields = $("options-form").elements;
  const number = (name) => (fields[name].value.trim() === "" ? null : Number(fields[name].value));
  const options = { temperature: number("temperature"), topP: number("topP"), maxTokens: number("maxTokens"), effort: fields.effort.value || null };
  if (!use(await call("set_options", { options }))) drawOptions();
}

export async function openMcp() {
  await openSettings("tools");
  $("add-mcp").click();
}

export function openModes() {
  openMenu($("mode"), ...Object.entries(MODES).map(([mode, [title, detail]]) => menuItem({
    title, detail, checked: settings.mode === mode,
    click: async () => use(await call("set_mode", { mode })),
  })));
}

export async function openModels() {
  if (settings.connections.length === 0) return openSettings();
  const lists = new Map(settings.connections.map((c) => [c, [el("p", { text: "Looking for models" })]]));
  const content = () => [
    ...[...lists].flatMap(([connection, list]) => [el("div", { class: "label", text: connection.name }), ...list]),
    el("hr"),
    menuItem({ title: "Connect more models", click: () => openSettings() }),
  ];
  openMenu($("model"), ...content());
  return Promise.all(settings.connections.map(async (connection) => {
    lists.set(connection, await modelItems(connection));
    redraw($("model"), ...content());
  }));
}

async function modelItems(connection) {
  let models;
  try {
    models = await window.__TAURI__.core.invoke("list_models", { connectionId: connection.id });
  } catch (problem) {
    const change = async () => { await openSettings(); if (connection.kind !== "codex") edit(connection, true); };
    return [el("p", { class: "problem", text: problem }), menuItem({ title: "Change this server", click: change })];
  }
  if (models.length === 0) return [el("p", { text: "This server has no models." })];
  return models.map((model) => menuItem({
    title: model.label,
    detail: model.loaded ? "Loaded" : null,
    checked: settings.model?.connectionId === connection.id && settings.model.model === model.id,
    click: async () => use(await call("choose_model", { choice: { connectionId: connection.id, model: model.id, label: model.label } })),
  }));
}

function drawMcpServers() {
  $("mcp-list").replaceChildren(...settings.mcpServers.map((server) => entry(server.name, [server.command, ...server.args].join(" "),
    button("Remove", () => saveMcp(settings.mcpServers.filter((s) => s !== server))))));
}

const saveMcp = async (servers) => use(await call("save_mcp_servers", { servers }));

async function addMcpServer(event) {
  event.preventDefault();
  const fields = event.target.elements;
  const args = fields.args.value.split("\n").map((line) => line.trim()).filter(Boolean);
  const server = { name: fields.name.value.trim(), command: fields.command.value.trim(), args, env: {} };
  if (await saveMcp([...settings.mcpServers, server])) closeForms();
}

