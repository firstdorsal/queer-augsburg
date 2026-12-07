// @vitest-environment happy-dom
import { h } from "preact";
import { act } from "preact/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountState, AuthFailure, QaClient } from "../api";
import type { SecondFactorKind } from "../apiTypes/SecondFactorKind";
import { AUTH_POLICY, loginNotLoadedMessage, TOTP_CODE_MESSAGE } from "../auth";
import LoginVerify from "../pages/LoginVerify";
import type { PasskeyCeremonies, PasskeyResult } from "../passkeys";
import { button, buttons, click, dropFocus, flush, mount, testG, unmountAll } from "../testDom";
import { requestOptions } from "../testFixtures";
import {
    CEREMONY_RENEW_MS,
    noPasskeyDialogText,
    PASSKEY_SILENT_MS,
    passkeyNotUsedText,
    passkeysUnsupportedText,
    stepIntro,
    WAITING_FOR_PASSKEY,
    WRONG_TRIES_HINT
} from "./LoginSecondFactor";

const router = vi.hoisted(() => ({ route: vi.fn() }));
vi.mock("preact-router", () => ({ route: router.route }));

// The browser check is replaced; the texts stay the module's own.
const browser = vi.hoisted(() => ({ passkeysSupported: vi.fn(() => true) }));
vi.mock("../passkeys", async (importOriginal) => ({
    ...(await importOriginal<typeof import("../passkeys")>()),
    ...browser
}));
/** The browser's passkey requests, as the page gets them through `G`. */
const ceremonies = {
    getAssertion: vi.fn<PasskeyCeremonies["getAssertion"]>(),
    create: vi.fn(),
    cancel: vi.fn()
};

const client = {
    inspect_magic_link: vi.fn<QaClient["inspect_magic_link"]>(),
    verify_magic_link: vi.fn<QaClient["verify_magic_link"]>(),
    passkey_second_factor_start: vi.fn<QaClient["passkey_second_factor_start"]>()
};
const g = () =>
    testG({
        qaClient: client as unknown as QaClient,
        passkeyCeremonies: ceremonies as unknown as PasskeyCeremonies,
        loggedIn: false
    });
const serverMessage = (code: string) => `Text des Servers zu ${code}.`;
const failure = (code: AuthFailure["code"], status = 400): AuthFailure => ({
    ok: false,
    code,
    status,
    message: serverMessage(code),
    retryAfter: null
});
/** A ceremony of the passkey step; `n` tells two apart. */
const ceremony = (n: number) => ({
    ok: true as const,
    ceremony_id: `c${n}`,
    options: { ...requestOptions(), challenge: `challenge${n}` }
});
const credential = { id: "k" } as unknown as Extract<
    Awaited<ReturnType<PasskeyCeremonies["getAssertion"]>>,
    { ok: true }
>["credential"];
type Assertion = PasskeyResult<typeof credential>;
const cancelled: Assertion = { ok: false, kind: "cancelled", message: "" };

const TOKEN = "t".repeat(43);
const STORED = "login_link_token";
const AS = "Als a@example.org anmelden";
const KEY = "Passkey verwenden";

let root: HTMLElement;
let onLogin: ReturnType<typeof vi.fn<() => Promise<AccountState>>>;
const text = () => root.textContent ?? "";
const codeField = () => root.querySelector<HTMLInputElement>("#login-code");
const statusRegion = () => root.querySelector<HTMLElement>(".LoginNotice");
const alertText = () => root.querySelector('[role="alert"]')?.textContent ?? null;
const stored = () => sessionStorage.getItem(STORED);

const type = async (value: string) => {
    const field = codeField()!;
    await act(() => {
        field.value = value;
        field.dispatchEvent(new Event("input", { bubbles: true }));
    });
};
/** Enter in the code field. */
const submitCode = async () => {
    await act(() => codeField()!.form!.requestSubmit());
    await flush();
};

/** /login/verify for an account with `factors`, up to the confirmation. */
const openPage = async (factors: unknown[] | undefined) => {
    window.history.replaceState(null, "", `/login/verify#token=${TOKEN}`);
    // Without `second_factors`: the answer of a server from before the second factor.
    client.inspect_magic_link.mockResolvedValue({
        ok: true,
        email: "a@example.org",
        account_exists: true,
        ...(factors === undefined ? {} : { second_factors: factors })
    } as Awaited<ReturnType<QaClient["inspect_magic_link"]>>);
    root = await mount(h(LoginVerify, { g: g(), onLogin }));
    await flush();
};
/** …and the click on "Als … anmelden". */
const openStep = async (factors: SecondFactorKind[]) => {
    await openPage(factors);
    await click(button(AS));
};

beforeEach(() => {
    vi.clearAllMocks();
    Object.values(ceremonies).forEach((request) => request.mockReset());
    Object.values(client).forEach((request) => request.mockReset());
    browser.passkeysSupported.mockReturnValue(true);
    sessionStorage.clear();
    onLogin = vi.fn(async () => "loggedIn" as const);
    client.verify_magic_link.mockResolvedValue({
        ok: true,
        redirect_to: "/dokumente",
        created: false
    });
    client.passkey_second_factor_start.mockResolvedValue(ceremony(1));
    ceremonies.getAssertion.mockReturnValue(new Promise(() => {}));
    vi.spyOn(console, "error").mockImplementation(() => {});
});

afterEach(async () => {
    await unmountAll();
    vi.useRealTimers();
    vi.restoreAllMocks();
});

describe("the second step opens", () => {
    it("with the click of an account that has a second factor, which logs nobody in", async () => {
        await openStep(["Passkey", "Totp"]);
        expect(client.verify_magic_link).not.toHaveBeenCalled();
        expect(text()).toContain(
            "Bestätige die Anmeldung als a@example.org mit deinem Passkey oder einem Code aus deiner Authenticator-App."
        );
        expect(buttons(AS)).toHaveLength(0);
    });

    it("not for an account without one, whose click logs in", async () => {
        await openStep([]);
        expect(client.verify_magic_link).toHaveBeenCalledExactlyOnceWith(TOKEN);
        expect(router.route).toHaveBeenCalledWith("/dokumente", true);
        expect(stored()).toBeNull();
    });

    it("not with the answer of a server from before the second factor (no second_factors)", async () => {
        await openPage(undefined);
        await click(button(AS));
        expect(client.verify_magic_link).toHaveBeenCalledExactlyOnceWith(TOKEN);
        expect(text()).not.toContain("Bestätige die Anmeldung");
    });

    it.each([
        [
            ["Passkey", "Totp"],
            [KEY, "oder", "Code aus der Authenticator-App"]
        ],
        [["Passkey"], [KEY]],
        [["Totp"], ["Code aus der Authenticator-App"]],
        // A kind this bundle does not know is left out.
        [["Passkey", "SmartCard"], [KEY]]
    ] as const)("with what the account has: %j", async (factors, shown) => {
        await openStep([...factors] as SecondFactorKind[]);
        const passkey = buttons(KEY)[0] ?? null;
        const or = root.querySelector(".LoginOr");
        expect(
            [
                passkey && KEY,
                or?.textContent ?? null,
                codeField() && "Code aus der Authenticator-App"
            ].filter((part) => part)
        ).toEqual(shown);
        // In this order: the passkey, "oder", the code.
        if (shown.length === 3) {
            expect(
                passkey!.compareDocumentPosition(or!) & Node.DOCUMENT_POSITION_FOLLOWING
            ).toBeTruthy();
            expect(
                or!.compareDocumentPosition(codeField()!) & Node.DOCUMENT_POSITION_FOLLOWING
            ).toBeTruthy();
        }
    });

    it.each([
        [["Passkey", "Totp"], "mit deinem Passkey oder einem Code aus deiner Authenticator-App."],
        [["Passkey"], "mit deinem Passkey."],
        [["Totp"], "mit einem Code aus deiner Authenticator-App."]
    ] as const)("asks for what %j has", async (factors, asked) => {
        await openStep([...factors]);
        const kinds: readonly SecondFactorKind[] = factors;
        expect(stepIntro(kinds.includes("Passkey"), kinds.includes("Totp"))).toBe(asked);
        expect(text()).toContain(`Bestätige die Anmeldung als a@example.org ${asked}`);
    });

    it("with the focus on its first control", async () => {
        await openStep(["Passkey", "Totp"]);
        expect(document.activeElement).toBe(button(KEY));
        await unmountAll();
        await openStep(["Totp"]);
        expect(document.activeElement).toBe(codeField());
    });

    it("when the login asks for a second factor set up since the link was looked at", async () => {
        await openPage([]);
        client.verify_magic_link.mockResolvedValueOnce(failure("second_factor_required", 401));
        client.inspect_magic_link.mockResolvedValue({
            ok: true,
            email: "a@example.org",
            account_exists: true,
            second_factors: ["Totp"]
        });
        await click(button(AS));
        expect(codeField()).not.toBeNull();
        expect(document.activeElement).toBe(codeField());
        // Asked which factor, not tried again.
        expect(client.verify_magic_link).toHaveBeenCalledOnce();
        expect(client.inspect_magic_link).toHaveBeenCalledTimes(2);
    });

    it("does not go round in circles when the server asks for a factor it does not name", async () => {
        await openPage([]);
        client.verify_magic_link.mockResolvedValueOnce(failure("second_factor_required", 401));
        client.inspect_magic_link.mockResolvedValue({
            ok: true,
            email: "a@example.org",
            account_exists: true,
            second_factors: ["SmartCard" as SecondFactorKind]
        });
        await click(button(AS));
        expect(alertText()).toBe(serverMessage("second_factor_required"));
        expect(buttons(AS)).toHaveLength(0);
        expect(client.verify_magic_link).toHaveBeenCalledOnce();
    });

    it("fetches the passkey step's ceremony when it shows, not before", async () => {
        await openPage(["Passkey"]);
        expect(client.passkey_second_factor_start).not.toHaveBeenCalled();
        await click(button(AS));
        expect(client.passkey_second_factor_start).toHaveBeenCalledExactlyOnceWith(TOKEN);
        expect(ceremonies.getAssertion).not.toHaveBeenCalled();
    });

    it("fetches none for an account with the Authenticator-App only", async () => {
        await openStep(["Totp"]);
        expect(client.passkey_second_factor_start).not.toHaveBeenCalled();
    });
});

describe("the second step, passkey", () => {
    it("asks the browser within the tap, with the fetched options and no request in between", async () => {
        await openStep(["Passkey"]);
        await act(() => {
            button(KEY).click();
            expect(ceremonies.getAssertion).toHaveBeenCalledExactlyOnceWith(ceremony(1).options);
        });
        expect(client.passkey_second_factor_start).toHaveBeenCalledOnce();
    });

    it("logs in with the passkey's answer to that ceremony, and forgets the link", async () => {
        ceremonies.getAssertion.mockResolvedValue({ ok: true, credential });
        await openStep(["Passkey"]);
        expect(stored()).not.toBeNull();
        await click(button(KEY));
        expect(client.verify_magic_link).toHaveBeenCalledExactlyOnceWith(TOKEN, {
            passkey: { ceremony_id: "c1", credential }
        });
        expect(router.route).toHaveBeenCalledWith("/dokumente", true);
        expect(stored()).toBeNull();
    });

    it("stays and explains when the account does not load afterwards", async () => {
        ceremonies.getAssertion.mockResolvedValue({ ok: true, credential });
        onLogin.mockResolvedValue("loggedOut");
        await openStep(["Passkey"]);
        await click(button(KEY));
        expect(router.route).not.toHaveBeenCalled();
        expect(alertText()).toBe(loginNotLoadedMessage("loggedOut"));
    });

    it("renews the ceremony every 4 minutes ahead of the tap, which then asks within the click", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        client.passkey_second_factor_start
            .mockResolvedValueOnce(ceremony(1))
            .mockResolvedValueOnce(ceremony(2))
            .mockResolvedValueOnce(ceremony(3));
        await openStep(["Passkey"]);
        expect(CEREMONY_RENEW_MS).toBeLessThan(AUTH_POLICY.ceremony_lifetime_ms);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(CEREMONY_RENEW_MS - 1);
        });
        expect(client.passkey_second_factor_start).toHaveBeenCalledOnce();
        await act(async () => {
            await vi.advanceTimersByTimeAsync(1);
        });
        await flush();
        expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
        await act(() => {
            button(KEY).click();
            expect(ceremonies.getAssertion).toHaveBeenCalledExactlyOnceWith(ceremony(2).options);
        });
        expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
    });

    describe("holds the renewal while the ceremony is in use", () => {
        /** A tap 1 s before the renewal is due, with the browser still asking after it. */
        const tapBeforeRenewal = async () => {
            vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
            let answer: (result: Assertion) => void = () => {};
            ceremonies.getAssertion.mockReturnValue(new Promise((resolve) => (answer = resolve)));
            client.passkey_second_factor_start
                .mockResolvedValueOnce(ceremony(1))
                .mockResolvedValueOnce(ceremony(2));
            await openStep(["Passkey"]);
            await act(async () => {
                await vi.advanceTimersByTimeAsync(CEREMONY_RENEW_MS - 1_000);
            });
            await click(button(KEY));
            await act(async () => {
                await vi.advanceTimersByTimeAsync(2_000);
            });
            await flush();
            // The server's start would have deleted the ceremony the browser answers.
            expect(client.passkey_second_factor_start).toHaveBeenCalledOnce();
            return async (result: Assertion) => {
                await act(() => answer(result));
                await flush();
            };
        };

        it("so the answer goes with the ceremony it was asked for", async () => {
            const answer = await tapBeforeRenewal();
            await answer({ ok: true, credential });
            expect(client.verify_magic_link).toHaveBeenCalledExactlyOnceWith(TOKEN, {
                passkey: { ceremony_id: "c1", credential }
            });
            expect(client.passkey_second_factor_start).toHaveBeenCalledOnce();
        });

        it("and runs it once the browser's request ended without a login", async () => {
            const answer = await tapBeforeRenewal();
            await answer(cancelled);
            expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
            await act(() => {
                button(KEY).click();
                expect(ceremonies.getAssertion).toHaveBeenLastCalledWith(ceremony(2).options);
            });
        });

        it("and while a login with a code runs", async () => {
            vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
            let login: (
                value: Awaited<ReturnType<QaClient["verify_magic_link"]>>
            ) => void = () => {};
            client.verify_magic_link.mockReturnValue(new Promise((resolve) => (login = resolve)));
            client.passkey_second_factor_start
                .mockResolvedValueOnce(ceremony(1))
                .mockResolvedValueOnce(ceremony(2));
            await openStep(["Passkey", "Totp"]);
            await type("123456");
            await submitCode();
            await act(async () => {
                await vi.advanceTimersByTimeAsync(CEREMONY_RENEW_MS);
            });
            expect(client.passkey_second_factor_start).toHaveBeenCalledOnce();
            await act(() => login(failure("second_factor_rejected", 401)));
            await flush();
            expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
        });
    });

    it("renews nothing after the login, and a renewal still on its way shows nothing", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        let renewal: (
            value: Awaited<ReturnType<QaClient["passkey_second_factor_start"]>>
        ) => void = () => {};
        client.passkey_second_factor_start
            .mockResolvedValueOnce(ceremony(1))
            .mockReturnValueOnce(new Promise((resolve) => (renewal = resolve)));
        onLogin.mockReturnValue(new Promise(() => {}));
        await openStep(["Passkey", "Totp"]);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(CEREMONY_RENEW_MS);
        });
        expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
        await type("123456");
        await submitCode();
        expect(onLogin).toHaveBeenCalledOnce();
        expect(vi.getTimerCount()).toBe(0);
        // The link is used now: the renewal's answer says so, and must not end the page.
        await act(() => renewal(failure("link_used", 410)));
        await flush();
        expect(alertText()).toBeNull();
        expect(buttons("Neuen Link anfordern")).toHaveLength(0);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(2 * CEREMONY_RENEW_MS);
        });
        expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
    });

    it("renews nothing after a login with a passkey", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        ceremonies.getAssertion.mockResolvedValue({ ok: true, credential });
        onLogin.mockReturnValue(new Promise(() => {}));
        client.passkey_second_factor_start.mockResolvedValue(ceremony(1));
        await openStep(["Passkey"]);
        await click(button(KEY));
        expect(onLogin).toHaveBeenCalledOnce();
        // No renewal waits for its time any more.
        expect(vi.getTimerCount()).toBe(0);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(2 * CEREMONY_RENEW_MS);
        });
        expect(client.passkey_second_factor_start).toHaveBeenCalledOnce();
    });

    it("renews a ceremony that got old while the tab was hidden when it shows again", async () => {
        client.passkey_second_factor_start
            .mockResolvedValueOnce(ceremony(1))
            .mockResolvedValueOnce(ceremony(2));
        await openStep(["Passkey"]);
        // Timers stand still on a sleeping device; the clock does not.
        const now = Date.now();
        vi.spyOn(Date, "now").mockReturnValue(now + CEREMONY_RENEW_MS);
        vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
        await act(() => {
            document.dispatchEvent(new Event("visibilitychange"));
        });
        await flush();
        expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
        await act(() => {
            button(KEY).click();
            expect(ceremonies.getAssertion).toHaveBeenCalledExactlyOnceWith(ceremony(2).options);
        });
    });

    it("fetches before asking only when the renewal failed", async () => {
        client.passkey_second_factor_start
            .mockResolvedValueOnce(failure("network", 0))
            .mockResolvedValueOnce(ceremony(2));
        await openStep(["Passkey"]);
        expect(alertText()).toBeNull();
        await click(button(KEY));
        expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
        expect(ceremonies.getAssertion).toHaveBeenCalledExactlyOnceWith(ceremony(2).options);
    });

    it.each([
        ["a refused passkey", "second_factor_rejected", 401],
        ["a ceremony the server no longer has", "ceremony_invalid", 400]
    ] as const)(
        "after %s: says so, stays, and fetches a new ceremony",
        async (_name, code, status) => {
            ceremonies.getAssertion.mockResolvedValue({ ok: true, credential });
            let login: (
                value: Awaited<ReturnType<QaClient["verify_magic_link"]>>
            ) => void = () => {};
            client.verify_magic_link.mockReturnValue(new Promise((resolve) => (login = resolve)));
            client.passkey_second_factor_start
                .mockResolvedValueOnce(ceremony(1))
                .mockResolvedValueOnce(ceremony(2));
            await openStep(["Passkey"]);
            button(KEY).focus();
            await click(button(KEY));
            // Chrome moves the focus off the button, disabled while the login runs.
            expect(button(KEY).disabled).toBe(true);
            dropFocus();
            await act(() => login(failure(code, status)));
            await flush();
            expect(alertText()).toBe(serverMessage(code));
            expect(button(KEY).disabled).toBe(false);
            expect(client.passkey_second_factor_start).toHaveBeenCalledTimes(2);
            // Never tried again by itself.
            expect(client.verify_magic_link).toHaveBeenCalledOnce();
            expect(document.activeElement).toBe(button(KEY));
            await click(button(KEY));
            expect(ceremonies.getAssertion).toHaveBeenLastCalledWith(ceremony(2).options);
        }
    );

    it("says that nothing happened when the dialog ends without a passkey, as a status", async () => {
        let answer: (result: Assertion) => void = () => {};
        ceremonies.getAssertion.mockReturnValue(new Promise((resolve) => (answer = resolve)));
        client.passkey_second_factor_start
            .mockResolvedValueOnce(ceremony(1))
            .mockResolvedValueOnce(ceremony(2));
        await openStep(["Passkey", "Totp"]);
        const region = statusRegion();
        expect(region?.getAttribute("role")).toBe("status");
        expect(region?.textContent).toBe("");
        button(KEY).focus();
        await click(button(KEY));
        dropFocus();
        await act(() => answer(cancelled));
        await flush();
        expect(statusRegion()).toBe(region);
        expect(region?.textContent).toBe(passkeyNotUsedText(true));
        // No second live region inside the first, which would announce it twice.
        expect(region?.querySelector('[role="alert"], [role="status"]')).toBeNull();
        expect(alertText()).toBeNull();
        expect(button(KEY).disabled).toBe(false);
        expect(document.activeElement).toBe(button(KEY));
    });

    it("keeps the ceremony after a dialog the browser ended: a quick second tap asks at once", async () => {
        ceremonies.getAssertion.mockResolvedValueOnce(cancelled);
        await openStep(["Passkey"]);
        await click(button(KEY));
        await act(() => {
            button(KEY).click();
            expect(ceremonies.getAssertion).toHaveBeenLastCalledWith(ceremony(1).options);
        });
        expect(ceremonies.getAssertion).toHaveBeenCalledTimes(2);
        expect(client.passkey_second_factor_start).toHaveBeenCalledOnce();
    });

    it("names the way out the account has when the dialog ends without a passkey", async () => {
        ceremonies.getAssertion.mockResolvedValue(cancelled);
        await openStep(["Passkey"]);
        await click(button(KEY));
        expect(statusRegion()?.textContent).toBe(passkeyNotUsedText(false));
        expect(passkeyNotUsedText(false)).toBe(
            "Kein Passkey verwendet. Versuche es noch einmal. Du kannst den Link auch in einem anderen Browser öffnen oder dich an den Vorstand wenden."
        );
        expect(passkeyNotUsedText(true)).toBe(
            "Kein Passkey verwendet. Versuche es noch einmal. Du kannst auch den Code aus deiner Authenticator-App eingeben oder den Link in einem anderen Browser öffnen."
        );
    });

    it("explains a failed request with the way out, as an error", async () => {
        ceremonies.getAssertion.mockResolvedValue({
            ok: false,
            kind: "failed",
            message: "Der Passkey konnte nicht verwendet werden. Bitte versuche es noch einmal."
        });
        await openStep(["Passkey", "Totp"]);
        await click(button(KEY));
        expect(alertText()).toBe(
            "Der Passkey konnte nicht verwendet werden. Bitte versuche es noch einmal. Du kannst auch den Code aus deiner Authenticator-App eingeben oder den Link in einem anderen Browser öffnen."
        );
    });

    it("gives the focus back to the button while the browser waits after a fetch", async () => {
        client.passkey_second_factor_start
            .mockResolvedValueOnce(failure("network", 0))
            .mockResolvedValueOnce(ceremony(2));
        await openStep(["Passkey"]);
        button(KEY).focus();
        await act(() => button(KEY).click());
        dropFocus();
        await flush();
        expect(statusRegion()?.textContent).toBe(WAITING_FOR_PASSKEY);
        expect(document.activeElement).toBe(button(KEY));
    });

    it("gives the focus back after a fetch and a refusal of the server", async () => {
        client.passkey_second_factor_start
            .mockResolvedValueOnce(failure("network", 0))
            .mockResolvedValue(ceremony(2));
        ceremonies.getAssertion.mockResolvedValue({ ok: true, credential });
        let login: (value: Awaited<ReturnType<QaClient["verify_magic_link"]>>) => void = () => {};
        client.verify_magic_link.mockReturnValue(new Promise((resolve) => (login = resolve)));
        await openStep(["Passkey"]);
        button(KEY).focus();
        await click(button(KEY));
        expect(client.verify_magic_link).toHaveBeenCalledOnce();
        dropFocus();
        await act(() => login(failure("second_factor_rejected", 401)));
        await flush();
        expect(document.activeElement).toBe(button(KEY));
    });

    it("leaves the focus where the member moved it meanwhile", async () => {
        let answer: (result: Assertion) => void = () => {};
        ceremonies.getAssertion.mockReturnValue(new Promise((resolve) => (answer = resolve)));
        await openStep(["Passkey", "Totp"]);
        button(KEY).focus();
        await click(button(KEY));
        codeField()!.focus();
        await act(() => answer(cancelled));
        await flush();
        expect(document.activeElement).toBe(codeField());
    });

    it("stays silent when the page itself ended the request", async () => {
        ceremonies.getAssertion.mockResolvedValue({ ok: false, kind: "aborted", message: "" });
        await openStep(["Passkey"]);
        await click(button(KEY));
        expect(statusRegion()?.textContent).toBe("");
        expect(alertText()).toBeNull();
    });

    it("announces the wait, and after 15 s without an answer how to go on", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        await openStep(["Passkey", "Totp"]);
        await click(button(KEY));
        expect(statusRegion()?.textContent).toBe(WAITING_FOR_PASSKEY);
        // Usable meanwhile: the code, and another tap.
        expect(codeField()!.disabled).toBe(false);
        expect(button(KEY).disabled).toBe(false);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(PASSKEY_SILENT_MS - 1);
        });
        expect(statusRegion()?.textContent).toBe(WAITING_FOR_PASSKEY);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(1);
        });
        expect(statusRegion()?.textContent).toBe(noPasskeyDialogText(true));
        expect(PASSKEY_SILENT_MS).toBe(15_000);
    });

    it.each([true, false])("names a browser brand nowhere (with the app: %s)", (withCode) => {
        expect(noPasskeyDialogText(withCode)).toBe(
            withCode
                ? "Kein Fenster für den Passkey zu sehen? Manche Browser zeigen es nicht an. Du kannst auch den Code aus deiner Authenticator-App eingeben oder den Link in einem anderen Browser öffnen."
                : "Kein Fenster für den Passkey zu sehen? Manche Browser zeigen es nicht an. Du kannst den Link auch in einem anderen Browser öffnen oder dich an den Vorstand wenden."
        );
    });

    it.each([
        [["Passkey", "Totp"], true],
        [["Passkey"], false]
    ] as const)(
        "says in a browser without WebAuthn that it cannot use passkeys (%j)",
        async (factors, withCode) => {
            browser.passkeysSupported.mockReturnValue(false);
            await openStep([...factors]);
            expect(buttons(KEY)).toHaveLength(0);
            expect(root.querySelector(".LoginOr")).toBeNull();
            const explanation = root.querySelector<HTMLElement>("#passkeys-unsupported")!;
            expect(explanation.textContent).toBe(passkeysUnsupportedText(withCode));
            expect(passkeysUnsupportedText(withCode)).toMatch(
                /^Dieser Browser kann keine Passkeys verwenden\. Du kannst/
            );
            expect(client.passkey_second_factor_start).not.toHaveBeenCalled();
            if (withCode) {
                // The field takes the focus and reads the explanation with it.
                expect(document.activeElement).toBe(codeField());
                expect(codeField()!.getAttribute("aria-describedby")).toContain(
                    "passkeys-unsupported"
                );
            } else {
                expect(document.activeElement).toBe(explanation);
            }
        }
    );

    it("asks the browser again on a second tap; the first request's late answer is ignored", async () => {
        let first: (result: Assertion) => void = () => {};
        ceremonies.getAssertion
            .mockReturnValueOnce(new Promise((resolve) => (first = resolve)))
            .mockReturnValueOnce(new Promise(() => {}));
        await openStep(["Passkey"]);
        await click(button(KEY));
        await click(button(KEY));
        expect(ceremonies.getAssertion).toHaveBeenCalledTimes(2);
        await act(() => first({ ok: true, credential }));
        await flush();
        expect(client.verify_magic_link).not.toHaveBeenCalled();
    });

    it("leaving the page ends the waiting request once; mounting never does", async () => {
        await openStep(["Passkey"]);
        expect(ceremonies.cancel).not.toHaveBeenCalled();
        await click(button(KEY));
        expect(ceremonies.cancel).not.toHaveBeenCalled();
        await unmountAll();
        expect(ceremonies.cancel).toHaveBeenCalledOnce();
    });

    it("a dead link found by the ceremony's fetch offers only a new link", async () => {
        client.passkey_second_factor_start.mockResolvedValue(failure("link_expired", 410));
        await openStep(["Passkey"]);
        expect(alertText()).toBe(serverMessage("link_expired"));
        expect([...root.querySelectorAll("button")].map((b) => b.textContent?.trim())).toEqual([
            "Neuen Link anfordern"
        ]);
        expect(stored()).toBeNull();
    });
});

describe("the second step, code", () => {
    it("sends the code on Enter, without the spaces the app shows", async () => {
        await openStep(["Totp"]);
        await type("123 456");
        expect(codeField()!.value).toBe("123456");
        await submitCode();
        expect(client.verify_magic_link).toHaveBeenCalledExactlyOnceWith(TOKEN, { totp: "123456" });
        expect(router.route).toHaveBeenCalledWith("/dokumente", true);
    });

    it("offers a phone's number pad and a code it received", async () => {
        await openStep(["Totp"]);
        const field = codeField()!;
        expect(field.getAttribute("inputmode")).toBe("numeric");
        expect(field.getAttribute("autocomplete")).toBe("one-time-code");
        expect(field.type).toBe("text");
        // The hint is read with the field.
        expect(document.getElementById(field.getAttribute("aria-describedby")!)?.textContent).toBe(
            WRONG_TRIES_HINT
        );
        expect(WRONG_TRIES_HINT).toBe(
            `Nach ${AUTH_POLICY.second_factor_failures_per_link} falschen Versuchen brauchst du einen neuen Anmeldelink.`
        );
    });

    it("sends nothing that is not six digits", async () => {
        await openStep(["Totp"]);
        await type("12345");
        await submitCode();
        expect(client.verify_magic_link).not.toHaveBeenCalled();
        expect(alertText()).toBe(TOTP_CODE_MESSAGE);
    });

    it("ends a waiting passkey request first", async () => {
        await openStep(["Passkey", "Totp"]);
        await click(button(KEY));
        await type("123456");
        await submitCode();
        expect(ceremonies.cancel).toHaveBeenCalledOnce();
        expect(client.verify_magic_link).toHaveBeenCalledExactlyOnceWith(TOKEN, { totp: "123456" });
    });

    it("ignores a passkey answer that comes after the code was sent", async () => {
        let answer: (result: Assertion) => void = () => {};
        ceremonies.getAssertion.mockReturnValue(new Promise((resolve) => (answer = resolve)));
        let login: (value: Awaited<ReturnType<QaClient["verify_magic_link"]>>) => void = () => {};
        client.verify_magic_link.mockReturnValue(new Promise((resolve) => (login = resolve)));
        await openStep(["Passkey", "Totp"]);
        await click(button(KEY));
        await type("123456");
        await submitCode();
        await act(() => answer({ ok: true, credential }));
        await flush();
        await act(() => login(failure("second_factor_rejected", 401)));
        await flush();
        expect(client.verify_magic_link).toHaveBeenCalledOnce();
        expect(alertText()).toBe(serverMessage("second_factor_rejected"));
    });

    it("stays in the step after a wrong code, with the code and the focus kept", async () => {
        client.verify_magic_link.mockResolvedValue(failure("second_factor_rejected", 401));
        await openStep(["Passkey", "Totp"]);
        codeField()!.focus();
        await type("654321");
        await act(() => codeField()!.form!.requestSubmit());
        dropFocus();
        await flush();
        expect(alertText()).toBe(serverMessage("second_factor_rejected"));
        expect(codeField()!.value).toBe("654321");
        expect(codeField()!.disabled).toBe(false);
        expect(document.activeElement).toBe(codeField());
        // Still kept: the link works on.
        expect(JSON.parse(stored()!).token).toBe(TOKEN);
    });

    it("sends once while a login runs", async () => {
        client.verify_magic_link.mockReturnValue(new Promise(() => {}));
        await openStep(["Totp"]);
        await type("123456");
        await submitCode();
        expect(codeField()!.disabled).toBe(true);
        await submitCode();
        expect(client.verify_magic_link).toHaveBeenCalledOnce();
    });

    it("shows a failure another try can fix and tries nothing by itself", async () => {
        client.verify_magic_link.mockResolvedValue(failure("network", 0));
        await openStep(["Totp"]);
        await type("123456");
        await submitCode();
        expect(alertText()).toBe(serverMessage("network"));
        expect(codeField()).not.toBeNull();
        expect(client.verify_magic_link).toHaveBeenCalledOnce();
    });
});

describe("the second step ends with the link", () => {
    it.each(["link_void", "link_expired", "link_used"] as const)(
        "%s offers only a new link and forgets the link",
        async (code) => {
            client.verify_magic_link.mockResolvedValue(failure(code, 410));
            await openStep(["Totp"]);
            expect(stored()).not.toBeNull();
            await type("123456");
            await submitCode();
            expect(alertText()).toBe(serverMessage(code));
            expect(codeField()).toBeNull();
            const labels = [...root.querySelectorAll("button")].map((b) => b.textContent?.trim());
            expect(labels).toEqual(["Neuen Link anfordern"]);
            expect(document.activeElement).toBe(button("Neuen Link anfordern"));
            expect(stored()).toBeNull();
        }
    );

    it("a member without login email goes to the board", async () => {
        client.verify_magic_link.mockResolvedValue(failure("account_needs_board", 409));
        await openStep(["Totp"]);
        await type("123456");
        await submitCode();
        const labels = [...root.querySelectorAll("button")].map((b) => b.textContent?.trim());
        expect(labels).toEqual(["Vorstand kontaktieren", "Zur Startseite"]);
    });
});

describe("the link's token while the step is open", () => {
    it("is kept from the step on, not before", async () => {
        await openPage(["Totp"]);
        expect(stored()).toBeNull();
        await click(button(AS));
        const kept = JSON.parse(stored()!);
        expect(kept.token).toBe(TOKEN);
        expect(kept.expires_at).toBeGreaterThan(Date.now());
        expect(kept.expires_at).toBeLessThanOrEqual(
            Date.now() + AUTH_POLICY.magic_link_lifetime_ms
        );
    });

    it("brings the link back into the step when the phone reloads the page", async () => {
        await openStep(["Totp"]);
        await reload(stored());
        expect(client.inspect_magic_link).toHaveBeenCalledExactlyOnceWith(TOKEN);
        expect(text()).not.toContain("unvollständig");
        // Confirmed before the step opened: no second "Als … anmelden".
        expect(buttons(AS)).toHaveLength(0);
        expect(codeField()).not.toBeNull();
        expect(document.activeElement).toBe(codeField());
    });

    it("shows the confirmation for a kept link whose account has no factor any more", async () => {
        await openStep(["Totp"]);
        const kept = stored();
        client.inspect_magic_link.mockResolvedValue({
            ok: true,
            email: "a@example.org",
            account_exists: true,
            second_factors: []
        });
        await reload(kept);
        expect(buttons(AS)).toHaveLength(1);
    });

    it("asks for the confirmation of a link from the address, also one kept before", async () => {
        await openStep(["Totp"]);
        await unmountAll();
        // The same link opened from the mail again.
        await openPage(["Totp"]);
        expect(buttons(AS)).toHaveLength(1);
    });

    it.each(["link_expired", "link_used", "link_void", "account_needs_board"] as const)(
        "is forgotten when the inspect after a reload answers %s",
        async (code) => {
            await openStep(["Totp"]);
            const kept = stored();
            client.inspect_magic_link.mockResolvedValue(failure(code, 410));
            await reload(kept);
            expect(alertText()).toBe(serverMessage(code));
            expect(stored()).toBeNull();
        }
    );

    it("is forgotten when the page is left from the confirmation (Abbrechen, a new link)", async () => {
        await openStep(["Totp"]);
        const kept = stored();
        client.inspect_magic_link.mockResolvedValue({
            ok: true,
            email: "a@example.org",
            account_exists: true,
            second_factors: []
        });
        await reload(kept);
        await click(button("Abbrechen"));
        expect(router.route).toHaveBeenCalledWith("/");
        expect(stored()).not.toBeNull();
        await unmountAll();
        expect(stored()).toBeNull();
    });

    it("stays when the address brings back the same link", async () => {
        await openStep(["Totp"]);
        await act(() => {
            window.history.replaceState(null, "", `/login/verify#token=${TOKEN}`);
            window.dispatchEvent(new HashChangeEvent("hashchange"));
        });
        await flush();
        expect(JSON.parse(stored()!).token).toBe(TOKEN);
        expect(codeField()).not.toBeNull();
        expect(client.inspect_magic_link).toHaveBeenCalledOnce();
    });

    /** A reload of /login/verify: the page goes without unmounting and comes back without
     * the fragment, with what the step kept. */
    const reload = async (kept: string | null) => {
        await unmountAll();
        if (kept !== null) sessionStorage.setItem(STORED, kept);
        window.history.replaceState(null, "", "/login/verify");
        client.inspect_magic_link.mockClear();
        root = await mount(h(LoginVerify, { g: g(), onLogin }));
        await flush();
    };

    it("is forgotten when the step is left", async () => {
        await openStep(["Totp"]);
        await click(button("Abbrechen"));
        expect(router.route).toHaveBeenCalledWith("/");
        await unmountAll();
        expect(stored()).toBeNull();
    });

    it("is not needed: a storage that refuses leaves the step working", async () => {
        vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
            throw new DOMException("refused", "QuotaExceededError");
        });
        await openStep(["Totp"]);
        await type("123456");
        await submitCode();
        expect(client.verify_magic_link).toHaveBeenCalledExactlyOnceWith(TOKEN, { totp: "123456" });
        expect(router.route).toHaveBeenCalledWith("/dokumente", true);
    });
});
