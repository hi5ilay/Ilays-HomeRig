// Puts messages and steps in order, for saved chats and live ones alike.

import { el } from "./dom.js";
import { editedCard, Steps, userItem } from "./items.js";
import { answerTools } from "./voice.js";

export class Timeline {
  constructor(container, review) {
    this.container = container;
    this.review = review;
    this.reset(false);
  }

  /** `live` pieces fade in; a chat that is only opened just appears. */
  reset(live) {
    this.live = live;
    this.steps = null;
    this.body = null;
    this.thought = null;
    this.edited = new Map();
    this.container.replaceChildren();
  }

  add(node) {
    if (this.live) node.classList.add("enter");
    this.container.append(node);
    return node;
  }

  user(text, images) {
    this.endTurn();
    this.container.querySelector(".answer-tools")?.remove();
    this.add(userItem(text, images));
  }

  reply({ html, reasoning, done = true }) {
    if (reasoning.trim()) {
      this.thought ??= this.currentSteps().think();
      this.thought.textContent = reasoning.trim();
    }
    if (html.trim()) {
      if (!this.body) {
        this.endSteps();
        this.body = this.add(el("div", { class: "body" }));
      }
      this.body.innerHTML = html;
    }
    if (done) [this.body, this.thought] = [null, null];
  }

  startTool(tool) {
    this.currentSteps().start(tool);
  }

  finishTool(result) {
    this.steps?.finish(result);
    if (result.path && result.diff) this.edited.set(result.path, [...(this.edited.get(result.path) ?? []), result.diff]);
  }

  currentSteps() {
    if (!this.steps) {
      this.steps = new Steps();
      this.add(this.steps.node);
    }
    return this.steps;
  }

  endSteps() {
    this.steps?.settle();
    this.steps = null;
  }

  endTurn() {
    this.endSteps();
    [this.body, this.thought] = [null, null];
    this.container.querySelector(".answer-tools")?.remove();
    const last = this.container.lastElementChild;
    if (last?.classList.contains("body")) this.add(answerTools(last));
    if (this.edited.size) this.add(editedCard(this.edited, this.review));
    this.edited = new Map();
  }

  /** Draws a saved chat. A chat that is still going stays open at the end. */
  draw(items, running) {
    this.reset(false);
    for (const item of items) {
      if (item.type === "user") this.user(item.text, item.images);
      else if (item.type === "reply") this.reply(item);
      else {
        this.startTool(item);
        if (item.output != null) this.finishTool(item);
      }
    }
    if (!running) this.endTurn();
    this.live = true;
  }
}
