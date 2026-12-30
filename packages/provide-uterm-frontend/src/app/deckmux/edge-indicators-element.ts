import { LitElement, html, css } from "lit";
import { customElement, property } from "lit/decorators.js";
import { classMap } from "lit/directives/class-map.js";
import { styleMap } from "lit/directives/style-map.js";

export interface EdgeIndicatorUser {
  userId: string;
  slot: number;
  color: string;
  range: { top: number; height: number };
  options: {
    isOwner?: boolean;
    follow?: () => void;
    selection?: { top: number; height: number };
    pin?: number;
    name?: string;
    idle?: boolean;
  };
}

@customElement("uterm-edge-indicators")
export class EdgeIndicatorsElement extends LitElement {
  @property({ type: Array }) users: EdgeIndicatorUser[] = [];
  @property({ type: Boolean }) namesVisible = false;

  static override styles = css`
    :host {
      display: contents;
    }
    .dm-edge-track {
      position: absolute;
      top: 0;
      right: 0;
      width: 100%;
      height: 100%;
      pointer-events: none;
      z-index: 20;
      overflow: hidden;
    }
    .dm-edge-bar {
      position: absolute;
      width: 4px;
      min-height: 2px;
      background: color-mix(in srgb, var(--dm-user-color, var(--ut-muted, #adc2ca)) 60%, transparent);
      border-radius: 1px;
      transition: opacity 0.2s ease;
    }
    .dm-edge-bar--owner {
      box-shadow: 0 0 3px 1px color-mix(in srgb, var(--dm-user-color, var(--ut-warn, #ffca78)) 50%, transparent);
      z-index: 1;
    }
    .dm-edge-bar--idle {
      opacity: 0.2;
    }
    .dm-edge-selection {
      position: absolute;
      left: 0;
      width: 100%;
      background: color-mix(in srgb, var(--dm-user-color, var(--ut-muted, #adc2ca)) 80%, transparent);
      border-radius: 1px;
      min-height: 2px;
    }
    .dm-edge-pin {
      position: absolute;
      left: 50%;
      transform: translateX(-50%);
      width: 6px;
      height: 6px;
      border-radius: 50%;
      background: #fff;
      box-shadow: 0 0 3px 1px color-mix(in srgb, var(--dm-user-color, #fff) 70%, transparent);
    }
    button.dm-edge-name {
      cursor: pointer;
      pointer-events: auto;
      border: 0;
      min-height: 24px;
    }
    button.dm-edge-name:hover, button.dm-edge-name:focus-visible {
      outline: 2px solid var(--ut-info, #8acaff);
    }
    .dm-edge-name {
      position: absolute;
      right: 6px;
      max-width: 14ch;
      overflow: hidden;
      text-overflow: ellipsis;
      font-family: var(--ut-ui, system-ui, sans-serif);
      top: calc(50% + var(--label-offset));
      transform: translateY(-50%);
      border-right: 2px solid var(--dm-user-color);
      font-size: 11px;
      color: var(--ut-text, #eef6f4);
      white-space: nowrap;
      background: var(--ut-panel, #101e27);
      padding: 1px 4px;
      border-radius: 3px;
      pointer-events: none;
    }
  `;

  override render() {
    return html`
      <div class="dm-edge-track">
        ${this.users.map((u) => this._renderUser(u))}
      </div>
    `;
  }

  private _renderUser(user: EdgeIndicatorUser) {
    const { slot, color, range, options } = user;
    const isOwner = options.isOwner ?? false;
    const idle = options.idle ?? false;

    const barClasses = {
      "dm-edge-bar": true,
      "dm-edge-bar--owner": isOwner,
      "dm-edge-bar--idle": idle,
    };

    const SLOT_STEP = 5; // 4 + 1
    // Peers reading the same rows should still have distinct labels.
    const center = range.top + range.height / 2;
    const peers = this.users.filter((u) => Math.abs(u.range.top + u.range.height / 2 - center) < 0.04);
    const barStyles = {
      "--label-offset": `${(peers.indexOf(user) - (peers.length - 1) / 2) * 26}px`,
      right: `${slot * SLOT_STEP}px`,
      top: `${range.top * 100}%`,
      height: `${range.height * 100}%`,
      "--dm-user-color": color,
    };

    return html`
      <div class=${classMap(barClasses)} style=${styleMap(barStyles)} data-user-id=${user.userId}>
        ${options.selection ? this._renderSelection(options.selection, range) : ""}
        ${options.pin !== undefined ? this._renderPin(options.pin, range) : ""}
        ${options.name && this.namesVisible && options.follow
          ? html`<button type="button" class="dm-edge-name" aria-label=${`Follow ${options.name}`}
              title=${`Follow ${options.name}`} @click=${options.follow}>${options.name}</button>`
          : options.name ? html`<span class="dm-edge-name" style=${styleMap({ display: this.namesVisible ? "" : "none" })}>${options.name}</span>` : ""}
      </div>
    `;
  }

  private _renderSelection(selection: { top: number; height: number }, range: { top: number; height: number }) {
    const selStyles = {
      top: `${((selection.top - range.top) / range.height) * 100}%`,
      height: `${(selection.height / range.height) * 100}%`,
    };
    return html`<div class="dm-edge-selection" style=${styleMap(selStyles)}></div>`;
  }

  private _renderPin(pin: number, range: { top: number; height: number }) {
    const pinOffset = (pin - range.top) / range.height;
    const pinStyles = {
      top: `${pinOffset * 100}%`,
    };
    return html`<div class="dm-edge-pin" style=${styleMap(pinStyles)}></div>`;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "uterm-edge-indicators": EdgeIndicatorsElement;
  }
}
