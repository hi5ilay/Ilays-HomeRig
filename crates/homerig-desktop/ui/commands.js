// The commands that work inside the window. Commands that stand for
// instructions to the model come from the Rust side.

import * as chat from "./chat.js";
import { $, call, toast } from "./dom.js";
import { showInfo } from "./info.js";
import * as settingsView from "./settings.js";
import * as shell from "./shell.js";
import * as voice from "./voice.js";

let app = {};
export const setup = (options) => { app = options; };

const inChat = (action) => (text) => (chat.currentId() ? action(text) : toast("Open a chat first."));

/** `takes` names what can follow the command. */
const COMMANDS = {
  new: { does: "Start a new chat", run: () => app.newChat() },
  model: { does: "Choose the model", run: () => settingsView.openModels() },
  mode: { does: "Choose what the agent may do on its own", run: () => settingsView.openModes() },
  plan: { does: "Plan a task without changing anything", takes: "task", run: plan },
  project: { does: "Add a project folder", run: () => app.addProject() },
  dashboard: { does: "Show engine speed, cache and hardware", run: () => app.showDashboard() },
  status: { does: "Show the model, context and project of this chat", run: status },
  compact: { does: "Summarize older messages to free up context", run: inChat(compact) },
  changes: { does: "Review the files changed in this chat", run: () => chat.reviewChanges() },
  undo: { does: "Undo the agent's last file changes", run: inChat(() => chat.undo()) },
  copy: { does: "Copy the last answer", run: copy },
  rename: { does: "Rename this chat", takes: "name", run: inChat(rename) },
  stop: { does: "Stop the agent", run: inChat(() => call("stop", { id: chat.currentId() })) },
  shell: { does: "Open a shell in the project", run: () => shell.open() },
  claude: { does: "Open Claude Code with your Claude plan", run: () => shell.open("claude") },
  codex: { does: "Open the Codex app's own screen", run: () => shell.open("codex") },
  connect: { does: "Connect PolyStrata, a subscription or an API key", run: () => settingsView.openSettings() },
  voice: { does: "Type with your voice", run: () => voice.dictate() },
  speak: { does: "Read the last answer aloud, or stop reading", run: () => voice.speak([...document.querySelectorAll("#items .body")].pop()) },
  separate: { does: "Start a chat in its own copy of the project", run: () => app.newSeparateChat() },
  web: { does: "Set up web search and the browser", run: () => settingsView.openSettings("tools") },
  hooks: { does: "Run your own commands along with the agent", run: () => settingsView.openSettings("commands") },
  sandbox: { does: "Keep commands inside the project", run: () => settingsView.openSettings("commands") },
  schedule: { does: "Start tasks at set times", run: () => settingsView.openSettings("schedules") },
  settings: { does: "Set up models, answers and MCP servers", run: () => settingsView.openSettings() },
  mcp: { does: "Add tools from MCP servers", run: () => settingsView.openMcp() },
  help: { does: "List every command", run: help },
};

const prompts = async () => (await call("project", { id: chat.currentId() }))?.commands ?? [];

export async function suggestions(query) {
  const inside = Object.entries(COMMANDS).map(([name, { does, takes, run }]) => ({ title: `/${name}`, detail: does, insert: name, run: takes ? null : run }));
  const outside = (await prompts()).filter(({ name }) => !COMMANDS[name]).map(({ name, description, kind }) => (
    { title: `/${name}`, detail: description, insert: name, tag: kind === "built-in" ? null : kind }));
  const matches = [...inside, ...outside].filter(({ title }) => title.includes(query));
  return matches.toSorted((a, b) => Number(b.title.startsWith(`/${query}`)) - Number(a.title.startsWith(`/${query}`)));
}

/** Runs the command in `text`. Returns `done`, `send` if it is for the
 * model, or `unknown`; then what was typed stays, so it can be fixed. */
export async function run(text) {
  const [, name, rest] = text.match(/^\/([\w-]+)(?:\s+([\s\S]*))?$/) ?? [];
  if (!name) return "send";
  if (Object.hasOwn(COMMANDS, name)) {
    await COMMANDS[name].run(rest?.trim() ?? "");
    return "done";
  }
  if ((await prompts()).some((prompt) => prompt.name === name)) return "send";
  toast(`There is no command /${name}. Type / to see them all.`);
  return "unknown";
}

async function plan(task) {
  if (!settingsView.use(await call("set_mode", { mode: "plan" }))) return;
  if (task) await app.send(task);
  else toast("Plan mode is on. Nothing will be changed.");
}

async function compact() {
  if (chat.isRunning()) return toast("Wait until this chat is done.");
  return app.work(chat.currentId(), () => call("compact", { id: chat.currentId() }));
}

async function rename(title) {
  const info = await call("rename_session", { id: chat.currentId(), title });
  if (!info) return;
  $("title").textContent = info.title;
  await app.refreshSessions();
}

async function copy() {
  const answer = [...document.querySelectorAll("#items .body")].pop();
  if (!answer) return toast("There is no answer to copy yet.");
  await navigator.clipboard.writeText(answer.innerText);
  return toast("Copied");
}

async function status() {
  const settings = app.settings();
  const project = await call("project", { id: chat.currentId() });
  const context = chat.context();
  showInfo("Status", [
    ["Model", settings.model ? settings.model.label || settings.model.model : "None picked"],
    ["Mode", settingsView.modeName(settings.mode)],
    ["Project", chat.folder() ?? settings.lastFolder ?? "None picked"],
    ["Git branch", project?.branch ?? "Not a Git project"],
    ["Project rules", project?.rules ?? "None. Type /init to write some."],
    ["Context", context ? `${context.used.toLocaleString()} of ${context.limit.toLocaleString()} tokens` : "Shown after the first answer"],
    ["Speed", context?.tokensPerSecond ? `${context.tokensPerSecond.toFixed(1)} tokens per second in the last answer` : "Shown after the first answer"],
  ]);
}

async function help() {
  const outside = (await prompts()).filter(({ name }) => !COMMANDS[name]).map(({ name, description }) => [`/${name}`, description]);
  const inside = Object.entries(COMMANDS).map(([name, { does, takes }]) => [`/${name}${takes ? ` ${takes}` : ""}`, does]);
  showInfo("Commands", [...inside, ...outside, ["@", "Mention a file from the project"]]);
}
