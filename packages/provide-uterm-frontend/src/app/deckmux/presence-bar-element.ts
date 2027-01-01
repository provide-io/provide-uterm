import { LitElement, html, css } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import { classMap } from "lit/directives/class-map.js";
import { styleMap } from "lit/directives/style-map.js";
import { repeat } from "lit/directives/repeat.js";
import type { DeckMuxUser } from "./types.js";

export type PresenceUser = DeckMuxUser & { idle?: boolean; requesting?: boolean };

@customElement("uterm-presence-bar")
export class PresenceBar extends LitElement {
  @property({ type: Array }) users: PresenceUser[] = [];
  @property({ type: String }) ownerId: string | null = null;

  @property({ type: String }) localId: string | null = null;
  @property({ type: Boolean }) viewportsAvailable = true;

  @state() private _markerNamesVisible = false;
  @state() private _activeToggle = 0;
  @state() private _cursorsVisible = true;
  @state() private _ghostBoxVisible = true;

  static override styles = css`
    :host {
      display: block;
      container-type: inline-size;
      font: 12px/1.3 var(--ut-ui, system-ui, sans-serif);
      color: var(--ut-text, #eef5f0);
    }
    .dm-presence-bar, .dm-avatar-row, .dm-avatar-wrap, .dm-toggles,
    .dm-toggle-btn, .dm-count-badge {
      display: flex;
      align-items: center;
      gap: 6px;
    }
    .dm-presence-bar {
      padding: 3px 10px;
      min-height: 40px;
      border-bottom: 1px solid var(--ut-line, #27483c);
      background: var(--ut-panel, #0c1c17);
    }
    .dm-avatar-row {
      min-width: 0;
      overflow-x: auto;
      scroll-padding-inline: 3px;
      scrollbar-width: thin;
      padding: 2px;
      gap: 4px;
    }
    button {
      appearance: none;
      background: none;
      color: inherit;
      font: inherit;
      padding: 0;
      border: 0;
      border-radius: 6px;
      flex: none;
      cursor: pointer;
    }
    [hidden] { display: none; }
    button:hover { background: var(--ut-raised, #132a22); }
    button:focus-visible {
      outline: 2px solid var(--ut-info, #8acaff);
      outline-offset: 0;
    }
    .dm-avatar-wrap {
      padding: 3px 5px;
      min-height: 36px;
      position: relative;
    }
    .dm-avatar {
      display: grid;
      place-items: center;
      width: 28px;
      height: 28px;
      border-radius: 50%;
      font-weight: 650;
      font-size: 11px;
      border: 2px solid var(--dm-user-color);
      background: color-mix(in srgb, var(--dm-user-color) 22%, var(--ut-bg, #071310));
      color: var(--ut-text, #eef5f0);
      position: relative;
      box-sizing: border-box;
    }
    .dm-local {
      color: var(--ut-accent, #92ffbf);
      font-weight: 600;
    }
    .dm-avatar--idle .dm-avatar { border-style: dashed; }
    .dm-avatar-wrap--owner { background: var(--ut-raised, #132a22); }
    .dm-avatar-wrap--requesting { box-shadow: inset 0 -2px var(--ut-warn, #ffca78); }
    .dm-avatar-wrap--typing .dm-typing-dot {
      position: absolute;
      top: -3px;
      right: -3px;
      width: 7px;
      height: 7px;
      border-radius: 50%;
      border: 2px solid var(--ut-panel, #0c1c17);
      background: var(--ut-accent, #92ffbf);
    }
    .dm-avatar-wrap--owner .dm-avatar-name { font-weight: 650; }
    .dm-avatar-wrap[aria-expanded="true"] { background: var(--ut-raised, #132a22); }
    .dm-avatar-details.empty { display: none; }
    .dm-spoken-name {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      white-space: nowrap;
      clip-path: inset(50%);
    }
    .dm-avatar-details {
      display: grid;
      text-align: left;
      max-width: 15ch;
      white-space: nowrap;
    }
    .dm-avatar-name, .dm-count-badge span {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .dm-avatar-dims {
      font: 11px/1.3 var(--ut-mono, monospace);
      color: var(--ut-muted, #b7ccc0);
    }
    .dm-count-badge {
      max-width: 30%;
      color: var(--ut-muted, #b7ccc0);
      font-weight: 550;
      flex-shrink: 0;
    }
    .dm-count-badge.active { color: var(--ut-accent, #92ffbf); }
    .dm-toggles {
      margin-left: auto;
      gap: 2px;
      flex-shrink: 0;
    }
    .dm-toggle-btn {
      justify-content: center;
      min-height: 36px;
      padding: 0 9px;
      color: var(--ut-muted, #b7ccc0);
    }
    .dm-toggle-btn--active {
      color: var(--ut-accent, #92ffbf);
      background: color-mix(in srgb, currentColor 10%, transparent);
      box-shadow: inset 0 -2px currentColor;
    }
    svg {
      flex: none;
      width: 16px;
      height: 16px;
      stroke: currentColor;
      fill: none;
      stroke-width: 1.5;
      stroke-linecap: round;
      stroke-linejoin: round;
    }
    @container (max-width: 610px) {
      .dm-presence-bar { gap: 4px; padding-inline: 5px; }
      .dm-toggle-btn { width: 38px; min-height: 40px; }
      .dm-toggle-btn span, .dm-avatar-dims { display: none; }
      .dm-avatar-wrap { padding-inline: 4px; min-height: 40px; gap: 4px; }
      .dm-avatar-details { max-width: 9ch; }
      .dm-avatar-details.compact { display: none; }
    }
    @container (max-width: 370px) {
      .dm-avatar-details { max-width: 7ch; }
      .dm-count-badge:not(.active) { display: none; }
      .dm-toggle-btn { width: 36px; }
    }
    @container (max-width: 280px) {
      .dm-toggle-btn { width: 30px; padding: 0; }
    }
  `;

  private _moveFocus(event: KeyboardEvent) {
    const group = event.currentTarget as HTMLElement;
    const buttons = Array.from(group.querySelectorAll<HTMLButtonElement>("button:not([hidden])"));
    const i = buttons.indexOf(event.target as HTMLButtonElement);
    if (i < 0) return;
    let next: number;
    switch (event.key) {
      case "ArrowLeft": next = i - 1; break;
      case "ArrowRight": next = i + 1; break;
      case "Home": next = 0; break;
      case "End": next = buttons.length - 1; break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    buttons[(next + buttons.length) % buttons.length]?.focus();
  }

  private _rememberToggle(event: FocusEvent) {
    const group = event.currentTarget as HTMLElement;
    this._activeToggle = Array.from(group.querySelectorAll("button")).indexOf(event.target as HTMLButtonElement);
  }

  override render() {
    const activeToggle = !this.viewportsAvailable && this._activeToggle === 2 ? 0 : this._activeToggle;
    const owner = this.users.find((u) => u.userId === this.ownerId);
    const status = owner ? (owner.userId === this.localId ? "Your turn" : `Turn · ${owner.name}`)
      : `${this.users.length} online`;
    return html`
      <div class="dm-presence-bar">
        <div class="dm-count-badge ${owner ? "active" : ""}" role="status" title=${status}>
          ${owner ? html`<svg viewBox="0 0 20 20" aria-hidden="true"><rect x="1" y="4" width="18" height="12" rx="2"/><path d="M5 8h.1M8 8h.1M11 8h.1M14 8h.1M6 12h8"/></svg>` : ""}
          <span>${status}</span>
        </div>
        <div class="dm-avatar-row" role="group" aria-label="Participants" @keydown=${this._moveFocus}>
          ${repeat(this.users, (u) => u.userId, (u) => this._renderAvatar(u))}
        </div>
        <div class="dm-toggles" role="toolbar" @focusin=${this._rememberToggle} @keydown=${this._moveFocus} aria-label="Presence display options">
          <button
            type="button"
            class="dm-toggle-btn ${this._markerNamesVisible ? "dm-toggle-btn--active" : ""}"
            aria-pressed="${this._markerNamesVisible}"
            aria-label="Toggle participant names"
            @click="${this._toggleNames}"
            title=${this._markerNamesVisible ? "Hide names on scroll markers" : "Show names on scroll markers"}
            tabindex=${activeToggle === 0 ? 0 : -1}
            aria-description="Labels on scroll markers"
          ><svg aria-hidden="true" viewBox="0 0 20 20"><circle cx="10" cy="6" r="3"/><path d="M3 17a7 6 0 0 1 14 0Z"/></svg><span>Names</span></button>
          <button
            type="button"
            class="dm-toggle-btn ${this._cursorsVisible ? "dm-toggle-btn--active" : ""}"
            aria-pressed="${this._cursorsVisible}"
            aria-label="Toggle participant cursors"
            @click="${this._toggleCursors}"
            tabindex=${activeToggle === 1 ? 0 : -1}
            title=${this._cursorsVisible ? "Hide cursors and selections" : "Show cursors and selections"}
          ><svg aria-hidden="true" viewBox="0 0 20 20"><path d="M3 2l14 8-6 1-3 6Z"/></svg><span>Cursors</span></button>
          <button
            type="button"
            class="dm-toggle-btn ${this._ghostBoxVisible ? "dm-toggle-btn--active" : ""}"
            ?hidden=${!this.viewportsAvailable}
            aria-pressed="${this._ghostBoxVisible}"
            aria-label="Toggle participant viewport sizes"
            @click="${this._toggleDims}"
            tabindex=${activeToggle === 2 ? 0 : -1}
            title=${this._ghostBoxVisible ? "Hide viewport outlines and sizes" : "Show viewport outlines and sizes"}
          ><svg aria-hidden="true" viewBox="0 0 20 20"><rect x="2" y="3" width="16" height="14" rx="2"/><path d="M5 10V6h4m2 8h4v-4"/></svg><span>Sizes</span></button>
        </div>
      </div>
    `;
  }

  private _renderAvatar(user: PresenceUser) {
    const isOwner = this.ownerId === user.userId;
    const wrapClasses = {
      "dm-avatar-wrap": true,
      "dm-avatar-wrap--owner": isOwner,
      "dm-avatar-wrap--typing": !!user.typing,
      "dm-avatar-wrap--requesting": !!user.requesting,
      "dm-avatar--idle": !!user.idle,
    };
    
    const self = user.userId === this.localId;
    const details = [user.role, isOwner && "current turn",
      user.requesting && "requested control", user.typing && "typing", user.idle && "idle",
      user.cols && user.rows && `${user.cols} columns by ${user.rows} rows`].filter(Boolean).join(", ");
    const description = [user.name, self && "you", details].filter(Boolean).join(", ");
    const showDims = user.cols > 0 && user.rows > 0 && (this._ghostBoxVisible || !this.viewportsAvailable);

    return html`
      <button type="button" title=${description} aria-description=${details}
        aria-expanded="false" data-testid="participant"
        class=${classMap(wrapClasses)}
        data-user-id=${user.userId}
        @mouseenter=${() => this.dispatchEvent(new CustomEvent("presence:hover-avatar", { detail: user.userId }))}
        @mouseleave=${() => this.dispatchEvent(new CustomEvent("presence:hover-out-avatar", { detail: user.userId }))}
        @click=${() => this.dispatchEvent(new CustomEvent("presence:click-avatar", { detail: user.userId }))}
      >
        <span class="dm-avatar" aria-hidden="true" style=${styleMap({ "--dm-user-color": user.color })}>
          <span class="dm-avatar-initials">${user.initials.slice(0, 2)}</span>
          <span class="dm-typing-dot"></span>
        </span>
        ${self ? html`<span class="dm-local">You</span>` : ""}
        <span class="dm-avatar-details ${!self ? "" : showDims ? "compact" : "empty"}">
          ${self ? "" : html`<bdi class="dm-avatar-name">${user.name}</bdi>`}
          <span class="dm-avatar-dims" aria-hidden="true" style=${styleMap({ display: showDims ? "" : "none" })}>${showDims ? `${user.cols}×${user.rows}` : ""}</span>
        </span>
        ${self ? html`<span class="dm-spoken-name">${user.name}</span>` : ""}
      </button>
    `;
  }

  private _toggleNames() {
    this._markerNamesVisible = !this._markerNamesVisible;
    this.dispatchEvent(new CustomEvent("presence:toggle-names", { detail: this._markerNamesVisible }));
  }

  private _toggleCursors() {
    this._cursorsVisible = !this._cursorsVisible;
    this.dispatchEvent(new CustomEvent("presence:toggle-cursors", { detail: this._cursorsVisible }));
  }

  private _toggleDims() {
    this._ghostBoxVisible = !this._ghostBoxVisible;
    this.dispatchEvent(new CustomEvent("presence:toggle-ghost-box", { detail: this._ghostBoxVisible }));
  }

  getAvatarElement(userId: string): HTMLElement | null {
    if (!this.shadowRoot) return null;
    const wraps = this.shadowRoot.querySelectorAll<HTMLElement>(".dm-avatar-wrap");
    for (const wrap of wraps) {
      if (wrap.dataset.userId === userId) return wrap;
    }
    return null;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "uterm-presence-bar": PresenceBar;
  }
}
