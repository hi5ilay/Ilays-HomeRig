// The list above the message box: / for commands, @ for files.

import { $, el } from "./dom.js";

const box = $("message");
const list = $("suggest");
let source = null;
let found = [];
let selected = 0;
let request = 0;

/** What is being typed at the cursor, if it asks for suggestions. */
function wanted() {
  const before = box.value.slice(0, box.selectionStart);
  const command = before.match(/^\/([^\s/]*)$/);
  if (command) return { kind: "command", query: command[1].toLowerCase(), start: 0 };
  const file = before.match(/(?:^|\s)@([^\s@]*)$/);
  return file ? { kind: "file", query: file[1], start: before.length - file[1].length } : null;
}

export async function update() {
  const want = wanted();
  const mine = ++request;
  if (!want) return close();
  const next = await (want.kind === "command" ? source.commands(want.query) : source.files(want.query));
  if (mine !== request) return undefined;
  found = next.map((item) => ({ ...item, want }));
  selected = 0;
  return draw();
}

export function close() {
  request++;
  found = [];
  draw();
}

function draw() {
  list.hidden = found.length === 0;
  list.replaceChildren(...found.map((item, index) => el("button", {
    type: "button", class: "item", role: "option", "aria-selected": String(index === selected),
    on: { pointerdown: (event) => event.preventDefault(), click: () => choose(item) },
  }, el("span", { text: item.title }), item.detail && el("small", { text: item.detail }), item.tag && el("em", { text: item.tag }))));
  list.children[selected]?.scrollIntoView({ block: "nearest" });
}

function choose(item) {
  close();
  if (item.run) {
    box.value = "";
    box.dispatchEvent(new Event("input"));
    return item.run("");
  }
  const { start } = item.want;
  const text = item.want.kind === "command" ? `/${item.insert} ` : `${item.insert} `;
  box.setRangeText(text, start, box.selectionStart, "end");
  box.focus();
  return box.dispatchEvent(new Event("input"));
}

/** Returns whether the key was used by the list. */
export function onKey(event) {
  if (found.length === 0) return false;
  const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
  if (step) {
    selected = (selected + step + found.length) % found.length;
    draw();
  } else if (event.key === "Escape") close();
  else if ((event.key === "Enter" && !event.shiftKey) || event.key === "Tab") choose(found[selected]);
  else return false;
  event.preventDefault();
  return true;
}

export function setup(next) {
  source = next;
  box.addEventListener("input", update);
  box.addEventListener("blur", close);
}
