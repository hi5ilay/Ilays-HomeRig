// Small helpers for building the page. Text is always set as text; the only
// HTML that is inserted comes from the app's own Markdown renderer.

export const $ = (id) => document.getElementById(id);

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

export const button = (text, click, options = {}) => el("button", { type: "button", text, on: { click }, ...options });

export const folderName = (path) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;

let hideToast;
export function toast(message) {
  $("toast").textContent = String(message);
  $("toast").hidden = false;
  clearTimeout(hideToast);
  hideToast = setTimeout(() => { $("toast").hidden = true; }, 6000);
}

/** Calls the Rust side. Shows the problem and returns undefined if it fails. */
export async function call(command, args) {
  try {
    return await window.__TAURI__.core.invoke(command, args);
  } catch (problem) {
    toast(problem);
    return undefined;
  }
}
