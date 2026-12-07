// @vitest-environment happy-dom
import { readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { h } from "preact";
import { act } from "preact/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { QaClient } from "../api";
import { AUTH_POLICY, INVALID_EMAIL_MESSAGE } from "../auth";
import type { PasskeyCeremonies } from "../passkeys";
import { button, click, dropFocus, flush, mount, testG, unmountAll } from "../testDom";
import Login from "./Login";

const router = vi.hoisted(() => ({ route: vi.fn() }));
vi.mock("preact-router", () => ({ route: router.route }));

/** The browser's passkey requests, as the page gets them through `G`. */
const ceremonies = { getAssertion: vi.fn(), create: vi.fn(), cancel: vi.fn() };

const client = { request_magic_link: vi.fn() };
const g = (loggedIn: boolean | null) =>
    testG({
        qaClient: client as unknown as QaClient,
        passkeyCeremonies: ceremonies as unknown as PasskeyCeremonies,
        loggedIn
    });
/** The server's text of a code; the page shows whatever the server says. */
const serverMessage = (code: string) => `Text des Servers zu ${code}.`;
const failure = (code: string, status = 400) => ({
    ok: false,
    code,
    status,
    message: serverMessage(code),
    retryAfter: null
});

let root: HTMLElement;
const text = () => root.textContent ?? "";

beforeEach(() => {
    vi.clearAllMocks();
    vi.spyOn(console, "error").mockImplementation(() => {});
});

afterEach(async () => {
    await unmountAll();
    vi.useRealTimers();
    vi.restoreAllMocks();
});

describe("/login, the mailed link is the only way in", () => {
    beforeEach(() => {
        // A browser that has passkeys and offers them in the autofill of a field: where a page
        // with a passkey login would show its button and ask the browser.
        vi.stubGlobal(
            "PublicKeyCredential",
            Object.assign(function PublicKeyCredential() {}, {
                isConditionalMediationAvailable: async () => true
            })
        );
    });
    afterEach(() => {
        vi.unstubAllGlobals();
    });

    it("has no passkey button", async () => {
        root = await mount(h(Login, { g: g(false) }));
        const buttons = Array.from(root.querySelectorAll("button"), (element) =>
            element.textContent?.trim()
        );
        expect(buttons).toEqual(["Anmeldelink senden"]);
    });

    it("has no hint about passkeys", async () => {
        root = await mount(h(Login, { g: g(false) }));
        expect(text()).not.toMatch(/passkey/i);
    });

    it("offers no passkeys in the email field", async () => {
        root = await mount(h(Login, { g: g(false) }));
        const input = root.querySelector<HTMLInputElement>("#login-email")!;
        expect(input.getAttribute("autocomplete")).toBe("username");
    });

    it("asks the browser for no passkey, shown or left", async () => {
        root = await mount(h(Login, { g: g(false) }));
        await flush();
        await unmountAll();
        for (const request of Object.values(ceremonies)) expect(request).not.toHaveBeenCalled();
    });

    describe("in the app on an iPhone's home screen", () => {
        beforeEach(() => {
            Object.defineProperty(navigator, "standalone", { configurable: true, value: true });
        });
        afterEach(() => {
            delete (navigator as { standalone?: boolean }).standalone;
        });

        it("says that the link opens in Safari and that the app cannot log in", async () => {
            root = await mount(h(Login, { g: g(false) }));
            const banner = text().replace(/\s+/g, " ");
            expect(banner).toContain("Der Anmeldelink öffnet sich in Safari.");
            expect(banner).toContain(
                "In der App auf dem Home-Bildschirm ist die Anmeldung derzeit nicht möglich; eine Anmeldung in Safari gilt dort nicht."
            );
            expect(banner).not.toMatch(/passkey/i);
        });
    });

    it("shows no such banner in a browser", async () => {
        root = await mount(h(Login, { g: g(false) }));
        expect(text()).not.toContain("Safari");
    });

    it("goes on for a member who is logged in", async () => {
        root = await mount(h(Login, { g: g(true) }));
        expect(router.route).toHaveBeenCalledWith("/ich", true);
    });
});

describe("no page says that a passkey logs in by itself", () => {
    // Resolved by node:path: happy-dom replaces the global URL.
    const src = resolve(dirname(fileURLToPath(import.meta.url)), "..");
    const sources = readdirSync(src, { recursive: true, encoding: "utf8" }).filter(
        (path) => /\.tsx?$/.test(path) && !path.endsWith(".test.ts")
    );

    it.each(["meldest du dich ohne E-Mail", "Mit Passkey anmelden"])("%s", (phrase) => {
        expect(sources.length).toBeGreaterThan(50);
        const saying = sources.filter((path) =>
            readFileSync(resolve(src, path), "utf8").includes(phrase)
        );
        expect(saying).toEqual([]);
    });
});

describe("/login?redirect_to=", () => {
    afterEach(() => {
        window.history.replaceState(null, "", "/login");
    });

    /** Asks for a link to a@example.org and returns the target the request carried. */
    const requestedTarget = async () => {
        client.request_magic_link.mockResolvedValue({ ok: true });
        root = await mount(h(Login, { g: g(false) }));
        const input = root.querySelector<HTMLInputElement>("#login-email")!;
        await act(() => {
            input.value = "a@example.org";
            input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        await click(button("Anmeldelink senden"));
        expect(client.request_magic_link).toHaveBeenCalledOnce();
        const [email, target] = client.request_magic_link.mock.calls[0];
        expect(email).toBe("a@example.org");
        await unmountAll();
        client.request_magic_link.mockClear();
        return target;
    };
    /** Where the page sends a member who is logged in. */
    const routedTo = async () => {
        root = await mount(h(Login, { g: g(true) }));
        expect(router.route).toHaveBeenCalledOnce();
        const [target, replace] = router.route.mock.calls[0];
        expect(replace).toBe(true);
        await unmountAll();
        router.route.mockClear();
        return target;
    };

    it("sends a logged-in member to a valid target and a link request carries it; an invalid one counts as none", async () => {
        window.history.replaceState(null, "", "/login?redirect_to=/ich%3Fpasskey%3Dadd");
        expect(await routedTo()).toBe("/ich?passkey=add");
        expect(await requestedTarget()).toBe("/ich?passkey=add");

        window.history.replaceState(null, "", "/login?redirect_to=%2F%2Fevil.example%2Fich");
        expect(await routedTo()).toBe("/ich");
        expect(await requestedTarget()).toBeNull();
    });
});

describe("/login, link", () => {
    it("announces the sent link and moves the focus to it, and back to the field", async () => {
        client.request_magic_link.mockResolvedValue({ ok: true });
        root = await mount(h(Login, { g: g(false) }));
        const input = root.querySelector<HTMLInputElement>("#login-email")!;
        await act(() => {
            input.value = "a@example.org";
            input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        button("Anmeldelink senden").focus();
        await click(button("Anmeldelink senden"));
        expect(client.request_magic_link).toHaveBeenCalledWith("a@example.org", null);
        const sent = root.querySelector<HTMLElement>("p.LoginSent")!;
        expect(sent.getAttribute("role")).toBe("status");
        expect(sent.textContent).toContain("a@example.org");
        expect(document.activeElement).toBe(sent);

        await click(button("Andere Adresse verwenden"));
        expect(document.activeElement).toBe(root.querySelector("#login-email"));
    });

    it("states the link's lifetime and the wait for another as the server's policy has them", async () => {
        client.request_magic_link.mockResolvedValue({ ok: true });
        root = await mount(h(Login, { g: g(false) }));
        const input = root.querySelector<HTMLInputElement>("#login-email")!;
        await act(() => {
            input.value = "a@example.org";
            input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        await click(button("Anmeldelink senden"));
        const sent = (root.querySelector("p.LoginSent")?.textContent ?? "").replace(/\s+/g, " ");
        /** The minutes in the sentence matched by `pattern` ("eine…" is 1), in ms. */
        const statedMs = (pattern: RegExp): number => {
            const match = pattern.exec(sent);
            if (!match) throw new Error(`${pattern} not in: ${sent}`);
            return (/^einer?$/.test(match[1]) ? 1 : Number(match[1])) * 60_000;
        };
        expect(statedMs(/Er gilt (eine|\d+) Minuten?\./)).toBe(AUTH_POLICY.magic_link_lifetime_ms);
        expect(statedMs(/fordere nach (einer|\d+) Minuten? einen neuen an\./)).toBe(
            AUTH_POLICY.magic_link_cooldown_ms
        );
    });

    it("asks for an address before it sends anything", async () => {
        root = await mount(h(Login, { g: g(false) }));
        await click(button("Anmeldelink senden"));
        expect(client.request_magic_link).not.toHaveBeenCalled();
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(INVALID_EMAIL_MESSAGE);
    });

    it("gives the focus back to the field after a refused address (Enter)", async () => {
        client.request_magic_link.mockResolvedValue(failure("invalid_email"));
        root = await mount(h(Login, { g: g(false) }));
        const input = root.querySelector<HTMLInputElement>("#login-email")!;
        await act(() => {
            input.value = "kaputt";
            input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        input.focus();
        await act(() => input.form!.requestSubmit());
        // Chrome moves the focus off a field that gets disabled.
        dropFocus();
        await flush();
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(
            serverMessage("invalid_email")
        );
        expect(document.activeElement).toBe(input);
    });

    it("moves the focus to the sent text again after another link", async () => {
        vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
        client.request_magic_link.mockResolvedValue({ ok: true });
        root = await mount(h(Login, { g: g(false) }));
        const input = root.querySelector<HTMLInputElement>("#login-email")!;
        await act(() => {
            input.value = "a@example.org";
            input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        await click(button("Anmeldelink senden"));
        await act(async () => {
            await vi.advanceTimersByTimeAsync(AUTH_POLICY.magic_link_cooldown_ms - 1_000);
        });
        expect(button("Neuen Link senden", { match: "start" }).disabled).toBe(true);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(1_000);
        });
        const resend = button("Neuen Link senden", { match: "start" });
        expect(resend.disabled).toBe(false);
        resend.focus();
        await click(button("Neuen Link senden", { match: "start" }));
        expect(client.request_magic_link).toHaveBeenCalledTimes(2);
        // The button waits a minute again (disabled): the text says what happened.
        expect(button("Neuen Link senden", { match: "start" }).disabled).toBe(true);
        expect(document.activeElement).toBe(root.querySelector("p.LoginSent"));
    });

    it("waits as long as the server says after a refused request for another link", async () => {
        vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
        client.request_magic_link.mockResolvedValue({ ok: true });
        root = await mount(h(Login, { g: g(false) }));
        const input = root.querySelector<HTMLInputElement>("#login-email")!;
        await act(() => {
            input.value = "a@example.org";
            input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        await click(button("Anmeldelink senden"));
        await act(async () => {
            await vi.advanceTimersByTimeAsync(AUTH_POLICY.magic_link_cooldown_ms);
        });
        expect(button("Neuen Link senden").disabled).toBe(false);

        // The server's 429 with `Retry-After: 17`.
        client.request_magic_link.mockResolvedValue({
            ...failure("rate_limited", 429),
            retryAfter: 17
        });
        await click(button("Neuen Link senden"));
        expect(client.request_magic_link).toHaveBeenCalledTimes(2);
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(
            serverMessage("rate_limited")
        );
        const waiting = button("Neuen Link senden", { match: "start" });
        expect(waiting.textContent?.trim()).toBe("Neuen Link senden (in 17 s)");
        expect(waiting.disabled).toBe(true);
        await click(waiting);
        expect(client.request_magic_link).toHaveBeenCalledTimes(2);

        await act(async () => {
            await vi.advanceTimersByTimeAsync(16_000);
        });
        expect(button("Neuen Link senden (in 1 s)").disabled).toBe(true);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(1_000);
        });
        expect(button("Neuen Link senden").disabled).toBe(false);
    });

    it("keeps the button for another link usable after a failure that names no wait", async () => {
        vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
        client.request_magic_link.mockResolvedValue({ ok: true });
        root = await mount(h(Login, { g: g(false) }));
        const input = root.querySelector<HTMLInputElement>("#login-email")!;
        await act(() => {
            input.value = "a@example.org";
            input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        await click(button("Anmeldelink senden"));
        await act(async () => {
            await vi.advanceTimersByTimeAsync(AUTH_POLICY.magic_link_cooldown_ms);
        });
        client.request_magic_link.mockResolvedValue(failure("internal", 500));
        await click(button("Neuen Link senden"));
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(serverMessage("internal"));
        const again = button("Neuen Link senden", { match: "start" });
        expect(again.textContent?.trim()).toBe("Neuen Link senden");
        expect(again.disabled).toBe(false);
    });
});
