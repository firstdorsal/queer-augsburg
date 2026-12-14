// @vitest-environment happy-dom
import { h } from "preact";
import { act } from "preact/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { QaClient, type AccountState } from "../api";
import type { PasskeyInfo } from "../apiTypes/PasskeyInfo";
import type { SecondFactorKind } from "../apiTypes/SecondFactorKind";
import {
    AUTH_POLICY,
    factorTarget,
    formatDay,
    loginPath,
    TOTP_CODE_MESSAGE,
    type FactorAction
} from "../auth";
import type { PasskeyCeremonies } from "../passkeys";
import { button, buttons, click, dropFocus, flush, mount, testG, unmountAll } from "../testDom";
import { currentSession } from "../testFixtures";
import { RELOGIN_BUTTON, RELOGIN_REASON } from "./LoginRelogin";
import LoginSecurity from "./LoginSecurity";
import {
    DELETE_THE_APP_ENTRY,
    firstFactorWarning,
    KEY_COPIED,
    KEY_NOT_COPIED,
    keyInGroups,
    LAST_FACTOR_REMOVED,
    OPEN_IN_APP,
    REMOVAL_ENDS_THIS_LOGIN,
    SETUP_EXPIRED,
    SETUP_INTRO,
    TOTP_INTRO
} from "./LoginTotp";

const router = vi.hoisted(() => ({ route: vi.fn() }));
vi.mock("preact-router", () => ({ route: router.route }));

const browser = vi.hoisted(() => ({ passkeysSupported: vi.fn(() => true) }));
vi.mock("../passkeys", async (importOriginal) => ({
    ...(await importOriginal<typeof import("../passkeys")>()),
    ...browser
}));
// The QR code library is React's (CommonJS, which the test's Preact alias does not reach); the
// stand-in shows what it would draw.
vi.mock("react-qr-code", async () => {
    const { h: element } = await import("preact");
    return {
        default: (props: { value: string; size: number }) =>
            element("svg", { "data-value": props.value, width: props.size })
    };
});
const ceremonies = { getAssertion: vi.fn(), create: vi.fn(), cancel: vi.fn() };

const SECRET = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
const URL_OF_SECRET = `otpauth://totp/Queer%20Augsburg:a%40example.org?secret=${SECRET}&issuer=Queer%20Augsburg`;
const SETUP = "Authenticator-App einrichten";
const MINUTE = 60_000;

const key: PasskeyInfo = { id: "pk-2_b", name: "Schlüssel", created_at: 2, last_used_at: 3 };
const phone: PasskeyInfo = { id: "pk-1_a", name: "iPhone", created_at: 1, last_used_at: null };

let client: QaClient;
let secondFactor: SecondFactorKind | null;
let recentLeft: number;
const onLoggedOut = vi.fn();
const onSessionLost = vi.fn<() => Promise<AccountState>>();
const onSessionLoaded = vi.fn();

let root: HTMLElement;
const text = () => (root.textContent ?? "").replace(/\s+/g, " ");
const alertText = () => root.querySelector('[role="alert"]')?.textContent ?? null;
const setupField = () => root.querySelector<HTMLInputElement>("#totp-setup-code");
const mountSection = async () => {
    const g = testG({
        qaClient: client,
        passkeyCeremonies: ceremonies as unknown as PasskeyCeremonies,
        loggedIn: true
    });
    root = await mount(h(LoginSecurity, { g, onLoggedOut, onSessionLost, onSessionLoaded }));
    await flush();
};
const failure = (code: string, status: number) => ({
    ok: false as const,
    code: code as never,
    status,
    message: `vom Server: ${code}`,
    retryAfter: null
});
const typeCode = async (value: string) => {
    const field = setupField()!;
    await act(() => {
        field.value = value;
        field.dispatchEvent(new Event("input", { bubbles: true }));
    });
};
const reloginRoute = (action: FactorAction, passkey: string | null = null) =>
    loginPath(factorTarget({ action, passkey }));

beforeEach(() => {
    vi.clearAllMocks();
    browser.passkeysSupported.mockReturnValue(true);
    window.history.replaceState(null, "", "/ich");
    client = new QaClient("https://api.example.org");
    secondFactor = "Passkey";
    recentLeft = AUTH_POLICY.recent_login_ms;
    vi.spyOn(client, "auth_session").mockImplementation(async () => ({
        ok: true,
        session: {
            user_id: "u1",
            email: "a@example.org",
            method: "MagicLink",
            second_factor: secondFactor,
            created_at: Date.now(),
            expires_at: Date.now() + AUTH_POLICY.session_idle_ms,
            recent_login_left_ms: recentLeft
        }
    }));
    vi.spyOn(client, "passkeys").mockResolvedValue({ ok: true, passkeys: [phone, key] });
    vi.spyOn(client, "totp").mockResolvedValue({ ok: true, confirmed_at: null });
    vi.spyOn(client, "sessions").mockResolvedValue({ ok: true, sessions: [currentSession()] });
    vi.spyOn(client, "totp_register_start").mockResolvedValue({
        ok: true,
        secret: SECRET,
        otpauth_url: URL_OF_SECRET
    });
    vi.spyOn(client, "totp_register_finish").mockResolvedValue({ ok: true, confirmed_at: 5 });
    vi.spyOn(client, "totp_delete").mockResolvedValue({ ok: true });
    vi.spyOn(client, "passkey_delete").mockResolvedValue({ ok: true });
    vi.spyOn(client, "logout").mockResolvedValue({ ok: true });
});

afterEach(async () => {
    await unmountAll();
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
});

/** The page's clipboard, as `navigator.clipboard` gives it; `restoreAllMocks` puts it back. */
const stubClipboard = (clipboard: { writeText: (text: string) => Promise<void> } | undefined) =>
    vi.spyOn(navigator, "clipboard", "get").mockReturnValue(clipboard as Clipboard);

/** The status region of the key's copy. */
const copyRegion = () => root.querySelector('.LoginTotp [role="status"]');

describe("setting up the Authenticator-App", () => {
    it("is offered with what it is, naming apps once", async () => {
        await mountSection();
        expect(text()).toContain(TOTP_INTRO);
        expect(TOTP_INTRO).toContain("z. B. Aegis, FreeOTP, Google Authenticator");
        expect(text().split("Aegis")).toHaveLength(2);
        expect(text()).not.toContain("TOTP");
        expect(buttons(SETUP)).toHaveLength(1);
    });

    it("shows the key as a QR code of the server's URL and as text of the URL's secret", async () => {
        await mountSection();
        await click(button(SETUP));
        expect(client.totp_register_start).toHaveBeenCalledOnce();
        const qr = root.querySelector<HTMLElement>(".QrCode")!;
        expect(qr.querySelector("svg")?.getAttribute("data-value")).toBe(URL_OF_SECRET);
        expect(qr.getAttribute("role")).toBe("img");
        expect(qr.getAttribute("aria-label")).toBe("QR-Code für die Authenticator-App");
        const shown = root.querySelector(".LoginTotpKey")!.textContent!;
        expect(shown).toBe("JBSW Y3DP EHPK 3PXP JBSW Y3DP EHPK 3PXP");
        const secretOfQr = new URL(
            qr.querySelector("svg")!.getAttribute("data-value")!
        ).searchParams.get("secret");
        expect(shown.replace(/ /g, "")).toBe(secretOfQr);
        // The setup's explanation takes the focus: the button that had it is gone.
        expect(document.activeElement).toBe(root.querySelector('[data-focus="totp-setup"]'));
    });

    it("hands the setup to an app on this device by its otpauth link", async () => {
        await mountSection();
        await click(button(SETUP));
        expect(text()).toContain(SETUP_INTRO);
        // Where no app takes the link (every desktop, some apps), the key is the way on.
        expect(SETUP_INTRO).toContain("Öffnet sich nichts, kopiere den Schlüssel");
        const links = [...root.querySelectorAll<HTMLAnchorElement>("a")].filter(
            (link) => link.textContent === OPEN_IN_APP
        );
        expect(links).toHaveLength(1);
        // The same URL as the QR code: issuer and account come with it, nothing to type.
        expect(links[0].getAttribute("href")).toBe(URL_OF_SECRET);
    });

    it("has one primary control, Bestätigen: the link does nothing where no app takes it", async () => {
        await mountSection();
        await click(button(SETUP));
        const primary = [
            ...root.querySelectorAll<HTMLElement>(".LoginTotp a, .LoginTotp button")
        ].filter((control) => control.classList.contains("bg-ui-btn-primary"));
        expect(primary.map((control) => control.textContent)).toEqual(["Bestätigen"]);
    });

    it("copies the key without its spaces and says so, again for a second copy", async () => {
        const writeText = vi.fn().mockResolvedValue(undefined);
        stubClipboard({ writeText });
        await mountSection();
        await click(button(SETUP));
        expect(copyRegion()?.textContent).toBe("");
        await click(button("Schlüssel kopieren"));
        await flush();
        expect(writeText).toHaveBeenCalledWith(SECRET);
        expect(copyRegion()?.textContent).toBe(KEY_COPIED);
        const first = copyRegion()?.firstElementChild;
        // The same result again is a new text in the region, so it is announced again.
        await click(button("Schlüssel kopieren"));
        await flush();
        expect(writeText).toHaveBeenCalledTimes(2);
        expect(copyRegion()?.textContent).toBe(KEY_COPIED);
        expect(copyRegion()?.firstElementChild).not.toBe(first);
        // The browser's own navigator is untouched.
        expect(navigator.userAgent).toBeTruthy();
    });

    it("says how to copy the key when the browser does not let the page", async () => {
        const writeText = vi.fn().mockRejectedValue(new DOMException("denied", "NotAllowedError"));
        stubClipboard({ writeText });
        await mountSection();
        await click(button(SETUP));
        await click(button("Schlüssel kopieren"));
        await flush();
        expect(copyRegion()?.textContent).toBe(KEY_NOT_COPIED);
        // The key stays on the page to mark.
        expect(root.querySelector(".LoginTotpKey")?.textContent).toBe(keyInGroups(SECRET));
    });

    it("says how to copy the key on a page without a clipboard (not https)", async () => {
        stubClipboard(undefined);
        await mountSection();
        await click(button(SETUP));
        await click(button("Schlüssel kopieren"));
        await flush();
        expect(copyRegion()?.textContent).toBe(KEY_NOT_COPIED);
    });

    it("groups any key in fours", () => {
        expect(keyInGroups("ABCDEFGHIJ")).toBe("ABCD EFGH IJ");
        expect(keyInGroups("")).toBe("");
    });

    it("says what a first second factor means only while the account has none", async () => {
        vi.mocked(client.passkeys).mockResolvedValue({ ok: true, passkeys: [] });
        secondFactor = null;
        await mountSection();
        await click(button(SETUP));
        expect(text()).toContain(firstFactorWarning("Totp"));
        expect(firstFactorWarning("Totp")).toBe(
            "Mit der Authenticator-App braucht ab jetzt jede Anmeldung einen zweiten Schritt. Hast du keinen Passkey und keine Authenticator-App mehr, kann nur der Vorstand den zweiten Schritt entfernen; Wiederherstellungscodes gibt es nicht. Richte deshalb am besten zwei ein, z. B. einen Passkey und die Authenticator-App."
        );
        // The focus lands on the setup's explanation, which reads the warning with it.
        const focused = document.activeElement as HTMLElement;
        expect(focused).toBe(root.querySelector('[data-focus="totp-setup"]'));
        expect(
            document.getElementById(focused.getAttribute("aria-describedby")!)?.textContent
        ).toBe(firstFactorWarning("Totp"));
        // Also before a first passkey, worded for it, and read with its focused field.
        await click(button("Passkey hinzufügen"));
        expect(text()).toContain(firstFactorWarning("Passkey"));
        expect(firstFactorWarning("Passkey")).toMatch(/^Mit diesem Passkey braucht ab jetzt/);
        const name = root.querySelector<HTMLInputElement>("#new-passkey-name")!;
        expect(document.activeElement).toBe(name);
        expect(document.getElementById(name.getAttribute("aria-describedby")!)?.textContent).toBe(
            firstFactorWarning("Passkey")
        );
        await unmountAll();
        vi.mocked(client.passkeys).mockResolvedValue({ ok: true, passkeys: [key] });
        await mountSection();
        await click(button(SETUP));
        expect(text()).not.toContain(firstFactorWarning("Totp"));
        expect(document.activeElement?.hasAttribute("aria-describedby")).toBe(false);
    });

    it("stays open while a passkey is added or renamed above it", async () => {
        await mountSection();
        await click(button(SETUP));
        await typeCode("01");
        await click(button("Passkey hinzufügen"));
        await click(button("Abbrechen", { index: 0 }));
        await click(button("Umbenennen", { index: 0 }));
        expect(root.querySelector(".QrCode")).not.toBeNull();
        expect(setupField()!.value).toBe("01");
    });

    it("confirms it with a code of six digits, checked before anything is sent", async () => {
        await mountSection();
        await click(button(SETUP));
        await typeCode("12 345");
        expect(setupField()!.value).toBe("12345");
        await click(button("Bestätigen"));
        expect(client.totp_register_finish).not.toHaveBeenCalled();
        expect(alertText()).toBe(TOTP_CODE_MESSAGE);
        await typeCode("012345");
        await click(button("Bestätigen"));
        expect(client.totp_register_finish).toHaveBeenCalledExactlyOnceWith("012345");
        expect(text()).toContain(`Eingerichtet am ${formatDay(5)}.`);
        expect(root.querySelector(".QrCode")).toBeNull();
        expect(document.activeElement).toBe(root.querySelector('[data-focus="totp"]'));
        // Said, not only shown by the focus: in the region that was on the page before.
        expect(root.querySelector('.LoginSecurity > [role="status"]')?.textContent).toBe(
            "Authenticator-App eingerichtet."
        );
    });

    it("shows an app set up meanwhile elsewhere when the setup is refused for it", async () => {
        vi.mocked(client.totp_register_start).mockResolvedValue(failure("totp_exists", 409));
        vi.mocked(client.totp)
            .mockResolvedValueOnce({ ok: true, confirmed_at: null })
            .mockResolvedValueOnce({ ok: true, confirmed_at: 7 });
        await mountSection();
        await click(button(SETUP));
        expect(alertText()).toBe("vom Server: totp_exists");
        expect(text()).toContain(`Eingerichtet am ${formatDay(7)}.`);
        expect(buttons(SETUP)).toHaveLength(0);
        // Not this session's doing: removing it would not end this login.
        await click(button("Entfernen"));
        expect(text()).not.toContain(REMOVAL_ENDS_THIS_LOGIN);
    });

    it("keeps the setup, the code and the focus after a wrong code, which logs nobody out", async () => {
        vi.mocked(client.totp_register_finish).mockResolvedValue(
            failure("second_factor_rejected", 401)
        );
        await mountSection();
        await click(button(SETUP));
        await typeCode("654321");
        setupField()!.focus();
        await act(() => setupField()!.form!.requestSubmit());
        dropFocus();
        await flush();
        expect(alertText()).toBe("vom Server: second_factor_rejected");
        expect(setupField()!.value).toBe("654321");
        expect(root.querySelector(".QrCode")).not.toBeNull();
        expect(document.activeElement).toBe(setupField());
        expect(onSessionLost).not.toHaveBeenCalled();
        expect(router.route).not.toHaveBeenCalled();
    });

    it("starts again after the server forgot the setup", async () => {
        vi.mocked(client.totp_register_finish).mockResolvedValue(failure("ceremony_invalid", 400));
        await mountSection();
        await click(button(SETUP));
        await typeCode("654321");
        await click(button("Bestätigen"));
        expect(root.querySelector(".QrCode")).toBeNull();
        expect(alertText()).toBe(SETUP_EXPIRED);
        expect(document.activeElement).toBe(button(SETUP));
    });

    it("Abbrechen closes the setup and gives the focus back", async () => {
        await mountSection();
        await click(button(SETUP));
        await click(button("Abbrechen"));
        expect(root.querySelector(".QrCode")).toBeNull();
        expect(document.activeElement).toBe(button(SETUP));
    });

    it("this session proved it from then on (the server set it): removing it ends this login", async () => {
        secondFactor = null;
        vi.mocked(client.passkeys).mockResolvedValue({ ok: true, passkeys: [] });
        await mountSection();
        await click(button(SETUP));
        await typeCode("012345");
        await click(button("Bestätigen"));
        await click(button("Entfernen"));
        expect(text()).toContain(REMOVAL_ENDS_THIS_LOGIN);
    });

    it("loads the logins' list again once the app is confirmed", async () => {
        await mountSection();
        expect(client.sessions).toHaveBeenCalledOnce();
        await click(button(SETUP));
        await typeCode("012345");
        await click(button("Bestätigen"));
        expect(client.totp_register_finish).toHaveBeenCalledOnce();
        expect(client.sessions).toHaveBeenCalledTimes(2);
    });
});

describe("removing the Authenticator-App", () => {
    beforeEach(() => {
        vi.mocked(client.totp).mockResolvedValue({ ok: true, confirmed_at: 5 });
    });

    it("asks first, with the focus on Abbrechen and back", async () => {
        await mountSection();
        expect(text()).toContain(`Eingerichtet am ${formatDay(5)}.`);
        const remove = button("Entfernen");
        remove.focus();
        await click(remove);
        expect(text()).toContain(
            "Authenticator-App wirklich entfernen? Danach fragt die Anmeldung nicht mehr nach ihren Codes."
        );
        expect(document.activeElement).toBe(button("Abbrechen"));
        const question = document.getElementById(
            button("Abbrechen").getAttribute("aria-describedby")!
        );
        expect(question?.textContent).toContain("wirklich entfernen?");
        await click(button("Abbrechen"));
        expect(document.activeElement).toBe(button("Entfernen"));
    });

    it("says that it ends this login when this session proved it, and goes to the login", async () => {
        secondFactor = "Totp";
        await mountSection();
        await click(button("Entfernen"));
        expect(text()).toContain(REMOVAL_ENDS_THIS_LOGIN);
        vi.mocked(client.auth_session).mockResolvedValue(failure("no_session", 401));
        await click(button("Entfernen"));
        expect(client.totp_delete).toHaveBeenCalledOnce();
        expect(router.route).toHaveBeenCalledExactlyOnceWith("/login");
        expect(onLoggedOut).toHaveBeenCalledOnce();
    });

    it("goes to the login with its way back before the logins' list notices the ended session", async () => {
        secondFactor = "Totp";
        await mountSection();
        await click(button("Entfernen"));
        // Once the session has ended, every request of the page answers so.
        vi.mocked(client.sessions).mockResolvedValue(failure("no_session", 401));
        vi.mocked(client.auth_session).mockResolvedValue(failure("no_session", 401));
        await click(button("Entfernen"));
        expect(onSessionLost).not.toHaveBeenCalled();
        expect(router.route).toHaveBeenCalledExactlyOnceWith("/login");
        expect(onLoggedOut).toHaveBeenCalledOnce();
    });

    it("stays busy, with the app shown, while it asks whether this login ended", async () => {
        secondFactor = "Totp";
        await mountSection();
        await click(button("Entfernen"));
        let answer: (session: Awaited<ReturnType<QaClient["auth_session"]>>) => void = () => {};
        vi.mocked(client.auth_session).mockReturnValue(
            new Promise((resolve) => {
                answer = resolve;
            })
        );
        await click(button("Entfernen"));
        expect(client.totp_delete).toHaveBeenCalledOnce();
        // Nothing offers to remove the app again, and the rest of the page waits.
        expect(
            buttons("Entfernen").every(
                (remove) => remove.getAttribute("aria-busy") === "true" || remove.disabled
            )
        ).toBe(true);
        expect(buttons(SETUP)).toHaveLength(0);
        expect(button("Löschen", { index: 0 }).disabled).toBe(true);
        expect(button("Abmelden").disabled).toBe(true);
        // This login proved a passkey after all (set meanwhile): it stays.
        await act(() =>
            answer({
                ok: true,
                session: {
                    user_id: "u1",
                    email: "a@example.org",
                    method: "MagicLink",
                    second_factor: "Passkey",
                    created_at: Date.now(),
                    expires_at: Date.now() + AUTH_POLICY.session_idle_ms,
                    recent_login_left_ms: recentLeft
                }
            })
        );
        await flush();
        expect(buttons("Entfernen")).toHaveLength(0);
        expect(buttons(SETUP)).toHaveLength(1);
        expect(button("Löschen", { index: 0 }).disabled).toBe(false);
        expect(router.route).not.toHaveBeenCalled();
    });

    it("leaves the page busy for a passkey's deletion that runs meanwhile", async () => {
        let deleted: (result: { ok: true }) => void = () => {};
        vi.mocked(client.passkey_delete).mockReturnValue(
            new Promise((resolve) => {
                deleted = resolve;
            })
        );
        await mountSection();
        await click(button("Löschen", { index: 0 }));
        await click(button("Löschen", { index: 0 }));
        expect(button("Löschen", { index: 0 }).getAttribute("aria-busy")).toBe("true");
        await click(button("Entfernen"));
        await click(button("Entfernen"));
        expect(client.totp_delete).toHaveBeenCalledOnce();
        expect(buttons(SETUP)).toHaveLength(1);
        // The deletion still runs: its button and the page wait.
        expect(button("Löschen", { index: 0 }).getAttribute("aria-busy")).toBe("true");
        expect(button("Abmelden").disabled).toBe(true);
        await act(() => deleted({ ok: true }));
        await flush();
        expect(client.passkey_delete).toHaveBeenCalledOnce();
        expect(button("Abmelden").disabled).toBe(false);
    });

    it("gives a failed passkey deletion its focus back, also after the app went meanwhile", async () => {
        let deleted: (result: ReturnType<typeof failure>) => void = () => {};
        vi.mocked(client.passkey_delete).mockReturnValue(
            new Promise((resolve) => {
                deleted = resolve;
            })
        );
        await mountSection();
        await click(button("Löschen", { index: 0 }));
        const confirm = button("Löschen", { index: 0 });
        confirm.focus();
        await click(confirm);
        const remove = button("Entfernen");
        remove.focus();
        await click(remove);
        await click(button("Entfernen"));
        expect(buttons(SETUP)).toHaveLength(1);
        dropFocus();
        await act(() => deleted(failure("internal", 500)));
        await flush();
        expect(alertText()).toContain("vom Server");
        expect(document.activeElement).toBe(button("Löschen", { index: 0 }));
    });

    it("loads the logins' list again once the app is gone", async () => {
        await mountSection();
        expect(client.sessions).toHaveBeenCalledOnce();
        await click(button("Entfernen"));
        await click(button("Entfernen"));
        expect(client.sessions).toHaveBeenCalledTimes(2);
    });

    it("stays when this session proved a passkey", async () => {
        await mountSection();
        await click(button("Entfernen"));
        expect(text()).not.toContain(REMOVAL_ENDS_THIS_LOGIN);
        expect(text()).toContain(DELETE_THE_APP_ENTRY);
        // The passkeys stay: the link alone does not log in afterwards.
        expect(text()).not.toContain(LAST_FACTOR_REMOVED);
        await click(button("Entfernen"));
        expect(client.auth_session).toHaveBeenCalledOnce();
        expect(router.route).not.toHaveBeenCalled();
        expect(buttons(SETUP)).toHaveLength(1);
        expect(document.activeElement).toBe(root.querySelector('[data-focus="totp"]'));
        expect(root.querySelector('.LoginSecurity > [role="status"]')?.textContent).toBe(
            "Authenticator-App entfernt."
        );
    });

    it("says that the link alone logs in afterwards when it is the last second factor", async () => {
        vi.mocked(client.passkeys).mockResolvedValue({ ok: true, passkeys: [] });
        secondFactor = "Totp";
        await mountSection();
        await click(button("Entfernen"));
        expect(text()).toContain(
            `Authenticator-App wirklich entfernen? Danach fragt die Anmeldung nicht mehr nach ihren Codes. ${LAST_FACTOR_REMOVED} ${DELETE_THE_APP_ENTRY}`
        );
        expect(DELETE_THE_APP_ENTRY).toBe("Lösche auch den Eintrag in der App.");
        expect(LAST_FACTOR_REMOVED).toBe(
            "Dann meldest du dich allein mit dem Link aus der E-Mail an."
        );
    });

    it("shows none when it was removed meanwhile", async () => {
        vi.mocked(client.totp_delete).mockResolvedValue(failure("not_found", 404));
        await mountSection();
        await click(button("Entfernen"));
        await click(button("Entfernen"));
        expect(alertText()).toBe("vom Server: not_found");
        expect(buttons(SETUP)).toHaveLength(1);
    });
});

describe("a new login for a change (server: reauth_required)", () => {
    it.each(["passkey-add", "passkey-delete", "totp-add", "totp-delete"] as const)(
        "states the server's limit for %s",
        (action) => {
            expect(RELOGIN_REASON[action]).toContain(
                `in den letzten ${AUTH_POLICY.recent_login_ms / MINUTE} Minuten`
            );
        }
    );

    it("offers the setup only after a new login when the login is older", async () => {
        recentLeft = 0;
        await mountSection();
        expect(buttons(SETUP)).toHaveLength(0);
        const relogin = button(RELOGIN_BUTTON["totp-add"]);
        expect(
            document.getElementById(relogin.getAttribute("aria-describedby")!)?.textContent
        ).toBe(RELOGIN_REASON["totp-add"]);
        await click(relogin);
        expect(client.logout).toHaveBeenCalledOnce();
        expect(router.route).toHaveBeenCalledExactlyOnceWith(reloginRoute("totp-add"));
    });

    it("hands the focus from the setup button to its new login when the login gets too old", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        recentLeft = MINUTE;
        await mountSection();
        button(SETUP).focus();
        await act(async () => {
            await vi.advanceTimersByTimeAsync(MINUTE);
        });
        await flush();
        expect(document.activeElement).toBe(button(RELOGIN_BUTTON["totp-add"]));
    });

    it("keeps an open setup when the login gets too old: the server takes its code until the setup's own 15 minutes end", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        recentLeft = MINUTE;
        await mountSection();
        await click(button(SETUP));
        await act(async () => {
            await vi.advanceTimersByTimeAsync(MINUTE);
        });
        await flush();
        expect(root.querySelector(".QrCode")).not.toBeNull();
        await typeCode("012345");
        await click(button("Bestätigen"));
        expect(client.totp_register_finish).toHaveBeenCalledExactlyOnceWith("012345");
        expect(text()).toContain(`Eingerichtet am ${formatDay(5)}.`);
    });

    it.each([
        ["totp-add", () => vi.mocked(client.totp_register_start), SETUP, null],
        ["totp-delete", () => vi.mocked(client.totp_delete), "Entfernen", null],
        ["passkey-delete", () => vi.mocked(client.passkey_delete), "Löschen", "pk-2_b"]
    ] as const)(
        "turns a refused %s into its new login, which comes back to it",
        async (action, refusing, label, passkey) => {
            vi.mocked(client.totp).mockResolvedValue({
                ok: true,
                confirmed_at: action === "totp-delete" ? 5 : null
            });
            refusing().mockResolvedValue(failure("reauth_required", 403));
            await mountSection();
            // The second passkey's "Löschen" (index 1), then its confirmation (index 1 again).
            const index = action === "passkey-delete" ? 1 : 0;
            await click(button(label, { index }));
            if (action !== "totp-add") await click(button(label, { index }));
            const relogin = button(RELOGIN_BUTTON[action]);
            expect(document.activeElement).toBe(relogin);
            expect(
                document.getElementById(relogin.getAttribute("aria-describedby")!)?.textContent
            ).toBe(RELOGIN_REASON[action]);
            expect(alertText()).toBeNull();
            await click(relogin);
            expect(router.route).toHaveBeenCalledExactlyOnceWith(reloginRoute(action, passkey));
        }
    );

    it("offers a refused deletion's new login at that passkey only", async () => {
        vi.mocked(client.passkey_delete).mockResolvedValue(failure("reauth_required", 403));
        await mountSection();
        await click(button("Löschen", { index: 1 }));
        await click(button("Löschen", { index: 1 }));
        const item = button(RELOGIN_BUTTON["passkey-delete"]).closest("li");
        expect(item?.textContent).toContain("Schlüssel");
        // The other passkey keeps its buttons.
        expect(buttons("Umbenennen")).toHaveLength(1);
        expect(buttons("Löschen")).toHaveLength(1);
    });

    it("closes every open form for it", async () => {
        vi.spyOn(client, "passkey_register_start").mockResolvedValue(
            failure("reauth_required", 403)
        );
        await mountSection();
        await click(button(SETUP));
        await click(button("Passkey hinzufügen"));
        expect(root.querySelector(".QrCode")).not.toBeNull();
        expect(root.querySelector("#new-passkey-name")).not.toBeNull();
        await click(button("Weiter"));
        expect(root.querySelector(".QrCode")).toBeNull();
        expect(root.querySelector("#new-passkey-name")).toBeNull();
        expect(document.activeElement).toBe(button(RELOGIN_BUTTON["passkey-add"]));
    });

    it("closes the Authenticator-App's setup for a refused deletion of a passkey", async () => {
        vi.mocked(client.passkey_delete).mockResolvedValue(failure("reauth_required", 403));
        await mountSection();
        await click(button(SETUP));
        await click(button("Löschen", { index: 0 }));
        await click(button("Löschen", { index: 0 }));
        expect(client.passkey_delete).toHaveBeenCalledExactlyOnceWith("pk-1_a");
        expect(root.querySelector(".QrCode")).toBeNull();
        expect(document.activeElement).toBe(button(RELOGIN_BUTTON["passkey-delete"]));
    });

    it.each([
        ["totp-add", null],
        ["totp-delete", null],
        ["passkey-delete", "pk-2_b"],
        ["passkey-add", null]
    ] as const)("goes on with %s after the new login, once", async (action, passkey) => {
        vi.mocked(client.totp).mockResolvedValue({
            ok: true,
            confirmed_at: action === "totp-delete" ? 5 : null
        });
        window.history.replaceState(null, "", factorTarget({ action, passkey }));
        await mountSection();
        expect(window.location.pathname + window.location.search).toBe("/ich");
        if (action === "totp-add") {
            expect(client.totp_register_start).toHaveBeenCalledOnce();
            expect(root.querySelector(".QrCode")).not.toBeNull();
        } else if (action === "totp-delete") {
            expect(text()).toContain("Authenticator-App wirklich entfernen?");
            expect(document.activeElement).toBe(button("Abbrechen"));
        } else if (action === "passkey-delete") {
            expect(text()).toContain("Passkey „Schlüssel“ wirklich löschen?");
            expect(document.activeElement).toBe(button("Abbrechen"));
        } else {
            expect(document.activeElement).toBe(root.querySelector("#new-passkey-name"));
        }
    });
});

describe("a server of another version", () => {
    it.each([
        // The server of the way back answers a route of the login it does not know so.
        [
            "400 invalid_request",
            () =>
                new Response(
                    JSON.stringify({
                        code: "invalid_request",
                        message:
                            "Die Anfrage passt nicht zu dieser Version der Seite. Bitte lade die Seite neu und versuche es noch einmal."
                    }),
                    { status: 400, headers: { "Content-Type": "application/json" } }
                )
        ],
        ["a plain 404", () => new Response("Not found", { status: 404 })]
    ])(
        "without the Authenticator-App's route (%s): no section for it, the rest works",
        async (_name, answer) => {
            vi.mocked(client.totp).mockRestore();
            vi.stubGlobal(
                "fetch",
                vi.fn(async (input: RequestInfo | URL) => {
                    if (!String(input).endsWith("/api/auth/totp/"))
                        throw new Error(`fetch ${input}`);
                    return answer();
                })
            );
            vi.stubGlobal("navigator", { ...navigator, serviceWorker: undefined });
            try {
                await mountSection();
                expect(alertText()).toBeNull();
                expect(root.querySelector(".LoginTotp")).toBeNull();
                expect(buttons(SETUP)).toHaveLength(0);
                expect(buttons("Umbenennen")).toHaveLength(2);
                expect(buttons("Überall abmelden")).toHaveLength(1);
            } finally {
                vi.unstubAllGlobals();
            }
        }
    );

    it("whose session names no second factor: none, so nothing says this login ends", async () => {
        vi.mocked(client.auth_session).mockResolvedValue({
            ok: true,
            session: {
                user_id: "u1",
                email: "a@example.org",
                method: "MagicLink",
                created_at: Date.now(),
                expires_at: Date.now() + AUTH_POLICY.session_idle_ms,
                recent_login_left_ms: recentLeft
            } as never
        });
        vi.mocked(client.totp).mockResolvedValue({ ok: true, confirmed_at: 5 });
        await mountSection();
        await click(button("Entfernen"));
        expect(text()).not.toContain(REMOVAL_ENDS_THIS_LOGIN);
        await click(button("Abbrechen"));
        await click(button("Löschen", { index: 0 }));
        expect(text()).not.toContain("wirst du dabei abgemeldet");
    });

    it.each([
        ["second_factor_required", () => vi.mocked(client.passkey_delete), "Löschen"],
        ["second_factor_rejected", () => vi.mocked(client.passkey_delete), "Löschen"],
        ["second_factor_required", () => vi.mocked(client.totp_delete), "Entfernen"],
        ["second_factor_rejected", () => vi.mocked(client.totp_delete), "Entfernen"]
    ] as const)("a 401 %s is a refusal, not a lost session", async (code, refusing, label) => {
        vi.mocked(client.totp).mockResolvedValue({ ok: true, confirmed_at: 5 });
        refusing().mockResolvedValue(failure(code, 401));
        await mountSection();
        await click(button(label, { index: 0 }));
        await click(button(label, { index: 0 }));
        expect(alertText()).toBe(`vom Server: ${code}`);
        expect(onSessionLost).not.toHaveBeenCalled();
        expect(onLoggedOut).not.toHaveBeenCalled();
        expect(router.route).not.toHaveBeenCalled();
    });

    it("a 401 no_session is a lost session", async () => {
        vi.mocked(client.totp).mockResolvedValue({ ok: true, confirmed_at: 5 });
        vi.mocked(client.totp_delete).mockResolvedValue(failure("no_session", 401));
        await mountSection();
        await click(button("Entfernen"));
        await click(button("Entfernen"));
        expect(onSessionLost).toHaveBeenCalledOnce();
    });
});
