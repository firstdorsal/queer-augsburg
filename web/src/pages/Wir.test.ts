// @vitest-environment happy-dom
import { h } from "preact";
import { afterEach, describe, expect, it } from "vitest";
import { AUTH_POLICY } from "../auth";
import { mount, testG, unmountAll } from "../testDom";
import Wir from "./Wir";

afterEach(unmountAll);

describe("/wir", () => {
    it("states the login link's lifetime as the server's policy has it", async () => {
        const root = await mount(h(Wir, { g: testG({}) }));
        const text = (root.textContent ?? "").replace(/\s+/g, " ");
        const match = /Link in der Mail innerhalb von (einer|\d+) Minuten? angeklickt/.exec(text);
        expect(match).not.toBeNull();
        const minutes = match![1] === "einer" ? 1 : Number(match![1]);
        expect(minutes * 60_000).toBe(AUTH_POLICY.magic_link_lifetime_ms);
    });
});
