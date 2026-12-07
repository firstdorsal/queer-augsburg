// @vitest-environment happy-dom
import { h } from "preact";
import { act } from "preact/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountState, AuthFailure, QaClient } from "../api";
import { loginNotLoadedMessage, RETRY_FAILED } from "../auth";
import { button, click, dropFocus, flush, mount, testG, unmountAll } from "../testDom";
import LoginVerify from "./LoginVerify";

const router = vi.hoisted(() => ({ route: vi.fn() }));
vi.mock("preact-router", () => ({ route: router.route }));

const client = {
    inspect_magic_link: vi.fn<QaClient["inspect_magic_link"]>(),
    verify_magic_link: vi.fn<QaClient["verify_magic_link"]>()
};
const g = (loggedIn: boolean | null) =>
    testG({ qaClient: client as unknown as QaClient, loggedIn });
/** The server's text of a code; the page shows whatever the server says. */
const serverMessage = (code: string) => `Text des Servers zu ${code}.`;
const failure = (code: AuthFailure["code"], status = 400): AuthFailure => ({
    ok: false,
    code,
    status,
    message: serverMessage(code),
    retryAfter: null
});

let root: HTMLElement;

beforeEach(() => {
    vi.clearAllMocks();
    vi.spyOn(console, "error").mockImplementation(() => {});
});

afterEach(async () => {
    await unmountAll();
    vi.useRealTimers();
    vi.restoreAllMocks();
});

describe("/login/verify", () => {
    const token = "t".repeat(43);

    beforeEach(() => {
        window.history.replaceState(null, "", `/login/verify#token=${token}`);
        client.inspect_magic_link.mockResolvedValue({
            ok: true,
            email: "a@example.org",
            account_exists: true,
            second_factors: []
        });
        client.verify_magic_link.mockResolvedValue({
            ok: true,
            redirect_to: "/dokumente",
            created: false
        });
    });

    it("names the check's status region by what it says, not just Lädt", async () => {
        client.inspect_magic_link.mockReturnValue(new Promise(() => {}));
        root = await mount(h(LoginVerify, { g: g(false), onLogin: vi.fn() }));
        await flush();
        const region = root.querySelector('[role="status"]');
        expect(region?.textContent).toBe("Link wird geprüft …");
        expect(region?.hasAttribute("aria-label")).toBe(false);
        const name = document.getElementById(region?.getAttribute("aria-labelledby") ?? "");
        expect(name?.textContent).toBe("Link wird geprüft …");
    });

    it("focuses the confirmation when it replaces the check", async () => {
        root = await mount(h(LoginVerify, { g: g(false), onLogin: vi.fn() }));
        await flush();
        expect(window.location.hash).toBe("");
        expect(client.inspect_magic_link).toHaveBeenCalledWith(token);
        expect(document.activeElement).toBe(button("Als a@example.org anmelden"));
    });

    it("goes on when the account loads", async () => {
        const onLogin = vi.fn(async () => "loggedIn" as const);
        root = await mount(h(LoginVerify, { g: g(false), onLogin }));
        await flush();
        await click(button("Als a@example.org anmelden"));
        expect(client.verify_magic_link).toHaveBeenCalledWith(token);
        expect(router.route).toHaveBeenCalledWith("/dokumente", true);
    });

    it("explains a session the browser did not keep (the link is used up)", async () => {
        const onLogin = vi.fn(async () => "loggedOut" as const);
        root = await mount(h(LoginVerify, { g: g(false), onLogin }));
        await flush();
        await click(button("Als a@example.org anmelden"));
        expect(router.route).not.toHaveBeenCalled();
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(
            loginNotLoadedMessage("loggedOut")
        );
        expect(document.activeElement).toBe(button("Neuen Link anfordern"));
        await click(button("Neuen Link anfordern"));
        expect(router.route).toHaveBeenCalledWith("/login");
    });

    it("tries the account again when the server did not answer", async () => {
        const onLogin = vi
            .fn<() => Promise<AccountState>>()
            .mockResolvedValueOnce("unreachable")
            .mockResolvedValueOnce("loggedIn");
        root = await mount(h(LoginVerify, { g: g(false), onLogin }));
        await flush();
        await click(button("Als a@example.org anmelden"));
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(
            loginNotLoadedMessage("unreachable")
        );
        expect(router.route).not.toHaveBeenCalled();
        await click(button("Erneut versuchen"));
        expect(client.verify_magic_link).toHaveBeenCalledOnce();
        expect(router.route).toHaveBeenCalledWith("/dokumente", true);
    });

    /** Logs in by the link with the account unreachable; then each retry waits for `fail`. */
    const unreachableAfterLogin = async () => {
        let answer: (state: AccountState) => void = () => {};
        const onLogin = vi.fn<() => Promise<AccountState>>(
            () => new Promise((resolve) => (answer = resolve))
        );
        onLogin.mockResolvedValueOnce("unreachable");
        root = await mount(h(LoginVerify, { g: g(false), onLogin }));
        await flush();
        await click(button("Als a@example.org anmelden"));
        /** Clicks "Erneut versuchen" from the focus on it, as a keyboard does. */
        const retry = async () => {
            const control = button("Erneut versuchen");
            control.focus();
            await act(() => control.click());
            await flush();
            expect(button("Erneut versuchen").disabled).toBe(true);
        };
        const fail = async () => {
            await act(() => answer("unreachable"));
            await flush();
        };
        return { retry, fail };
    };
    const alert = () => root.querySelector('[role="alert"]');

    it("gives the focus back to Erneut versuchen and says so when the retry fails too", async () => {
        const { retry, fail } = await unreachableAfterLogin();
        expect(alert()?.textContent).toBe(loginNotLoadedMessage("unreachable"));
        for (let attempt = 0; attempt < 2; attempt++) {
            const before = alert();
            await retry();
            dropFocus();
            await fail();
            expect(document.activeElement).toBe(button("Erneut versuchen"));
            // A new alert, so a screen reader announces it again, and its text says it.
            expect(alert()).not.toBe(before);
            expect(alert()?.textContent).toBe(
                `${RETRY_FAILED} ${loginNotLoadedMessage("unreachable")}`
            );
        }
    });

    it("leaves the focus where the member moved it while the retry ran", async () => {
        const { retry, fail } = await unreachableAfterLogin();
        const elsewhere = document.createElement("button");
        document.body.append(elsewhere);
        try {
            await retry();
            elsewhere.focus();
            await fail();
            expect(document.activeElement).toBe(elsewhere);
        } finally {
            elsewhere.remove();
        }
    });

    it.each(["inspect", "verify"] as const)(
        "sends a member without login email to the board (%s answers account_needs_board)",
        async (step) => {
            const needsBoard = failure("account_needs_board", 409);
            if (step === "inspect") client.inspect_magic_link.mockResolvedValue(needsBoard);
            else client.verify_magic_link.mockResolvedValue(needsBoard);
            root = await mount(h(LoginVerify, { g: g(false), onLogin: vi.fn() }));
            await flush();
            if (step === "verify") await click(button("Als a@example.org anmelden"));
            expect(root.querySelector('[role="alert"]')?.textContent).toBe(
                serverMessage("account_needs_board")
            );
            // Neither another try nor a new link to the same address can log in.
            const labels = [...root.querySelectorAll("button")].map((b) => b.textContent?.trim());
            expect(labels).toEqual(["Vorstand kontaktieren", "Zur Startseite"]);
            expect(document.activeElement).toBe(button("Vorstand kontaktieren"));
            await click(button("Vorstand kontaktieren"));
            expect(router.route).toHaveBeenCalledWith("/kontakt");
            await click(button("Zur Startseite"));
            expect(router.route).toHaveBeenCalledWith("/");
        }
    );

    it("keeps both ways for a failure another try can fix", async () => {
        client.inspect_magic_link.mockResolvedValue(failure("rate_limited", 429));
        root = await mount(h(LoginVerify, { g: g(false), onLogin: vi.fn() }));
        await flush();
        const labels = [...root.querySelectorAll("button")].map((b) => b.textContent?.trim());
        expect(labels).toEqual(["Erneut versuchen", "Neuen Link anfordern"]);
        expect(document.activeElement).toBe(button("Erneut versuchen"));
    });

    it.each(["inspect", "verify"] as const)(
        "offers only a new link once the link is void (%s answers link_void)",
        async (step) => {
            const linkVoid = failure("link_void", 410);
            if (step === "inspect") client.inspect_magic_link.mockResolvedValue(linkVoid);
            else client.verify_magic_link.mockResolvedValue(linkVoid);
            root = await mount(h(LoginVerify, { g: g(false), onLogin: vi.fn() }));
            await flush();
            if (step === "verify") await click(button("Als a@example.org anmelden"));
            expect(root.querySelector('[role="alert"]')?.textContent).toBe(
                serverMessage("link_void")
            );
            // Another try with the same link can only fail again.
            const labels = [...root.querySelectorAll("button")].map((b) => b.textContent?.trim());
            expect(labels).toEqual(["Neuen Link anfordern"]);
            expect(document.activeElement).toBe(button("Neuen Link anfordern"));
        }
    );

    it("focuses the first way out of a failed link", async () => {
        client.inspect_magic_link.mockResolvedValue(failure("link_used", 410));
        root = await mount(h(LoginVerify, { g: g(false), onLogin: vi.fn() }));
        await flush();
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(serverMessage("link_used"));
        expect(document.activeElement).toBe(button("Neuen Link anfordern"));
    });
});
