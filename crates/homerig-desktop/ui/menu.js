// One menu that opens next to the button it belongs to.

import { $, el, icon } from "./dom.js";

export function openMenu(anchor, ...content) {
  const menu = $("menu");
  menu.replaceChildren(...content.filter(Boolean));
  menu.showPopover();
  place(menu, anchor);
  (menu.querySelector("[aria-checked=true]") ?? menu.querySelector(".item"))?.focus({ focusVisible: false });
}

export function redraw(anchor, ...content) {
  const menu = $("menu");
  if (!menu.matches(":popover-open")) return;
  menu.replaceChildren(...content.filter(Boolean));
  place(menu, anchor);
}

export const closeMenu = () => $("menu").hidePopover();

export function menuItem({ title, detail, checked = false, click }) {
  return el("button", { type: "button", class: "item", role: "menuitemradio", "aria-checked": String(checked), on: { click: () => { closeMenu(); click(); } } },
    el("span", { text: title }, detail && el("small", { text: detail })), checked && icon("check"));
}

function place(menu, anchor) {
  const from = anchor.getBoundingClientRect();
  const { offsetWidth: width, offsetHeight: height } = menu;
  const above = from.top - height - 8;
  menu.style.top = `${above > 8 ? above : Math.min(from.bottom + 8, innerHeight - height - 8)}px`;
  menu.style.left = `${Math.max(8, Math.min(from.left, innerWidth - width - 8))}px`;
}

export function setupMenu() {
  $("menu").addEventListener("keydown", (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const items = [...$("menu").querySelectorAll(".item")];
    items.at((items.indexOf(document.activeElement) + step) % items.length)?.focus();
  });
}
