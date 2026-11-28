// @vitest-environment happy-dom
import { h } from "preact";
import { act } from "preact/test-utils";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { Message } from "./message";
import { toaster } from "./toaster";

// happy-dom knows the popover attribute but not its methods; the toasts open one.
beforeAll(() => {
    Object.assign(HTMLElement.prototype, { showPopover() {}, hidePopover() {} });
});
afterAll(() => {
    const prototype = HTMLElement.prototype as Partial<HTMLElement>;
    delete prototype.showPopover;
    delete prototype.hidePopover;
});

beforeEach(() => {
    vi.useFakeTimers();
});
afterEach(() => {
    vi.useRealTimers();
});

const HOUR_MS = 3_600_000;
const push = (text: string, duration: number) =>
    act(() => {
        toaster.push(h(Message, { type: "warning", closable: true }, text), { duration });
    });
const shown = (text: string) => document.body.textContent?.includes(text) ?? false;
const pass = (ms: number) =>
    act(() => {
        vi.advanceTimersByTime(ms);
    });
/** The mouse enters or leaves the toast of the one message that shows. */
const mouse = (event: "mouseenter" | "mouseleave") =>
    act(() => {
        const message = document.body.querySelector<HTMLElement>('[role="alert"]')!;
        message.parentElement!.dispatchEvent(new MouseEvent(event));
    });

describe("toaster", () => {
    it("closes a toast after its duration", async () => {
        await push("zeitlich begrenzt", 10_000);
        await pass(9_999);
        expect(shown("zeitlich begrenzt")).toBe(true);
        await pass(1);
        expect(shown("zeitlich begrenzt")).toBe(false);
    });

    it("stops the time under the mouse and starts it anew when the mouse leaves", async () => {
        await push("unter der Maus", 10_000);
        await pass(9_999);
        await mouse("mouseenter");
        await pass(HOUR_MS);
        expect(shown("unter der Maus")).toBe(true);
        await mouse("mouseleave");
        await pass(9_999);
        expect(shown("unter der Maus")).toBe(true);
        await pass(1);
        expect(shown("unter der Maus")).toBe(false);
    });

    it("keeps a toast of duration 0 until its message is closed, also after the mouse left it", async () => {
        await push("bleibt offen", 0);
        await pass(HOUR_MS);
        expect(shown("bleibt offen")).toBe(true);
        expect(document.body.querySelector("[popover]")).not.toBeNull();

        await mouse("mouseenter");
        await mouse("mouseleave");
        await pass(HOUR_MS);
        expect(shown("bleibt offen")).toBe(true);

        const close = document.body.querySelector<HTMLElement>('[aria-label="Schließen"]')!;
        await act(() => close.click());
        expect(shown("bleibt offen")).toBe(false);
        // Not only the message: its toast is gone, so no empty box stays on the page.
        expect(document.body.querySelector("[popover]")).toBeNull();
    });
});
