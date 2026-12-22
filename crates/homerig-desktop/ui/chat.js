// The open chat: shows it, and keeps it up to date while the agent works.

import { $, call, el, toast } from "./dom.js";
import { approvalItem, fileDiff, fillReply, finishTool, planView, replyItem, toolItem, userItem } from "./items.js";

const items = $("items");
const transcript = $("transcript");
let current = { id: null, running: false, live: null };
let onChanged = () => {};
let welcome = () => null;

export const currentId = () => current.id;
export const isRunning = () => current.running;

export function setup(options) {
  onChanged = options.onChanged;
  welcome = options.welcome;
  $("undo").addEventListener("click", undo);
  $("toggle-changes").addEventListener("click", () => showChanges($("changes").hidden));
}

export function startNew() {
  current = { id: null, running: false, live: null };
  $("title").textContent = "New chat";
  $("folder-shown").textContent = "";
  $("context").hidden = true;
  drawPlan([]);
  drawChanges([]);
  drawWelcome();
  setRunning(false);
}

export function drawWelcome() {
  if (current.id === null) items.replaceChildren(...[welcome()].filter(Boolean));
}

export async function open(id) {
  const view = await call("open_session", { id });
  if (view) show(view);
}

function show(view) {
  current = { id: view.info.id, running: view.running, live: null };
  $("title").textContent = view.info.title;
  $("folder-shown").textContent = view.info.workspace;
  $("folder-shown").title = view.info.workspace;
  items.replaceChildren(...view.items.map(draw));
  if (view.approval) showApproval(view.approval);
  drawPlan(view.plan);
  drawChanges(view.changes);
  $("context").hidden = !view.usedTokens;
  $("context").textContent = `${view.usedTokens.toLocaleString()} tokens`;
  setRunning(view.running);
  transcript.scrollTop = transcript.scrollHeight;
}

function showApproval(request) {
  setToolState(request.callId, "Waiting for you");
  items.append(approvalItem(request, decide));
}

function setToolState(callId, text) {
  const state = items.querySelector(`[data-call="${CSS.escape(callId)}"] .state`);
  if (state) state.textContent = text;
}

function draw(item) {
  if (item.type === "user") return userItem(item.text);
  return item.type === "reply" ? replyItem(item) : toolItem(item);
}

/** Shows a message that was just sent, before the agent answers. */
export function begin(info, text) {
  if (current.id === null) items.replaceChildren();
  current = { ...current, id: info.id, live: null };
  if ($("title").textContent === "New chat") $("title").textContent = text.split("\n")[0].slice(0, 60);
  $("folder-shown").textContent = info.workspace;
  drawPlan([]);
  items.append(userItem(text));
  setRunning(true);
  transcript.scrollTop = transcript.scrollHeight;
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
  if (change.type === "reply") return drawReply(change);
  if (change.type === "approval") {
    showApproval(change.request);
    return keepWorkingLast();
  }
  if (change.type === "finished") return finish(change.error);
  return applyEvent(change.event);
}

function applyEvent(event) {
  switch (event.type) {
    case "toolStart":
      items.append(toolItem(event));
      break;
    case "toolEnd": {
      items.querySelector(`[data-approval="${CSS.escape(event.id)}"]`)?.remove();
      const node = items.querySelector(`[data-call="${CSS.escape(event.id)}"]`);
      if (node) finishTool(node, event);
      break;
    }
    case "plan":
      drawPlan(event.steps);
      break;
    case "context":
      $("context").hidden = false;
      $("context").textContent = `${Math.round((event.used / event.limit) * 100)}% of context used`;
      $("context").title = `${event.used.toLocaleString()} of ${event.limit.toLocaleString()} tokens`;
      break;
    case "notice":
      items.append(el("div", { class: "notice", text: event.text }));
      break;
  }
  keepWorkingLast();
}

function drawReply({ html, reasoning, done }) {
  if (html.trim() || reasoning.trim()) {
    if (!current.live) {
      current.live = el("div", { class: "reply" });
      items.append(current.live);
    }
    fillReply(current.live, { html, reasoning });
  }
  if (done) current.live = null;
  keepWorkingLast();
}

async function finish(error) {
  current.live = null;
  setRunning(false);
  const id = current.id;
  const view = await call("open_session", { id });
  if (!view || current.id !== id || current.running) return;
  const contextShown = [$("context").textContent, $("context").hidden];
  const position = transcript.scrollTop;
  const notices = [...items.querySelectorAll(".notice")];
  show(view);
  [$("context").textContent, $("context").hidden] = contextShown;
  transcript.scrollTop = position;
  items.append(...notices);
  if (error) items.append(el("div", { class: "failure", role: "alert", text: error }));
  transcript.scrollTop = transcript.scrollHeight;
}

function setRunning(running) {
  current.running = running;
  $("stop").hidden = !running;
  $("send").hidden = running;
  $("undo").disabled = running;
  keepWorkingLast();
}

function keepWorkingLast() {
  items.querySelector(".working")?.remove();
  const waiting = items.querySelector(".approval, .tool.running");
  if (current.running && !current.live && !waiting) items.append(el("div", { class: "working", text: "Working" }));
}

async function decide(callId, decision) {
  const id = current.id;
  await call("decide", { id, callId, decision });
  items.querySelector(`[data-approval="${CSS.escape(callId)}"]`)?.remove();
  if (items.querySelector(`.running[data-call="${CSS.escape(callId)}"]`)) setToolState(callId, "Working");
}

function drawPlan(steps) {
  $("plan").hidden = steps.length === 0;
  $("plan").replaceChildren(...planView(steps));
}

function drawChanges(changes) {
  $("toggle-changes").hidden = changes.length === 0;
  $("toggle-changes").textContent = `Changes (${changes.length})`;
  $("diffs").replaceChildren(...changes.map(fileDiff));
  if (changes.length === 0) showChanges(false);
}

function showChanges(visible) {
  $("changes").hidden = !visible;
  $("toggle-changes").setAttribute("aria-expanded", String(visible));
}

async function undo() {
  const view = await call("undo", { id: current.id });
  if (!view) return;
  show(view);
  toast("The last changes were undone.");
}
