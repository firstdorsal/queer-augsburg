import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const theme = readFileSync("src/theme.scss", "utf8");
const tailwindConfig = readFileSync("tailwind.config.js", "utf8");

const defined = new Set([...theme.matchAll(/^\s*(--ui-[a-z0-9-]+):/gm)].map((match) => match[1]));

const sources = (directory: string): string[] =>
    readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
        const path = join(directory, entry.name);
        if (entry.isDirectory()) return sources(path);
        return /\.(tsx?|scss)$/.test(entry.name) && !entry.name.endsWith(".test.ts") ? [path] : [];
    });

describe("design tokens", () => {
    it("defines every variable the code uses", () => {
        const used = sources("src").flatMap((path) =>
            [...readFileSync(path, "utf8").matchAll(/var\((--ui-[a-z0-9-]+)/g)].map(
                (match) => match[1]
            )
        );
        expect(used.filter((name) => !defined.has(name))).toEqual([]);
    });

    it("defines every colour Tailwind exposes", () => {
        const list = /const tokens = \[([\s\S]*?)\];/.exec(tailwindConfig)?.[1] ?? "";
        const tokens = [...list.matchAll(/"([a-z0-9-]+)"/g)].map((match) => `--ui-${match[1]}`);
        expect(tokens.length).toBeGreaterThan(50);
        expect(tokens.filter((name) => !defined.has(name))).toEqual([]);
    });
});

/** The values of one theme: dark mode overrides the light block, the rest it inherits. */
const [lightBlock, darkBlock = ""] = theme.split("@media (prefers-color-scheme: dark)");
const values = (block: string) =>
    new Map([...block.matchAll(/^\s*(--ui-[a-z0-9-]+):\s*([^;]+);/gm)].map((m) => [m[1], m[2]]));
const themes = {
    light: values(lightBlock),
    dark: new Map([...values(lightBlock), ...values(darkBlock)])
};

type Rgba = [number, number, number, number];
const parseColour = (value: string): Rgba => {
    const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(value.trim())?.[1];
    if (hex) {
        const full = hex.length === 3 ? [...hex].map((c) => c + c).join("") : hex;
        const n = parseInt(full, 16);
        return [n >> 16, (n >> 8) & 255, n & 255, 1];
    }
    const rgba = /^rgba?\(([^)]+)\)$/.exec(value.trim())?.[1];
    if (rgba) {
        const [r, g, b, a = 1] = rgba.split(",").map(Number);
        return [r, g, b, a];
    }
    throw new Error(`not a colour: ${value}`);
};
/** A translucent colour as it shows over an opaque one. */
const over = ([r, g, b, a]: Rgba, [R, G, B]: Rgba): Rgba => [
    r * a + R * (1 - a),
    g * a + G * (1 - a),
    b * a + B * (1 - a),
    1
];
// WCAG 2.2 relative luminance and contrast ratio.
const luminance = ([r, g, b]: Rgba) => {
    const channel = (c: number) => {
        const s = c / 255;
        return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
    };
    return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
};
const contrast = (a: Rgba, b: Rgba) => {
    const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
    return (high + 0.05) / (low + 0.05);
};

describe("message colours", () => {
    // As components/ui/message.tsx paints them: the type's colour over --ui-message-base, the
    // text and heading in --ui-message-text/-heading, a warning's both in -warning-text.
    const pairs = ["info", "success", "warning", "error"].flatMap((type): [string, string][] =>
        type === "warning"
            ? [[type, "--ui-message-warning-text"]]
            : [
                  [type, "--ui-message-text"],
                  [type, "--ui-message-heading"]
              ]
    );

    it.each(
        (["light", "dark"] as const).flatMap((name) =>
            pairs.map(([type, text]) => [name, type, text] as const)
        )
    )("%s: the %s message's %s has WCAG AA contrast (4.5:1)", (name, type, text) => {
        const tokens = themes[name];
        const token = (key: string) => {
            const value = tokens.get(key);
            if (value === undefined) throw new Error(`${key} is missing in ${name}`);
            return parseColour(value);
        };
        const background = over(token(`--ui-message-${type}`), token("--ui-message-base"));
        // The 14px message text is not large text, so 4.5:1 applies, also to the bold heading.
        expect(contrast(token(text), background)).toBeGreaterThanOrEqual(4.5);
    });

    it("reads the colours it checks", () => {
        // Guards the parsing above: rsuite's dark info colour gave white text 3.07:1.
        expect(contrast(parseColour("#fff"), parseColour("#1499ef"))).toBeCloseTo(3.07, 2);
        expect(themes.dark.get("--ui-message-text")).toBe("#fff");
        expect(themes.light.get("--ui-message-text")).toBe("#343434");
    });
});
