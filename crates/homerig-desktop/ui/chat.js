// The open chat: shows it, and keeps it up to date while the agent works.

import { $, button, call, el, smoothly, toast } from "./dom.js";
import { approvalView, counts, failure, fileDiff, notice, planView } from "./items.js";
import { Timeline } from "./timeline.js";

const transcript = $("transcript");
const timeline = new Timeline($("items"), () => showChanges(true));
let current = { id: null, running: false };
let onChanged = () => {};
let lastContext = null;

export const currentId = () => current.id;
export const isRunning = () => current.running;
/** The project, also when the chat works in a copy of it. */
export const folder = () => current.folder ?? null;
export const branch = () => current.branch ?? null;
const place = (info) => ({ folder: info.project ?? info.workspace, branch: info.branch });
export const context = () => lastContext;

export function setup(options) {
  onChanged = options.onChanged;
  $("undo").addEventListener("click", undo);
  $("toggle-changes").addEventListener("click", () => showChanges($("changes").hidden));
  $("close-changes").addEventListener("click", () => showChanges(false));
}

export function startNew() {
  current = { id: null, running: false };
  $("title").textContent = "";
  drawContext(null);
  timeline.reset(true);
  drawPlan([]);
  drawApproval(null);
  drawChanges([]);
  setRunning(false);
  setEmpty(true);
}

function setEmpty(isEmpty) {
  $("main").classList.toggle("empty", isEmpty);
  $("message").placeholder = isEmpty ? "Describe a task" : "Ask for a follow-up";
}

export async function open(id) {
  const view = await call("open_session", { id });
  if (view) show(view);
}

function show(view) {
  current = { id: view.info.id, running: view.running, ...place(view.info) };
  setEmpty(false);
  $("title").textContent = view.info.title;
  $("title").title = view.info.workspace;
  timeline.draw(view.items, view.running);
  drawPlan(view.running ? view.plan : []);
  drawApproval(view.approval);
  drawChanges(view.changes);
  drawContext(null);
  setRunning(view.running);
  drawResume(view.canResume);
  transcript.scrollTop = transcript.scrollHeight;
}

/** Shows a message that was just sent. Resolves once it is on the page. */
export async function begin(info, text, images) {
  const showIt = () => {
    setEmpty(false);
    current = { ...current, id: info.id, ...place(info) };
    $("title").textContent ||= text.split("\n")[0].slice(0, 60);
    $("title").title = info.workspace;
    timeline.user(text, images);
    drawPlan([]);
    setRunning(true);
    transcript.scrollTop = transcript.scrollHeight;
  };
  if (current.id === null) await smoothly(showIt);
  else showIt();
}

/** The agent works without a new message, for example on a summary. */
export function beginWork() {
  timeline.endTurn();
  setRunning(true);
  transcript.scrollTop = transcript.scrollHeight;
}

export function reviewChanges() {
  if ($("toggle-changes").hidden) toast("The agent has not changed any files in this chat.");
  else showChanges(true);
}

export function update({ sessionId, update: change }) {
  if (sessionId === current.id) {
    // Only follow along if the reader is already at the end.
    const atEnd = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 80;
    apply(change);
    if (atEnd) transcript.scrollTop = transcript.scrollHeight;
  }
  if (change.type === "finished") onChanged();
}

function apply(change) {
  if (change.type === "finished") return finish(change.error);
  if (change.type === "reply") timeline.reply(change);
  else if (change.type === "approval") drawApproval(change.request);
  else applyEvent(change.event);
  return drawWaiting();
}

function applyEvent(event) {
  switch (event.type) {
    case "toolStart": return timeline.startTool(event);
    case "toolEnd":
      drawApproval(null);
      return timeline.finishTool(event);
    case "plan": return drawPlan(event.steps);
    case "notice": return timeline.add(notice(event.text));
    case "context": return drawContext(event);
    default: return undefined;
  }
}

function drawContext(event) {
  lastContext = event;
  $("context").hidden = !event;
  if (!event) return;
  const speed = event.tokensPerSecond ? `${event.tokensPerSecond.toFixed(1)} tok/s, ` : "";
  $("context").textContent = `${speed}${Math.round((event.used / event.limit) * 100)}% context`;
  $("context").title = `${event.used.toLocaleString()} of ${event.limit.toLocaleString()} tokens used`;
}

async function finish(error) {
  setRunning(false);
  drawApproval(null);
  drawPlan([]);
  timeline.endTurn();
  if (error) timeline.add(failure(error));
  transcript.scrollTop = transcript.scrollHeight;
  const { id } = current;
  const view = await call("open_session", { id });
  if (!view || current.id !== id) return;
  drawChanges(view.changes);
  drawResume(view.canResume);
  transcript.scrollTop = transcript.scrollHeight;
}

/** Offered while the last turn is not done. */
function drawResume(canResume) {
  $("items").querySelector(".resume")?.remove();
  if (canResume && !current.running) $("items").append(el("div", { class: "resume" }, button("Resume", resume, { class: "solid" }), el("small", { text: "Goes on where it stopped" })));
}

async function resume(event) {
  event.currentTarget.disabled = true;
  const view = await call("resume", { id: current.id });
  if (view) show(view);
  else drawResume(true);
}

function setRunning(running) {
  current = { ...current, running };
  $("stop").hidden = !running;
  $("send").hidden = running;
  $("undo").disabled = running;
  if (running) drawResume(false);
  drawWaiting();
}

/** Something always moves while the agent works, so it never looks stuck. */
function drawWaiting() {
  $("items").querySelector(".waiting")?.remove();
  const isQuiet = !timeline.steps && !timeline.body && $("approval").hidden;
  if (current.running && isQuiet) $("items").append(el("div", { class: "waiting", text: "Thinking" }));
}

function drawApproval(request) {
  $("approval").hidden = !request;
  $("approval").replaceChildren(...(request ? approvalView(request, decide) : []));
  if (request) timeline.steps?.show("Waiting for you");
}

async function decide(callId, decision, answer = null) {
  if ((await call("decide", { id: current.id, callId, decision, answer })) === undefined) return;
  timeline.steps?.show("Working");
}

function drawPlan(steps) {
  $("plan").hidden = steps.length === 0;
  $("plan").replaceChildren(...planView(steps));
}

function drawChanges(changes) {
  const total = counts(changes.map((change) => change.diff));
  $("toggle-changes").hidden = changes.length === 0;
  $("toggle-changes").replaceChildren("Changes", total);
  $("changes-count").replaceChildren(total.cloneNode(true));
  $("diffs").replaceChildren(...changes.map(fileDiff));
  if (changes.length === 0) showChanges(false);
}

function showChanges(visible) {
  $("changes").hidden = !visible;
  $("toggle-changes").setAttribute("aria-expanded", String(visible));
}

export async function undo() {
  const view = await call("undo", { id: current.id });
  if (!view) return;
  timeline.draw(view.items, false);
  drawChanges(view.changes);
  toast("The last changes were undone.");
}
