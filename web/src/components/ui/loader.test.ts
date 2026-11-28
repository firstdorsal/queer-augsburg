// @vitest-environment happy-dom
import { h, render } from "preact";
import { afterEach, describe, expect, it } from "vitest";
import { Loader } from "./loader";

let root: HTMLElement;
const mount = (props: Parameters<typeof Loader>[0]) => {
    root = document.createElement("div");
    document.body.append(root);
    render(h(Loader, props), root);
    const region = root.querySelector('[role="status"]');
    if (!region) throw new Error("no status region rendered");
    return region;
};

afterEach(() => {
    render(null, root);
    root.remove();
});

describe("Loader", () => {
    it("is named by its text, which says what is happening", () => {
        const region = mount({ content: "Link wird geprüft …" });
        expect(region.hasAttribute("aria-label")).toBe(false);
        const labelledBy = region.getAttribute("aria-labelledby");
        expect(labelledBy).toBeTruthy();
        const label = document.getElementById(labelledBy ?? "");
        expect(label?.textContent).toBe("Link wird geprüft …");
        expect(region.contains(label)).toBe(true);
    });

    it("gives two loaders on one page names of their own", () => {
        root = document.createElement("div");
        document.body.append(root);
        render(
            h("div", null, h(Loader, { content: "Suche…" }), h(Loader, { content: "Lädt…" })),
            root
        );
        const names = [...root.querySelectorAll('[role="status"]')].map(
            (region) =>
                document.getElementById(region.getAttribute("aria-labelledby") ?? "")?.textContent
        );
        expect(names).toEqual(["Suche…", "Lädt…"]);
    });

    it("is called Lädt when it has no text", () => {
        const region = mount({ size: "md" });
        expect(region.getAttribute("aria-label")).toBe("Lädt");
        expect(region.hasAttribute("aria-labelledby")).toBe(false);
    });
});
