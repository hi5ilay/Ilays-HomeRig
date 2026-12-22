// Small helpers for building the page. Text is always set as text; the only
// HTML that is inserted comes from the app's own Markdown renderer.

export const $ = (id) => document.getElementById(id);

const ICONS = {
  arrow: "M8 13V3M4 7l4-4 4 4",
  check: "M3.5 8.5l3 3 6-7",
  chevron: "M5 6.500l3 3 3-3",
  close: "M4 4l8 8M12 4l-8 8",
  compose: "M8 3H4.500A1.500 1.500 0 0 0 3 4.500v7A1.500 1.500 0 0 0 4.500 13h7a1.500 1.500 0 0 0 1.500-1.500V8M7 9l.4-1.900L12 2.500 13.500 4 8.900 8.600z",
  file: "M4 2h5l3 3v9H4zM9 2v3h3",
  folder: "M2 12.500v-9h4l1.500 2H14v7z",
  gear: "M8 10.200a2.200 2.200 0 1 0 0-4.400 2.200 2.200 0 0 0 0 4.400zM8 1.800v2M8 12.200v2M1.800 8h2M12.200 8h2M3.600 3.600L5 5M11 11l1.400 1.400M12.400 3.600L11 5M5 11l-1.400 1.400",
  maximize: "M4 4h8v8H4z",
  copy: "M5.500 5.500h8v8h-8zM10.500 5.500v-3h-8v8h3",
  speaker: "M2.500 6v4h2.500l3.500 3V3L5 6zM11 5.500a3.500 3.500 0 0 1 0 5M13 3.500a6.400 6.400 0 0 1 0 9",
  mic: "M8 1.800a2 2 0 0 1 2 2V8a2 2 0 0 1-4 0V3.800a2 2 0 0 1 2-2zM3.500 7.500a4.500 4.500 0 0 0 9 0M8 12v2.300",
  globe: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12zM2 8h12M8 2c2 2 2.500 4 2.500 6S10 12 8 14c-2-2-2.500-4-2.500-6S6 4 8 2z",
  image: "M2.500 3.500h11v9h-11zM2.500 11l3-3 2.500 2.500 2-2 3.500 3M10.500 6.200h.01",
  minimize: "M4 8h8",
  more: "M3.500 8h.01M8 8h.01M12.500 8h.01",
  pencil: "M3 13l.6-2.800L10.800 3 13 5.200 5.800 12.400z",
  plus: "M8 3.500v9M3.500 8h9",
  pulse: "M1.500 8.500h3l2-5.500 3 10 2-4.500h3",
  question: "M6 6.200a2 2 0 1 1 2.800 1.800C8.200 8.400 8 8.800 8 9.500M8 12h.01",
  search: "M7 11.500a4.500 4.500 0 1 0 0-9 4.500 4.500 0 0 0 0 9zM10.300 10.300L13.500 13.500",
  shield: "M8 2l5 1.800v3.700c0 3-2 5.300-5 6.500-3-1.200-5-3.500-5-6.500V3.800z",
  sidebar: "M2.500 3.500h11v9h-11zM6.300 3.500v9",
  spark: "M8 2.500l1.300 4.200 4.200 1.300-4.200 1.300L8 13.500 6.700 9.300 2.500 8l4.200-1.300z",
  stop: "M5 5h6v6H5z",
  terminal: "M4 5.500L6.500 8 4 10.500M8.500 11H12",
  undo: "M5.500 3L2.500 6l3 3M2.500 6H10a3.500 3.500 0 0 1 0 7H7",
};

export function icon(name) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 16 16");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", ICONS[name]);
  if (name === "stop") path.setAttribute("fill", "currentColor");
  svg.append(path);
  return svg;
}

export function drawIcons() {
  document.querySelectorAll("[data-icon]").forEach((spot) => spot.replaceChildren(icon(spot.dataset.icon)));
}

export function el(tag, options = {}, ...children) {
  const { text, html, on = {}, data = {}, ...attributes } = options;
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    if (value === true) node.setAttribute(name, "");
    else if (value !== false && value != null) node.setAttribute(name, value);
  }
  Object.assign(node.dataset, data);
  for (const [name, handler] of Object.entries(on)) node.addEventListener(name, handler);
  if (text != null) node.textContent = text;
  if (html != null) node.innerHTML = html;
  node.append(...children.filter(Boolean));
  return node;
}

export const button = (text, click, options = {}) => el("button", { type: "button", class: "text-button", text, on: { click }, ...options });

export const folderName = (path) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;

/** Animates a change of layout. Resolves once the change has been made. */
export async function smoothly(change) {
  if (!document.startViewTransition || document.hidden) return change();
  const transition = document.startViewTransition(change);
  // An animation that is skipped is fine; the change itself still happens.
  transition.ready.catch(() => {});
  transition.finished.catch(() => {});
  return transition.updateCallbackDone;
}

let hideToast;
export function toast(message, seconds = 3.5) {
  const node = $("toast");
  node.textContent = String(message);
  // Opened anew, so that it lies above a dialog that was opened since.
  node.hidePopover();
  node.showPopover();
  clearTimeout(hideToast);
  hideToast = setTimeout(() => node.hidePopover(), seconds * 1000);
}

/** Calls the Rust side. Shows the problem and returns undefined if it fails. */
export async function call(command, args) {
  try {
    return await window.__TAURI__.core.invoke(command, args);
  } catch (problem) {
    toast(problem, 7);
    return undefined;
  }
}
