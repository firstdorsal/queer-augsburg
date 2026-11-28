// @vitest-environment happy-dom
import { h, render } from "preact";
import { afterEach, describe, expect, it } from "vitest";
import { Button } from "./button";

let root: HTMLElement;
const mount = (props: Parameters<typeof Button>[0], label: string) => {
    root = document.createElement("div");
    document.body.append(root);
    render(h(Button, props, label), root);
    const element = root.firstElementChild;
    if (!(element instanceof HTMLElement)) throw new Error("no button rendered");
    return element;
};

/**
 * The name a browser computes from the button's content: text of nodes that are neither
 * `visibility: hidden` (Tailwind `invisible`), `display: none` (`hidden`) nor `aria-hidden`.
 * happy-dom has no Tailwind styles and no accessibility tree, so the classes stand in for them.
 */
const nameFromContent = (node: Node): string => {
    if (node.nodeType === Node.TEXT_NODE) return node.textContent ?? "";
    if (!(node instanceof Element)) return "";
    const hidden =
        node.classList.contains("invisible") ||
        node.classList.contains("hidden") ||
        node.hasAttribute("hidden") ||
        node.getAttribute("aria-hidden") === "true";
    return hidden ? "" : [...node.childNodes].map(nameFromContent).join("");
};

afterEach(() => {
    render(null, root);
    root.remove();
});

describe("Button", () => {
    it("keeps its label for screen readers while loading", () => {
        const button = mount({ loading: true }, "Weiter");
        expect(button.getAttribute("aria-busy")).toBe("true");
        const label = button.firstElementChild;
        expect(label?.textContent).toBe("Weiter");
        // Hidden by opacity, which leaves it in the accessibility tree; `invisible` would not.
        expect(label?.classList.contains("opacity-0")).toBe(true);
        expect(nameFromContent(button).trim()).toBe("Weiter");
        // The spinner takes the label's place.
        expect(button.querySelector(".animate-spin")).not.toBeNull();
    });

    it("shows its label plainly when not loading", () => {
        const button = mount({}, "Weiter");
        expect(button.getAttribute("aria-busy")).toBe("false");
        expect(button.textContent).toBe("Weiter");
        expect(button.querySelector(".opacity-0, .animate-spin")).toBeNull();
    });

    it("keeps the label of a loading link button too", () => {
        const link = mount({ loading: true, href: "/login" }, "Anmelden");
        expect(link.tagName).toBe("A");
        expect(nameFromContent(link).trim()).toBe("Anmelden");
    });
});
