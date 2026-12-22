// A small window that explains something in rows.

import { $, el } from "./dom.js";

const isLink = (text) => /^https:\/\/\S+$/.test(text);

export function showInfo(title, rows) {
  $("info-title").textContent = title;
  $("info-rows").replaceChildren(...rows.flatMap(([name, text]) => [
    el("dt", { text: name }),
    el("dd", {}, isLink(text) ? el("a", { href: text, text }) : text),
  ]));
  $("info").showModal();
}

export function setupInfo() {
  $("info").querySelector("[data-close]").addEventListener("click", () => $("info").close());
}
