// The pieces a chat is made of.

import { button, el, icon } from "./dom.js";

// What each tool is called while it runs, when it is done, and in a count.
const TOOLS = {
  read_file: ["Reading", "Read", "file", "file"],
  list_dir: ["Looking at", "Looked at", "folder", "folder"],
  find_files: ["Finding", "Found", "search", "search"],
  search_text: ["Searching for", "Searched for", "search", "search"],
  edit_file: ["Editing", "Edited", "pencil", "edit"],
  write_file: ["Writing", "Wrote", "pencil", "edit"],
  run_command: ["Running", "Ran", "terminal", "command"],
  update_plan: ["Planning", "Updated the plan", "check", null],
  explore: ["Exploring", "Explored", "search", "search"],
  ask_user: ["Asking", "Asked", "question", null],
  web_search: ["Searching the web for", "Searched the web for", "globe", "search"],
  web_fetch: ["Reading", "Read", "globe", "page"],
  browser_open: ["Opening", "Opened", "globe", "page"],
  browser_read: ["Reading the page", "Read the page", "globe", null],
  browser_click: ["Clicking on the page", "Clicked on the page", "globe", null],
  browser_type: ["Typing on the page", "Typed on the page", "globe", null],
  use_skill: ["Loading skill", "Used skill", "spark", null],
};
const COUNTS = [["edit", "edited", "file"], ["file", "read", "file"], ["folder", "looked in", "folder"], ["page", "opened", "web page"], ["search", "ran", "search"], ["command", "ran", "command"], ["other", "used", "other tool"]];
const QUESTIONS = {
  edit: "Allow this edit?", command: "Run this command?",
  secret: "Let the model read this file?", external: "Use this tool?",
};

/** Tools of HomeRig that come from outside: a question and what to show. */
const EXTERNAL = {
  web_fetch: ["Read this web page?", ({ url }) => ({ subject: url, detail: null })],
  web_search: ["Search the web for this?", ({ query }) => ({ subject: query, detail: null })],
  browser_open: ["Open this page in the browser?", ({ url }) => ({ subject: url, detail: null })],
  browser_read: ["Read the page in the browser?", () => ({ subject: "The page that is open", detail: null })],
  browser_click: ["Click on the page?", ({ element }) => ({ subject: `Item ${element} of the open page`, detail: null })],
  browser_type: ["Type this on the page?", ({ element, text }) => ({ subject: text, detail: `Into item ${element} of the open page` })],
};

const plural = (count, noun) => `${count} ${noun}${count === 1 ? "" : noun.endsWith("ch") ? "es" : "s"}`;
const toolName = (name) => name.replace(/^mcp__/, "").replaceAll("__", ": ");
const describe = (name) => TOOLS[name] ?? [`Using ${toolName(name)}`, `Used ${toolName(name)}`, "spark", "other"];

export const userItem = (text, images = []) => el("div", { class: "user" }, ...images.map((src) => el("img", { src, alt: "Picture in your message" })), text && el("span", { text }));
export const failure = (text) => el("div", { class: "failure", role: "alert", text });
export const notice = (text) => el("div", { class: "notice", text });

/** Reads a unified diff into rows with their line numbers. */
function diffRows(diff) {
  let [before, after] = [0, 0];
  return diff.trimEnd().split("\n").flatMap((line) => {
    const start = line.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)/);
    if (start) {
      const isFirst = before === 0 && after === 0;
      [before, after] = [Number(start[1]), Number(start[2])];
      return isFirst ? [] : [{ kind: "gap" }];
    }
    if (line.startsWith("\\")) return [];
    if (line[0] === "+") return [{ kind: "add", number: after++, text: line.slice(1) }];
    if (line[0] === "-") return [{ kind: "del", number: before++, text: line.slice(1) }];
    before++;
    return [{ kind: "same", number: after++, text: line.slice(1) }];
  });
}

export function diffView(diff) {
  const names = { add: "Added", del: "Removed" };
  return el("div", { class: "diff" }, ...diffRows(diff).map(({ kind, number, text }) => (kind === "gap"
    ? el("div", { class: "gap" })
    : el("div", { class: kind, title: names[kind] }, el("b", { text: number }), el("span", { text })))));
}

export function counts(diffs) {
  const rows = diffs.flatMap(diffRows);
  const count = (kind) => rows.filter((row) => row.kind === kind).length;
  const [added, removed] = [count("add"), count("del")];
  return el("span", { class: "count" }, added > 0 && el("span", { class: "plus", text: `+${added}` }), removed > 0 && el("span", { class: "minus", text: `−${removed}` }));
}

/** A quiet line that stands for everything the agent did between messages. */
export class Steps {
  constructor() {
    this.kinds = [];
    this.label = el("span");
    this.list = el("div", { class: "list" });
    this.node = el("details", { class: "steps" }, el("summary", {}, this.label, icon("chevron")), this.list);
  }

  think() {
    const body = el("pre", { class: "thought" });
    this.list.append(el("details", { class: "step" }, el("summary", {}, icon("spark"), el("span", { text: "Thought" })), body));
    this.show("Thinking");
    return body;
  }

  start({ id, name, summary }) {
    const [doing, done, picture, kind] = describe(name);
    if (kind) this.kinds.push(kind);
    const what = name === "update_plan" || !summary ? null : el("code", { text: ` ${summary}` });
    const text = el("span", { text: done, title: summary }, what);
    this.list.append(el("details", { class: "step", data: { call: id } }, el("summary", {}, icon(picture), text)));
    this.show(summary && name !== "update_plan" ? `${doing} ${summary}` : doing);
  }

  finish({ id, output, isError, diff }) {
    const step = this.list.querySelector(`[data-call="${CSS.escape(id)}"]`);
    if (!step) return;
    step.classList.toggle("failed", isError);
    step.querySelectorAll(":scope > pre, :scope > .diff").forEach((old) => old.remove());
    step.append(diff ? diffView(diff) : el("pre", { text: output }));
  }

  show(text) {
    this.label.textContent = text;
    this.node.classList.add("live");
  }

  settle() {
    this.node.classList.remove("live");
    const parts = COUNTS.map(([kind, verb, noun]) => [this.kinds.filter((k) => k === kind).length, verb, noun]).filter(([count]) => count > 0);
    const text = parts.map(([count, verb, noun]) => `${verb} ${plural(count, noun)}`).join(", ");
    this.label.textContent = text ? text[0].toUpperCase() + text.slice(1) : this.list.querySelector(".thought") ? "Thought it through" : "Made a plan";
  }
}

export function editedCard(files, review) {
  return el("button", { type: "button", class: "edited", on: { click: review } },
    el("span", { text: `${plural(files.size, "file")} changed` }),
    el("span", { class: "names", text: [...files.keys()].join(", ") }),
    counts([...files.values()].flat()));
}

/** A question from the model: pick an answer or write one. */
function questionView(request, decide) {
  const own = el("input", { type: "text", placeholder: "Write your own answer", "aria-label": "Your answer", autocomplete: "off" });
  const answer = (text) => decide(request.callId, text ? "answer" : "no", text);
  const form = el("form", { class: "own", on: { submit: (event) => { event.preventDefault(); if (own.value.trim()) answer(own.value.trim()); } } },
    own, button("Skip", () => answer(null)), el("button", { type: "submit", class: "solid", text: "Answer" }));
  return [
    el("div", { class: "ask", text: request.subject }),
    el("div", { class: "options" }, ...request.options.map((option, index) => {
      const node = button("", () => answer(option), { class: "option" });
      node.append(el("b", { text: index + 1 }), el("span", { text: option }));
      return node;
    })),
    form,
  ];
}

export function approvalView(request, decide) {
  if (request.kind === "question") return questionView(request, decide);
  const plain = request.kind === "external" && EXTERNAL[request.subject];
  if (plain) return approvalView({ ...request, kind: "named", title: plain[0], ...plain[1](JSON.parse(request.detail ?? "{}")) }, decide);
  const answers = [
    button("Don't allow", () => answer("no")),
    !request.warning && button(request.kind === "edit" ? "Allow all edits in this chat" : "Always allow in this chat", () => answer("chat")),
    button("Allow", () => answer("once"), { class: "solid" }),
  ].filter(Boolean);
  const answer = (decision) => {
    answers.forEach((b) => { b.disabled = true; });
    decide(request.callId, decision);
  };
  const isEdit = request.kind === "edit";
  return [
    el("div", { class: "ask", text: isEdit ? `Allow this edit to ${request.subject}?` : request.title ?? QUESTIONS[request.kind] }),
    request.warning && el("div", { class: "warning", text: request.warning }),
    !isEdit && el("pre", { text: request.subject }),
    request.detail && (isEdit ? diffView(request.detail) : el("pre", { text: request.detail })),
    el("div", { class: "answers" }, ...answers),
  ].filter(Boolean);
}

export function planView(steps) {
  return steps.map(({ step, status }) => el("div", { class: status }, el("i", {}, status === "done" && icon("check")), el("span", { text: step })));
}

export function fileDiff({ path, diff }) {
  return el("details", { class: "file", open: true }, el("summary", {}, icon("file"), el("span", { text: path, title: path }), counts([diff])), diffView(diff));
}
