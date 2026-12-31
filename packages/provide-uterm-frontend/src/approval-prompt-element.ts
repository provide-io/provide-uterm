import { LitElement, html, css, type PropertyValues } from "lit";
import { property, state } from "lit/decorators.js";
import { computeRemainingSeconds } from "./hijack-approval.js";

export interface PendingApproval {
  id: string;
  command: string;
  expiresAt: number;
}

export class ApprovalPromptElement extends LitElement {
  @property({ type: Object }) pendingApproval: PendingApproval | null = null;
  @property({ type: String }) mode: "modal" | "statusbar" = "statusbar";
  @property({ type: Boolean }) isAdmin = false;
  @property({ type: Number }) uid = 0;

  @state() private _remainingSeconds = 0;
  private _timer: ReturnType<typeof setInterval> | null = null;

  static override styles = css`
    :host {
      display: block;
      color: var(--ut-text, #eef5f0);
      font: 14px/1.5 var(--ut-ui, system-ui, sans-serif);
    }
    :host([hidden]) { display: none; }
    * { box-sizing: border-box; }
    .hijack-approval-modal {
      position: absolute;
      inset: 0;
      background: linear-gradient(transparent, rgb(0 0 0 / 45%));
      display: flex;
      overflow: auto;
      padding: 12px;
      z-index: 1000;
    }
    .hijack-approval-card {
      margin: auto auto 0;
      width: min(450px, 100%);
      min-width: 0;
      padding: 18px;
      background: var(--ut-panel, #0c1c17);
      border: 1px solid var(--ut-line, #27483c);
      border-top: 3px solid var(--ut-warn, #ffca78);
      border-radius: 8px;
    }
    .hijack-approval-title {
      color: var(--ut-warn, #ffca78);
      font-size: 17px;
      font-weight: 650;
      margin-bottom: 6px;
    }
    .hijack-approval-command {
      background: var(--ut-bg, #071310);
      border: 1px solid var(--ut-line, #27483c);
      border-radius: 5px;
      padding: 10px;
      margin: 12px 0;
      font: 13px/1.5 var(--ut-mono, monospace);
      overflow-wrap: anywhere;
      white-space: pre-wrap;
    }
    .hijack-approval-timer {
      font-variant-numeric: tabular-nums;
      font-size: 13px;
      color: var(--ut-muted, #b7ccc0);
    }
    .hijack-approval-actions { display: flex; gap: 8px; flex-wrap: wrap; margin-top: 14px; }
    .hijack-btn {
      flex: auto;
      padding: 9px;
      border-radius: 5px;
      font: inherit;
      font-weight: 600;
      cursor: pointer;
      background: var(--ut-raised, #132a22);
      border: 1px solid var(--ut-line, #27483c);
    }
    .hijack-btn-approve { color: var(--ut-accent, #92ffbf); }
    .hijack-btn-reject { color: var(--ut-error, #ff9791); }
    .hijack-btn:hover { border-color: currentColor; }
    .hijack-btn:focus-visible { outline: 2px solid var(--ut-info, #8acaff); outline-offset: 2px; }
    .hijack-approval-statusbar {
      position: absolute;
      bottom: 0; left: 0; right: 0;
      background: var(--ut-panel, #0c1c17);
      color: var(--ut-warn, #ffca78);
      border-top: 1px solid currentColor;
      padding: 8px 12px;
      font-size: 13px;
      font-weight: 600;
      font-variant-numeric: tabular-nums;
      z-index: 900;
    }
  `;

  override connectedCallback() {
    super.connectedCallback();
    this._startApprovalTimer();
  }

  override disconnectedCallback() {
    super.disconnectedCallback();
    this._stopApprovalTimer();
  }

  protected override updated(changedProperties: PropertyValues): void {
    if (changedProperties.has("pendingApproval")) {
      if (this.pendingApproval) {
        this._startApprovalTimer();
      } else {
        this._stopApprovalTimer();
      }
    }
  }

  private _startApprovalTimer() {
    this._stopApprovalTimer();
    if (!this.pendingApproval) return;

    const update = () => {
      if (!this.pendingApproval) return;
      const remaining = computeRemainingSeconds(this.pendingApproval.expiresAt);
      this._remainingSeconds = remaining;
      if (remaining <= 0) {
        this._stopApprovalTimer();
        this.dispatchEvent(new CustomEvent("approval-expired", { bubbles: true, composed: true }));
      }
    };
    update();
    this._timer = setInterval(update, 1000);
  }

  private _stopApprovalTimer() {
    if (this._timer) {
      clearInterval(this._timer);
      this._timer = null;
    }
  }

  private _handleAction(action: "approve" | "reject") {
    this.dispatchEvent(
      new CustomEvent("approval-action", {
        detail: action,
        bubbles: true,
        composed: true,
      })
    );
  }

  override render() {
    if (!this.pendingApproval) return html``;

    if (this.mode === "modal") {
      return html`
        <div class="hijack-approval-modal">
          <div class="hijack-approval-card" role="alertdialog" aria-labelledby="approval-title" aria-describedby="approval-command">
            <div class="hijack-approval-title" id="approval-title">Command awaiting approval</div>
            <div class="hijack-approval-body">
              ${this.isAdmin ? "Review this command before allowing it to run." : "An administrator must approve this command before it can run."}
              <div class="hijack-approval-command" id="approval-command">${this.pendingApproval.command}</div>
              <div class="hijack-approval-timer">
                Expires in <span id="h-${this.uid}-approval-timer">${this._remainingSeconds}</span>s
              </div>
            </div>
            ${this.isAdmin
              ? html`
                  <div class="hijack-approval-actions">
                    <button
                      class="hijack-btn hijack-btn-approve"
                      id="h-${this.uid}-approve"
                      @click=${() => this._handleAction("approve")}
                    >
                      Approve
                    </button>
                    <button
                      class="hijack-btn hijack-btn-reject"
                      id="h-${this.uid}-reject"
                      @click=${() => this._handleAction("reject")}
                    >
                      Reject
                    </button>
                  </div>
                `
              : ""}
          </div>
        </div>
      `;
    }

    return html`
      <div class="hijack-approval-statusbar">
        <div class="hijack-approval-status">
          <span role="status">Paused · Waiting for command approval</span> (<span id="h-${this.uid}-approval-timer">${this._remainingSeconds}</span>s)
        </div>
      </div>
    `;
  }
}

export function registerApprovalPromptElement(registry: CustomElementRegistry = customElements): void {
  if (!registry.get("uterm-approval-prompt")) {
    registry.define("uterm-approval-prompt", ApprovalPromptElement);
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "uterm-approval-prompt": ApprovalPromptElement;
  }
}
