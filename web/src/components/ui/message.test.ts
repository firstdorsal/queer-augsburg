// @vitest-environment happy-dom
import { h, render } from "preact";
import { afterEach, describe, expect, it } from "vitest";
import { Message } from "./message";

let root: HTMLElement;
const roleOf = (props: Parameters<typeof Message>[0]) => {
    root = document.createElement("div");
    document.body.append(root);
    render(h(Message, props, "Text"), root);
    return root.firstElementChild?.getAttribute("role");
};

afterEach(() => {
    render(null, root);
    root.remove();
});

describe("Message role", () => {
    it.each([
        ["error", "alert"],
        ["warning", "alert"],
        ["info", "status"],
        ["success", "status"]
    ] as const)("a %s message is a %s", (type, role) => {
        expect(roleOf({ type })).toBe(role);
    });

    it("takes the role it is given instead", () => {
        // Inside a live region that is already on the page, a second one must not be nested.
        expect(roleOf({ type: "info", role: "none" })).toBe("none");
        expect(roleOf({ type: "error", role: "status" })).toBe("status");
    });
});
