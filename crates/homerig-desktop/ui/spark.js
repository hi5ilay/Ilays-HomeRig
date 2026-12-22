// A small line for one number over the last minutes, with its value on hover.

import { el } from "./dom.js";

const KEPT = 150;
const NS = "http://www.w3.org/2000/svg";
const [WIDTH, HEIGHT] = [100, 30];

export class Spark {
  /** `max` fixes the top of the scale; without it the line sets its own. */
  constructor({ format, max = null, seconds }) {
    Object.assign(this, { format, max, seconds, values: [] });
    this.line = document.createElementNS(NS, "path");
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", `0 0 ${WIDTH} ${HEIGHT}`);
    svg.setAttribute("preserveAspectRatio", "none");
    svg.append(this.line);
    this.cursor = el("i", { class: "cursor", hidden: true });
    this.tip = el("span", { class: "tip", hidden: true });
    this.node = el("div", { class: "spark", "aria-hidden": "true" }, svg, this.cursor, this.tip);
    this.node.addEventListener("pointermove", (event) => this.point(event));
    this.node.addEventListener("pointerleave", () => this.leave());
  }

  push(value) {
    this.values = [...this.values, value ?? null].slice(-KEPT);
    this.draw();
  }

  x(index) {
    return ((index + KEPT - this.values.length) / (KEPT - 1)) * WIDTH;
  }

  draw() {
    const known = this.values.filter((value) => value !== null);
    const top = (this.max ?? Math.max(...known, 0) * 1.15) || 1;
    const y = (value) => HEIGHT - 1 - Math.min(value / top, 1) * (HEIGHT - 2);
    const steps = this.values.map((value, index) => {
      if (value === null) return "";
      const starts = index === 0 || this.values[index - 1] === null;
      return `${starts ? "M" : "L"}${this.x(index).toFixed(2)} ${y(value).toFixed(2)}`;
    });
    this.line.setAttribute("d", steps.join(""));
  }

  point(event) {
    const box = this.node.getBoundingClientRect();
    const position = Math.round(((event.clientX - box.left) / box.width) * (KEPT - 1)) - (KEPT - this.values.length);
    const value = this.values[position];
    if (value == null) return this.leave();
    const ago = Math.round((this.values.length - 1 - position) * this.seconds);
    this.cursor.style.left = `${this.x(position)}%`;
    this.tip.style.left = `${Math.min(Math.max(this.x(position), 18), 82)}%`;
    this.tip.textContent = `${this.format(value)}, ${ago === 0 ? "now" : `${ago} s ago`}`;
    this.cursor.hidden = this.tip.hidden = false;
    return undefined;
  }

  leave() {
    this.cursor.hidden = this.tip.hidden = true;
  }
}
