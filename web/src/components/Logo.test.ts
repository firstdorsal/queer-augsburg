import { existsSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import { selectLogo } from "./Logo";

describe("logo", () => {
    afterEach(() => {
        vi.useRealTimers();
    });

    // A relative path breaks on nested routes such as /login/verify or /dokumente/<id>.
    it.each([
        ["Trans Awareness Week", new Date(2026, 10, 15)],
        ["the rest of the year", new Date(2026, 5, 1)]
    ])("is an absolute path that exists (%s)", (_name, day) => {
        vi.useFakeTimers({ now: day });
        const path = selectLogo();
        expect(path).toMatch(/^\/logos\//);
        expect(existsSync(new URL(`../../public${path}`, import.meta.url))).toBe(true);
    });
});
