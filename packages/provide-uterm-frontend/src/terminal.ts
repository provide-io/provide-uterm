import { setupTelemetry } from "@provide-io/telemetry";
import { registerTerminalElement } from "./terminal-element.js";

export * from "./terminal-element.js";

setupTelemetry({ serviceName: "provide-uterm-frontend", captureToWindow: false });
registerTerminalElement();
