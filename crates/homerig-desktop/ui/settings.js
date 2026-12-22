// Model servers, the model picker and MCP servers.

import { $, button, call, el } from "./dom.js";

let settings = null;
let onSettings = () => {};
let editing = null;

export function setup(options) {
  onSettings = options.onSettings;
  document.querySelectorAll("[data-close]").forEach((b) => b.addEventListener("click", () => b.closest("dialog").close()));
  $("add-connection").addEventListener("click", () => edit({ id: "", name: "", baseUrl: "", contextTokens: null }));
  $("cancel-connection").addEventListener("click", closeForm);
  $("connection-form").addEventListener("submit", saveConnection);
  $("mcp-form").addEventListener("submit", addMcpServer);
}

export function use(next) {
  if (!next) return false;
  settings = next;
  drawConnections();
  drawMcpServers();
  onSettings(next);
  return true;
}

export async function openSettings() {
  closeForm();
  $("settings").showModal();
  await drawFound();
}

function drawConnections() {
  const entries = settings.connections.map((connection) => el("div", { class: "entry" },
    el("div", {}, el("div", { text: connection.name }), el("div", { class: "muted small", text: connection.baseUrl })),
    button("Edit", () => edit(connection)),
    button("Remove", async () => use(await call("delete_connection", { id: connection.id })))));
  $("connections").replaceChildren(...entries);
}

async function drawFound() {
  const found = (await call("detect_servers")) ?? [];
  const known = new Set(settings.connections.map((c) => c.baseUrl.replace("localhost", "127.0.0.1").replace(/\/+$/, "").replace(/\/v1$/, "")));
  const fresh = found.filter((server) => !known.has(server.baseUrl.replace(/\/v1$/, "")));
  $("found").replaceChildren(...fresh.map((server) => el("div", { class: "entry" },
    el("div", {}, el("div", { text: `Found: ${server.name}` }),
      el("div", { class: "muted small", text: server.needsKey ? `${server.baseUrl}, needs an API key` : server.baseUrl })),
    button("Add", () => edit({ id: "", name: server.name, baseUrl: server.baseUrl, contextTokens: null }, server.needsKey)))));
}

function edit(connection, needsKey = false) {
  const form = $("connection-form");
  editing = connection;
  form.baseUrl.value = connection.baseUrl;
  form.contextTokens.value = connection.contextTokens ?? "";
  form.key.value = "";
  form.key.placeholder = connection.id ? "Unchanged" : "";
  form.elements.name.value = connection.name;
  form.hidden = false;
  $("add-connection").hidden = true;
  (needsKey ? form.key : form.elements.name).focus();
}

function closeForm() {
  editing = null;
  $("connection-form").reset();
  $("connection-form").hidden = true;
  $("add-connection").hidden = false;
}

async function saveConnection(event) {
  event.preventDefault();
  const fields = event.target.elements;
  const connection = {
    id: editing.id,
    name: fields.name.value,
    baseUrl: fields.baseUrl.value,
    contextTokens: Number(fields.contextTokens.value) || null,
  };
  const key = fields.key.value || null;
  if (!use(await call("save_connection", { connection, key }))) return;
  closeForm();
  await drawFound();
}

export async function openModels() {
  if (settings.connections.length === 0) return openSettings();
  $("models").showModal();
  const sections = settings.connections.map((connection) => {
    const list = el("div", {}, el("p", { class: "muted", text: "Looking for models" }));
    loadModels(connection, list);
    return el("section", {}, el("h3", { text: connection.name }), list);
  });
  $("model-list").replaceChildren(...sections);
}

async function loadModels(connection, list) {
  let models;
  try {
    models = await window.__TAURI__.core.invoke("list_models", { connectionId: connection.id });
  } catch (problem) {
    const change = button("Change this server", () => { $("models").close(); openSettings(); edit(connection, true); });
    list.replaceChildren(el("p", { class: "problem", text: problem }), change);
    return;
  }
  const isChosen = (id) => settings.model?.connectionId === connection.id && settings.model.model === id;
  const entries = models.map((model) => el("button", {
    type: "button", class: "model", "aria-pressed": String(isChosen(model.id)),
    on: { click: () => choose(connection, model) },
  }, el("span", { text: model.label }), model.loaded && el("span", { class: "muted small", text: "Loaded" })));
  list.replaceChildren(...(entries.length ? entries : [el("p", { class: "muted", text: "This server has no models." })]));
}

async function choose(connection, model) {
  const choice = { connectionId: connection.id, model: model.id };
  if (use(await call("choose_model", { choice }))) $("models").close();
}

function drawMcpServers() {
  $("mcp-list").replaceChildren(...settings.mcpServers.map((server) => el("div", { class: "entry" },
    el("div", {}, el("div", { text: server.name }), el("div", { class: "muted small", text: [server.command, ...server.args].join(" ") })),
    button("Remove", () => saveMcp(settings.mcpServers.filter((s) => s !== server))))));
}

const saveMcp = async (servers) => use(await call("save_mcp_servers", { servers }));

async function addMcpServer(event) {
  event.preventDefault();
  const form = event.target;
  const fields = form.elements;
  const args = fields.args.value.split("\n").map((line) => line.trim()).filter(Boolean);
  const server = { name: fields.name.value.trim(), command: fields.command.value.trim(), args, env: {} };
  if (await saveMcp([...settings.mcpServers, server])) form.reset();
}
