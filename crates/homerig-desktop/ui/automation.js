// Settings for the web, commands, hooks and schedules.

import { entry } from "./connect.js";
import { $, button, call, folderName, toast } from "./dom.js";

const EVENTS = { beforeCommand: "Before a command", afterEdit: "After an edit", afterTurn: "When the agent is done" };
const KEYED = ["brave", "tavily"];

let settings = null;
let use = () => {};

export function setup(options) {
  use = options.use;
  $("web-form").addEventListener("change", saveWeb);
  $("web-form").addEventListener("submit", (event) => event.preventDefault());
  $("sandbox").addEventListener("change", async () => { if (!use(await call("set_sandbox", { on: $("sandbox").checked }))) draw(settings); });
  $("hook-form").addEventListener("submit", addHook);
  $("schedule-form").addEventListener("submit", addSchedule);
  $("schedule-form").elements.repeat.addEventListener("change", drawRepeat);
}

export function draw(next) {
  settings = next;
  const web = $("web-form").elements;
  web.read.checked = settings.web.read;
  web.browser.checked = settings.web.browser;
  web.search.value = settings.web.search ?? "";
  web.searchUrl.value = settings.web.searchUrl;
  web.searchUrl.closest("label").hidden = settings.web.search !== "searxng";
  web.key.closest("label").hidden = !KEYED.includes(settings.web.search);
  $("sandbox").checked = settings.sandbox;
  $("hooks").replaceChildren(...settings.hooks.map((hook) => entry(hook.command, EVENTS[hook.event],
    button("Remove", () => save("save_hooks", { hooks: settings.hooks.filter((h) => h !== hook) })))));
  $("schedules").replaceChildren(...settings.schedules.map((schedule) => entry(schedule.name, `${when(schedule.repeat)} in ${folderName(schedule.folder)}`,
    button("Run now", async () => { if ((await call("run_schedule", { id: schedule.id })) !== undefined) $("settings").close(); }),
    button("Remove", () => save("save_schedules", { schedules: settings.schedules.filter((s) => s !== schedule) })))));
  const folder = $("schedule-form").elements.folder;
  const chosen = folder.value || settings.lastFolder;
  folder.replaceChildren(...(settings.projects ?? []).map((path) => new Option(folderName(path), path, false, path === chosen)));
}

const when = (repeat) => (repeat.type === "daily" ? `Daily at ${repeat.at}` : `Every ${repeat.minutes} minutes`);
const save = async (command, values) => use(await call(command, values));

async function saveWeb() {
  const web = $("web-form").elements;
  const next = { read: web.read.checked, browser: web.browser.checked, search: web.search.value || null, searchUrl: web.searchUrl.value };
  const key = web.key.value || null;
  if (await save("save_web", { web: next, key }) && key) {
    web.key.value = "";
    toast("Saved");
  }
}

async function addHook(event) {
  event.preventDefault();
  const { event: at, command } = event.target.elements;
  if (await save("save_hooks", { hooks: [...settings.hooks, { event: at.value, command: command.value.trim() }] })) event.target.reset();
}

function drawRepeat() {
  const fields = $("schedule-form").elements;
  const isDaily = fields.repeat.value === "daily";
  fields.at.closest("label").hidden = !isDaily;
  fields.minutes.closest("label").hidden = isDaily;
}

async function addSchedule(event) {
  event.preventDefault();
  const fields = event.target.elements;
  const repeat = fields.repeat.value === "daily" ? { type: "daily", at: fields.at.value } : { type: "every", minutes: Number(fields.minutes.value) };
  const schedule = { name: fields.name.value.trim(), prompt: fields.prompt.value.trim(), folder: fields.folder.value, repeat };
  if (!(await save("save_schedules", { schedules: [...settings.schedules, schedule] }))) return;
  event.target.reset();
  drawRepeat();
  toast("It runs while HomeRig is open.");
}
