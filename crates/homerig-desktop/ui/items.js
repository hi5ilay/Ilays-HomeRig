// The pieces a chat is made of.

import { button, el } from "./dom.js";

const VERBS = {
  read_file: "Read", list_dir: "List", find_files: "Find files", search_text: "Search",
  edit_file: "Edit", write_file: "Write", run_command: "Run", update_plan: "Plan",
  explore: "Explore", use_skill: "Skill",
};
const QUESTIONS = {
  edit: "Allow this edit?", command: "Run this command?",
  secret: "Let the model read this file?", external: "Use this tool?",
};

export function userItem(text) {
  return el("div", { class: "user", text });
}

export function replyItem({ html, reasoning }) {
  const node = el("div", { class: "reply" });
  fillReply(node, { html, reasoning });
  return node;
}

export function fillReply(node, { html, reasoning }) {
  const wasOpen = node.querySelector(".thought")?.open ?? false;
  const thought = reasoning.trim() && el("details", { class: "thought", open: wasOpen },
    el("summary", { text: html ? "Thoughts" : "Thinking" }), el("pre", { text: reasoning.trim() }));
  node.replaceChildren(...[thought, el("div", { class: "body", html })].filter(Boolean));
}

export function diffView(diff) {
  const kinds = { "+": "add", "-": "del", "@": "hunk" };
  return el("div", { class: "diff" }, ...diff.trimEnd().split("\n").map((line) => el("div", { class: kinds[line[0]] ?? "", text: line })));
}

export function toolItem(tool) {
  const node = el("details", { class: "tool", data: { call: tool.id } },
    el("summary", {},
      el("span", { class: "verb", text: VERBS[tool.name] ?? tool.name.replace(/^mcp__/, "").replaceAll("__", ": ") }),
      el("span", { class: "what", text: tool.summary, title: tool.summary }),
      el("span", { class: "state" })));
  if (tool.output == null) {
    node.classList.add("running");
    node.querySelector(".state").textContent = "Working";
  } else {
    finishTool(node, tool);
  }
  return node;
}

export function finishTool(node, { output, isError, diff }) {
  node.classList.remove("running");
  node.classList.toggle("failed", isError);
  node.querySelector(".state").textContent = isError ? "Failed" : "Done";
  node.querySelectorAll("pre, .diff").forEach((old) => old.remove());
  node.append(diff ? diffView(diff) : el("pre", { text: output }));
}

export function approvalItem(request, decide) {
  const answers = [
    button("Allow", () => answer("once"), { class: "primary" }),
    !request.warning && button(request.kind === "edit" ? "Allow all edits in this chat" : "Always allow in this chat", () => answer("chat")),
    button("Don't allow", () => answer("no")),
  ].filter(Boolean);
  const answer = (decision) => {
    answers.forEach((b) => { b.disabled = true; });
    decide(request.callId, decision);
  };
  return el("div", { class: "approval", role: "group", "aria-label": QUESTIONS[request.kind], data: { approval: request.callId } },
    el("div", { class: "ask", text: QUESTIONS[request.kind] }),
    request.warning && el("div", { class: "warning", text: request.warning }),
    el("pre", { text: request.subject }),
    request.detail && (request.kind === "edit" ? diffView(request.detail) : el("pre", { text: request.detail })),
    el("div", { class: "answers" }, ...answers));
}

export function planView(steps) {
  const marks = { done: "✓", in_progress: "›", pending: "·" };
  return steps.map(({ step, status }) => el("div", {}, el("span", { class: `mark ${status}`, text: marks[status] }), el("span", { class: status, text: step })));
}

export function fileDiff({ path, diff }) {
  return el("details", { class: "tool", open: true },
    el("summary", {}, el("span", { class: "what", text: path, title: path })), diffView(diff));
}
