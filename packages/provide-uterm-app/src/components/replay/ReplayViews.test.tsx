//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RecordingEntryView } from "../../api/types";
import { useReplayStore } from "../../stores/replayStore";
import { EventDetail } from "./EventDetail";
import { PlaybackControls } from "./PlaybackControls";
import { formatElapsed } from "./replayTime";
import { ScreenPreview } from "./ScreenPreview";
import { TimelineCanvas } from "./TimelineCanvas";

const origin = 1_700_000_000;
const entries: RecordingEntryView[] = [
  { ts: origin + 1.25, event: "read", payload: { data: "hello" }, screen: "\u001b[31mred\u001b[0m" },
  { ts: origin + 62, event: "send", payload: { data: "world" }, screen: "plain" },
];

beforeEach(() => {
  useReplayStore.setState({
    entries,
    origin,
    index: 0,
    filter: "",
    limit: 200,
    loading: false,
    error: null,
    playing: false,
    speed: 1,
    load: vi.fn(),
  });
});

describe("replay workflow", () => {
  it("renders event metadata and an ANSI screen, then switches to raw", () => {
    const { rerender } = render(<EventDetail origin={origin} entry={null} />);
    expect(screen.getByText("No event selected.")).toBeInTheDocument();
    rerender(<EventDetail origin={origin} entry={entries[0] ?? null} />);
    expect(screen.getByText("0:00:01.250")).toBeInTheDocument();
    expect(screen.getByText("2023-11-14T22:13:21.250Z")).toBeInTheDocument();
    expect(screen.getByText("hello", { exact: false })).toBeInTheDocument();

    const view = render(<ScreenPreview origin={origin} entry={entries[0] ?? null} index={0} />);
    expect(view.getByText("Screen snapshot at event #1 (0:00:01.250 elapsed)")).toBeInTheDocument();
    expect(view.getByText("red")).toHaveStyle({ color: "rgb(204, 0, 0)" });
    fireEvent.click(view.getByRole("button", { name: "Raw" }));
    expect(view.container.querySelector("pre")?.textContent).toContain("\u001b[31mred");
  });

  it("rounds elapsed time across minute and hour boundaries", () => {
    expect(formatElapsed(origin, origin)).toBe("0:00:00.000");
    expect(formatElapsed(origin + 59.9999, origin)).toBe("0:01:00.000");
    expect(formatElapsed(3599.9999, 0)).toBe("1:00:00.000");
    expect(formatElapsed(origin - 1, origin)).toBe("0:00:00.000");
    expect(formatElapsed(null, origin)).toBe("—");
    expect(formatElapsed(origin, null)).toBe("—");
    expect(formatElapsed(Number.NaN, origin)).toBe("—");
  });

  it("connects playback navigation, speed, filter, and limit controls to the store", () => {
    render(<PlaybackControls sessionId="session-1" />);
    fireEvent.click(screen.getByRole("button", { name: "Next event" }));
    expect(useReplayStore.getState().index).toBe(1);
    fireEvent.click(screen.getByRole("button", { name: "First event" }));
    expect(useReplayStore.getState().index).toBe(0);

    const selects = screen.getAllByRole("combobox");
    fireEvent.change(selects[0] as HTMLSelectElement, { target: { value: "2" } });
    fireEvent.change(selects[1] as HTMLSelectElement, { target: { value: "read" } });
    fireEvent.change(selects[2] as HTMLSelectElement, { target: { value: "25" } });
    expect(useReplayStore.getState()).toMatchObject({ speed: 2, filter: "read", limit: 25 });
    expect(useReplayStore.getState().load).toHaveBeenCalledTimes(2);
  });

  it("starts over at the end and disables playback without events", () => {
    const setPlaying = useReplayStore.getState().setPlaying;
    const toggle = vi.fn();
    useReplayStore.setState({ index: 1, setPlaying: toggle });
    const view = render(<PlaybackControls sessionId="session-1" />);
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(useReplayStore.getState().index).toBe(0);
    expect(toggle).toHaveBeenCalledWith(true);
    view.unmount();
    useReplayStore.setState({ entries: [], setPlaying });
    render(<PlaybackControls sessionId="session-1" />);
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
  });

  it("draws event density and exposes a native seek control with event and time", () => {
    const ctx = {
      scale: vi.fn(), fillRect: vi.fn(), beginPath: vi.fn(), roundRect: vi.fn(), fill: vi.fn(), fillText: vi.fn(),
      fillStyle: "", globalAlpha: 1, font: "", textAlign: "left",
    };
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(ctx as unknown as CanvasRenderingContext2D);
    vi.spyOn(HTMLCanvasElement.prototype, "getBoundingClientRect").mockReturnValue({
      x: 0, y: 0, left: 0, top: 0, right: 300, bottom: 48, width: 300, height: 48, toJSON: () => ({}),
    });

    render(<TimelineCanvas />);
    expect(ctx.fillRect).toHaveBeenCalled();
    // The final bar in a short recording sits at the end of the seek track.
    expect(ctx.roundRect).toHaveBeenLastCalledWith(294, expect.any(Number), 2, expect.any(Number), 1);
    expect(ctx.fillText).toHaveBeenCalledWith("0:00:01.250", 4, 44);
    expect(ctx.fillText).toHaveBeenCalledWith("0:01:02.000", 296, 44);
    expect(screen.getByTestId("replay-density")).toHaveAccessibleName("Recording activity across 2 events");
    const seek = screen.getByRole("slider", { name: "Seek recording" });
    expect(seek).toHaveAttribute("aria-valuetext", "Event 1 of 2, read, 0:00:01.250");
    fireEvent.change(seek, { target: { value: "2" } });
    expect(seek).toHaveAttribute("aria-valuetext", "Event 2 of 2, send, 0:01:02.000");
    expect(useReplayStore.getState().index).toBe(1);
  });
});
