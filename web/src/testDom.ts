// The DOM harness of the component and page tests (happy-dom); not used by the app.

import { render, type ComponentChild } from "preact";
import { act } from "preact/test-utils";
import { expect } from "vitest";
import { PasskeyCeremonies } from "./passkeys";
import type { G } from "./types";

/** The roots `mount` made that `unmountAll` has not removed yet. */
const mounted = new Set<HTMLElement>();

/** Renders `vnode` into a new element in the body and returns that element. */
export const mount = async (vnode: ComponentChild): Promise<HTMLElement> => {
    const root = document.createElement("div");
    document.body.append(root);
    mounted.add(root);
    await act(() => {
        render(vnode, root);
    });
    return root;
};

/** Unmounts (running `componentWillUnmount`) and removes every root of `mount`. */
export const unmountAll = async (): Promise<void> => {
    for (const root of mounted) {
        await act(() => {
            render(null, root);
        });
        root.remove();
    }
    mounted.clear();
};

/** Runs every pending promise and render (with fake timers: no time passes). */
export const flush = async (): Promise<void> => {
    for (let i = 0; i < 5; i++) {
        await act(async () => {
            await new Promise<void>((resolve) => queueMicrotask(resolve));
        });
    }
};

/**
 * The buttons whose text is `label`; with `match: "start"` also those whose text goes on after
 * it, e.g. a countdown.
 */
export const buttons = (label: string, match: "whole" | "start" = "whole"): HTMLButtonElement[] =>
    [...document.body.querySelectorAll("button")].filter((button) => {
        const text = button.textContent?.trim() ?? "";
        return match === "whole" ? text === label : text.startsWith(label);
    });

/** The `index`th button of `buttons(label, match)`; throws with the page's text when absent. */
export const button = (
    label: string,
    { index = 0, match = "whole" }: { index?: number; match?: "whole" | "start" } = {}
): HTMLButtonElement => {
    const found = buttons(label, match)[index];
    if (!found) throw new Error(`no button "${label}" in: ${document.body.textContent}`);
    return found;
};

export const click = async (target: HTMLElement): Promise<void> => {
    await act(() => target.click());
    await flush();
};

/**
 * What Chrome does when the focused control gets disabled: the focus goes to the body.
 * (happy-dom keeps it on a disabled control and ignores its blur().)
 */
export const dropFocus = (): void => {
    document.body.focus();
    expect(document.activeElement).toBe(document.body);
};

/** The texts of the live regions (`role="status"`) inside `root`. */
export const statusTexts = (root: HTMLElement): (string | null)[] =>
    [...root.querySelectorAll('[role="status"]')].map((element) => element.textContent);

/** A `G` as App builds it: no config, nobody known yet, plus `overrides`. */
export const testG = (overrides: Partial<G> = {}): G => ({
    uiConfig: null,
    qaClient: null,
    passkeyCeremonies: new PasskeyCeremonies(),
    loggedIn: null,
    account: null,
    ref: null,
    meetingId: null,
    ...overrides
});
