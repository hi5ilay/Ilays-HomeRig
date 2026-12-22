// Projects and their chats.

import * as chat from "./chat.js";
import { $, button, call, el, folderName, icon, toast } from "./dom.js";
import { menuItem, openMenu } from "./menu.js";

let app = {};
let sessions = [];
let projects = [];
let current = null;
const closed = new Set();
export const working = new Set();

export const setup = (options) => { app = options; };

export function useSettings(settings) {
  projects = settings.projects ?? [];
  current = settings.lastFolder;
  draw();
}

export function useSessions(next) {
  sessions = next;
  draw();
}

/** Lists a new chat at once, before it has been saved. */
export function addSession(session) {
  if (!sessions.some((s) => s.id === session.id)) sessions = [session, ...sessions];
  draw();
}

export async function refresh() {
  useSessions((await call("sessions")) ?? sessions);
}

function age(time) {
  const minutes = Math.floor((Date.now() - time) / 60_000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m`;
  return minutes < 1440 ? `${Math.floor(minutes / 60)}h` : `${Math.floor(minutes / 1440)}d`;
}

export function draw() {
  $("sessions").replaceChildren(...(projects.length ? projects.map(drawProject) : [
    el("p", { class: "none", text: "Add a folder to start working in it." })]));
}

function drawProject(folder) {
  const chats = sessions.filter((session) => (session.project ?? session.workspace) === folder);
  const isOpen = !closed.has(folder);
  const toggle = () => {
    if (isOpen) closed.add(folder);
    else closed.delete(folder);
    draw();
  };
  const more = button("", (event) => projectMenu(event.currentTarget, folder), { class: "icon-button", "aria-label": `More for ${folderName(folder)}` });
  more.append(icon("more"));
  const add = button("", () => app.newChatIn(folder), { class: "icon-button", "aria-label": `New chat in ${folderName(folder)}` });
  add.append(icon("plus"));
  const name = button("", toggle, { class: "open", title: folder, "aria-expanded": String(isOpen) });
  name.append(icon("folder"), el("span", { text: folderName(folder) }));
  return el("section", { class: `project${folder === current ? " chosen" : ""}` },
    el("div", { class: "project-head" }, name, more, add),
    ...(isOpen ? chats.map(drawSession) : []),
    isOpen && chats.length === 0 && el("p", { class: "none", text: "No chats yet" }));
}

function projectMenu(anchor, folder) {
  openMenu(anchor,
    menuItem({ title: "New chat here", click: () => app.newChatIn(folder) }),
    menuItem({ title: "Show the folder", click: () => call("show_project", { folder }) }),
    menuItem({ title: "Remove from the list", detail: "The folder and its chats are kept", click: async () => app.useSettings(await call("remove_project", { folder })) }));
}

function drawSession(session) {
  const isRunning = working.has(session.id);
  const classes = ["session", session.id === chat.currentId() && !app.isDashboard() && "current", isRunning && "running"];
  const remove = button("", (event) => deleteChat(event.currentTarget, session.id), { class: "delete", "aria-label": `Delete ${session.title}` });
  remove.append(icon("close"));
  return el("div", { class: classes.filter(Boolean).join(" ") },
    button(session.title, () => app.openChat(session.id), { class: "open", title: session.branch ? `${session.title}, on ${session.branch}` : session.title }),
    el("span", { class: "age", text: isRunning ? "" : age(session.updatedMs) }), !isRunning && remove);
}

/** The first click asks, the second one deletes. */
async function deleteChat(target, id) {
  if (target.textContent !== "Delete?") {
    target.textContent = "Delete?";
    return;
  }
  const note = await call("delete_session", { id });
  if (note) toast(note);
  if (note !== undefined && id === chat.currentId()) app.newChat();
  await refresh();
}
