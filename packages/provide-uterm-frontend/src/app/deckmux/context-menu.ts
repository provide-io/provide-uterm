import { css, html, LitElement, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import type { ContextAction, DeckMuxUser } from "./types.js";

@customElement("uterm-context-menu")
export class ContextMenu extends LitElement {
  @property({ type: Object }) user!: DeckMuxUser;
  @property({ type: Array }) actions: ContextAction[] = [];

  static override styles = css`
    :host {
      display: block;
      position: fixed;
      z-index: 200;
      width: min(264px, 100vw - 16px);
      max-height: calc(100dvh - 16px);
      font-family: var(--ut-ui, system-ui, sans-serif);
      overflow-wrap: anywhere;
      background: var(--ut-panel, #101e27);
      border: 1px solid var(--ut-line, #304653);
      border-radius: 8px;
      box-shadow: 0 8px 24px rgba(1, 4, 9, 0.6);
      overflow: auto;
      padding: 4px 0;
      box-sizing: border-box;
    }
    .dm-context-menu-header {
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 8px 12px;
      border-bottom: 1px solid var(--ut-line, #304653);
      font-size: 13px;
      font-weight: 600;
      color: var(--ut-text, #eef6f4);
    }
    .dm-context-details {
      color: var(--ut-muted, #adc2ca);
      font-size: 12px;
      padding: 8px 12px;
    }
    .dm-context-menu-dot {
      width: 10px;
      height: 10px;
      border-radius: 50%;
      flex-shrink: 0;
    }
    .dm-context-menu-item {
      display: flex;
      align-items: center;
      gap: 10px;
      width: 100%;
      padding: 8px 12px;
      font-family: inherit;
      min-height: 44px;
      background: none;
      border: none;
      color: var(--ut-text, #eef6f4);
      font-size: 13px;
      cursor: pointer;
      text-align: left;
      transition: background 0.1s ease;
      box-sizing: border-box;
    }
    .dm-context-menu-item:focus-visible {
      outline: 2px solid var(--ut-info, #8acaff);
      outline-offset: -3px;
    }
    .dm-context-menu-item:hover {
      background: var(--ut-raised, #182b36);
      color: var(--ut-text, #eef6f4);
    }
    .dm-context-menu-item--danger {
      color: var(--ut-error, #ff9791);
    }
    .dm-context-menu-item--danger:hover {
      background: rgba(248, 81, 73, 0.1);
      color: var(--ut-error, #ff9791);
    }
    .dm-context-menu-icon {
      width: 16px;
      text-align: center;
      flex-shrink: 0;
      font-size: 14px;
    }
    .dm-context-menu-label-wrap {
      display: flex;
      flex-direction: column;
      gap: 1px;
    }
    .dm-context-menu-label {
      line-height: 1.3;
    }
    .dm-context-menu-sublabel {
      font-size: 12px;
      color: var(--ut-muted, #adc2ca);
      line-height: 1.4;
    }
    @media (prefers-reduced-motion: reduce) {
      .dm-context-menu-item { transition: none; }
    }
  `;

  override render() {
    if (!this.user) return nothing;

    return html`
      <div class="dm-context-menu-header">
        <span class="dm-context-menu-dot" style="background: ${this.user.color}"></span>
        <bdi class="dm-context-name">${this.user.name}</bdi>
        <small class="dm-context-menu-sublabel">${this.user.role}</small>
      </div>
      <div class="dm-context-details">
        ${this.user.isOwner ? "Current turn" : this.user.typing ? "Typing" : "Online"}
        ${this.user.cols && this.user.rows ? ` · ${this.user.cols} cols × ${this.user.rows} rows` : ""}
      </div>
      ${this.actions.map(
        (action) => html`
          <button
            type="button"
            class="dm-context-menu-item ${action.danger ? "dm-context-menu-item--danger" : ""}"
            @click=${() => action.onClick()}
          >
            <span class="dm-context-menu-icon" aria-hidden="true">${action.icon}</span>
            <span class="dm-context-menu-label-wrap">
              <span class="dm-context-menu-label">${action.label}</span>
              ${action.sublabel ? html`<span class="dm-context-menu-sublabel">${action.sublabel}</span>` : nothing}
            </span>
          </button>
        `,
      )}
    `;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "uterm-context-menu": ContextMenu;
  }
}
