// @vitest-environment happy-dom
import { h } from "preact";
import { act } from "preact/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MEETINGS_CACHE_OWNER, meetingsCacheKey, QaClient, type AccountState } from "../api";
import type { PasskeyInfo } from "../apiTypes/PasskeyInfo";
import type { SecondFactorKind } from "../apiTypes/SecondFactorKind";
import { AUTH_POLICY, INVALID_NAME_MESSAGE, RETRY_FAILED } from "../auth";
import { PASSKEY_NOT_CREATED, type PasskeyCeremonies } from "../passkeys";
import { button, buttons, click, dropFocus, flush, mount, testG, unmountAll } from "../testDom";
import { creationOptions, currentSession } from "../testFixtures";
import { RELOGIN_BUTTON, RELOGIN_REASON } from "./LoginRelogin";
import { PASSKEY_SILENT_MS } from "./LoginSecondFactor";
import LoginSecurity, {
    DELETE_ENDS_THIS_LOGIN,
    noPasskeyDialogOnAddText,
    PASSKEYS_INTRO,
    passkeyAddFailedText
} from "./LoginSecurity";
import { LAST_FACTOR_REMOVED } from "./LoginTotp";

const router = vi.hoisted(() => ({ route: vi.fn() }));
vi.mock("preact-router", () => ({ route: router.route }));

const browser = vi.hoisted(() => ({ passkeysSupported: vi.fn(() => true) }));
vi.mock("../passkeys", async (importOriginal) => ({
    ...(await importOriginal<typeof import("../passkeys")>()),
    ...browser
}));
/** The browser's passkey requests, as LoginSecurity gets them through `G`. */
const ceremonies = { getAssertion: vi.fn(), create: vi.fn(), cancel: vi.fn() };

const ACTIVE = meetingsCacheKey("Active");
const PLANNED = meetingsCacheKey("Planned");
const OWNER = MEETINGS_CACHE_OWNER;

const iphone: PasskeyInfo = { id: "pk-1_a", name: "iPhone", created_at: 1, last_used_at: null };
const key: PasskeyInfo = { id: "pk-2_b", name: "Schlüssel", created_at: 2, last_used_at: 3 };

/** A real client (its meetings cache is what the logout must clear) with stubbed requests. */
let client: QaClient;
/** What the server says is left of the recent login (`recent_login_left_ms`); a fresh login
 * unless a test says so. */
let recentLeft: number;
/** The second factor the session proved. */
let secondFactor: SecondFactorKind | null;
const MINUTE = 60_000;
const onLoggedOut = vi.fn();
const onSessionLost = vi.fn<() => Promise<AccountState>>();
const onSessionLoaded = vi.fn<(loginEmail: string | null) => void>();

let root: HTMLElement;
const mountSection = async () => {
    const g = testG({
        qaClient: client,
        passkeyCeremonies: ceremonies as unknown as PasskeyCeremonies,
        loggedIn: true
    });
    root = await mount(h(LoginSecurity, { g, onLoggedOut, onSessionLost, onSessionLoaded }));
    await flush();
};

beforeEach(() => {
    vi.clearAllMocks();
    Object.values(ceremonies).forEach((ceremony) => ceremony.mockReset());
    localStorage.clear();
    window.history.replaceState(null, "", "/ich");
    browser.passkeysSupported.mockReturnValue(true);
    client = new QaClient("https://api.example.org");
    recentLeft = AUTH_POLICY.recent_login_ms;
    secondFactor = null;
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
    vi.spyOn(client, "passkeys").mockResolvedValue({ ok: true, passkeys: [iphone, key] });
    vi.spyOn(client, "totp").mockResolvedValue({ ok: true, confirmed_at: null });
    vi.spyOn(client, "sessions").mockResolvedValue({ ok: true, sessions: [currentSession()] });
    vi.spyOn(client, "logout").mockResolvedValue({ ok: true });
    vi.spyOn(client, "logout_all").mockResolvedValue({ ok: true });
    vi.spyOn(client, "passkey_delete").mockResolvedValue({ ok: true });
    vi.spyOn(client, "passkey_register_start").mockResolvedValue({
        ok: true,
        ceremony_id: "r1",
        options: creationOptions()
    });
});

afterEach(async () => {
    await unmountAll();
    vi.useRealTimers();
    vi.restoreAllMocks();
});

const failure = (code: string, status: number) => ({
    ok: false as const,
    code: code as never,
    status,
    message: "vom Server",
    retryAfter: null
});

describe("logging out", () => {
    beforeEach(() => {
        // What a member who may edit meetings had on this device.
        client.settleMeetingsCache("u1");
        localStorage.setItem(ACTIVE, '{"meetings":[],"total_count":0,"last_updated":1}');
        localStorage.setItem(PLANNED, '{"meetings":[],"total_count":0,"last_updated":1}');
    });

    it("Abmelden clears the meetings cache before any page shows it again", async () => {
        router.route.mockImplementation(() => {
            expect(localStorage.getItem(ACTIVE)).toBeNull();
        });
        await mountSection();
        await click(button("Abmelden"));
        expect(client.logout).toHaveBeenCalledOnce();
        expect(localStorage.getItem(ACTIVE)).toBeNull();
        expect(localStorage.getItem(PLANNED)).toBeNull();
        expect(localStorage.getItem(OWNER)).toBe("");
        expect(router.route).toHaveBeenCalledWith("/");
        expect(onLoggedOut).toHaveBeenCalledOnce();
    });

    it("Überall abmelden too, after its confirmation", async () => {
        await mountSection();
        await click(button("Überall abmelden"));
        await click(button("Überall abmelden"));
        expect(client.logout_all).toHaveBeenCalledOnce();
        expect(localStorage.getItem(ACTIVE)).toBeNull();
        expect(localStorage.getItem(PLANNED)).toBeNull();
        expect(onLoggedOut).toHaveBeenCalledOnce();
    });

    it("keeps the cache when the logout failed", async () => {
        vi.mocked(client.logout).mockResolvedValue({
            ok: false,
            code: "network",
            status: 0,
            message: "Keine Verbindung",
            retryAfter: null
        });
        await mountSection();
        await click(button("Abmelden"));
        expect(localStorage.getItem(ACTIVE)).not.toBeNull();
        expect(onLoggedOut).not.toHaveBeenCalled();
    });
});

describe("loading", () => {
    it("hands the login email on once, for the contact address on the same page", async () => {
        await mountSection();
        expect(client.auth_session).toHaveBeenCalledOnce();
        expect(onSessionLoaded).toHaveBeenCalledExactlyOnceWith("a@example.org");
    });

    it("hands nothing on when the load failed", async () => {
        vi.mocked(client.passkeys).mockResolvedValue(failure("internal", 500));
        await mountSection();
        expect(onSessionLoaded).not.toHaveBeenCalled();
    });
});

describe("focus", () => {
    it("moves into the delete confirmation and back out of it", async () => {
        await mountSection();
        const remove = button("Löschen", { index: 1 });
        remove.focus();
        await click(remove);
        expect(root.textContent).toContain("Passkey „Schlüssel“ wirklich löschen?");
        expect(document.activeElement).toBe(button("Abbrechen"));

        await click(button("Abbrechen"));
        expect(document.activeElement).toBe(button("Löschen", { index: 1 }));
    });

    it("lands on the list heading after a deletion", async () => {
        await mountSection();
        await click(button("Löschen", { index: 0 }));
        await click(button("Löschen", { index: 0 }));
        expect(client.passkey_delete).toHaveBeenCalledWith("pk-1_a");
        expect(buttons("Umbenennen")).toHaveLength(1);
        expect(document.activeElement?.textContent).toBe("Passkeys");
    });

    it("moves into the logout-everywhere confirmation and back", async () => {
        await mountSection();
        await click(button("Überall abmelden"));
        expect(document.activeElement).toBe(button("Abbrechen"));
        await click(button("Abbrechen"));
        expect(document.activeElement).toBe(button("Überall abmelden"));
    });
});

describe("adding a passkey", () => {
    it("says that nothing happened when the dialog ends without a passkey", async () => {
        ceremonies.create.mockResolvedValue({ ok: false, kind: "cancelled", message: "" });
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        const notice = root.querySelector('[role="status"]');
        expect(notice?.textContent).toBe(PASSKEY_NOT_CREATED);
        expect(root.querySelector('[role="alert"]')).toBeNull();
        expect(button("Weiter").disabled).toBe(false);
    });

    it("stays silent when the page itself ended the dialog", async () => {
        ceremonies.create.mockResolvedValue({ ok: false, kind: "aborted", message: "" });
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        expect(root.textContent).not.toContain(PASSKEY_NOT_CREATED);
        expect(root.querySelector('[role="alert"]')).toBeNull();
    });

    it("names the way out when the browser shows no dialog, and Abbrechen ends the request", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        let answer: (value: unknown) => void = () => {};
        // Brave on Android: the request for a new passkey is never answered.
        ceremonies.create.mockReturnValue(new Promise((resolve) => (answer = resolve)));
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        const region = root.querySelector('[role="status"]');
        expect(button("Abbrechen").disabled).toBe(false);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(PASSKEY_SILENT_MS - 1);
        });
        expect(region?.textContent).toBe("");
        await act(async () => {
            await vi.advanceTimersByTimeAsync(1);
        });
        // The account has no Authenticator-App yet: it is the other way on.
        expect(region?.textContent).toBe(noPasskeyDialogOnAddText(true));
        await click(button("Abbrechen"));
        expect(ceremonies.cancel).toHaveBeenCalledOnce();
        // The form closes at once, whether or not the browser ends its request.
        expect(root.querySelector("#new-passkey-name")).toBeNull();
        expect(region?.textContent).toBe("");
        expect(document.activeElement).toBe(button("Passkey hinzufügen"));
        // A late answer of the ended request changes nothing.
        await act(() => answer({ ok: false, kind: "aborted", message: "" }));
        await flush();
        expect(root.querySelector("#new-passkey-name")).toBeNull();
        expect(region?.textContent).toBe("");
        expect(button("Passkey hinzufügen").disabled).toBe(false);
    });

    it("offers only another browser when the account has the Authenticator-App already", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        vi.mocked(client.totp).mockResolvedValue({ ok: true, confirmed_at: 5 });
        ceremonies.create.mockReturnValue(new Promise(() => {}));
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        await act(async () => {
            await vi.advanceTimersByTimeAsync(PASSKEY_SILENT_MS);
        });
        expect(root.querySelector('[role="status"]')?.textContent).toBe(
            noPasskeyDialogOnAddText(false)
        );
        expect(noPasskeyDialogOnAddText(false)).not.toContain("Authenticator-App");
        expect(noPasskeyDialogOnAddText(true)).toContain(
            "in einem anderen Browser ein oder stattdessen die Authenticator-App."
        );
    });

    it("offers only another browser where the server has no Authenticator-App", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        // The way back's server answers the app's route like this.
        vi.mocked(client.totp).mockResolvedValue(failure("outdated", 400));
        ceremonies.create.mockReturnValue(new Promise(() => {}));
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        await act(async () => {
            await vi.advanceTimersByTimeAsync(PASSKEY_SILENT_MS);
        });
        expect(root.querySelector('[role="status"]')?.textContent).toBe(
            noPasskeyDialogOnAddText(false)
        );
    });

    it("words a failed request without the app where the server has none", async () => {
        const message = "Der Passkey konnte nicht eingerichtet werden. Bitte versuche es noch einmal.";
        vi.mocked(client.totp).mockResolvedValue(failure("outdated", 400));
        ceremonies.create.mockResolvedValue({ ok: false, kind: "failed", message });
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(
            passkeyAddFailedText(message, false)
        );
    });

    it("asks the browser nothing when a new login closed the form while the server was asked", async () => {
        let started: (value: Awaited<ReturnType<QaClient["passkey_register_start"]>>) => void =
            () => {};
        vi.mocked(client.passkey_register_start).mockReturnValue(
            new Promise((resolve) => (started = resolve))
        );
        vi.spyOn(client, "totp_register_start").mockResolvedValue(
            failure("reauth_required", 403)
        );
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        await click(button("Authenticator-App einrichten"));
        expect(root.querySelector("#new-passkey-name")).toBeNull();
        await act(() => started({ ok: true, ceremony_id: "r1", options: creationOptions() }));
        await flush();
        expect(ceremonies.create).not.toHaveBeenCalled();
        expect(root.querySelector("#new-passkey-name")).toBeNull();
    });

    it("drops the hint once a slow dialog made the passkey", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        let answer: (value: unknown) => void = () => {};
        // A security key's PIN and touch, or a phone over the QR code: past the hint's time.
        ceremonies.create.mockReturnValue(new Promise((resolve) => (answer = resolve)));
        vi.spyOn(client, "passkey_register_finish").mockResolvedValue({
            ok: true,
            passkey: { id: "pk-3", name: "Neu", created_at: 4, last_used_at: null }
        });
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        await act(async () => {
            await vi.advanceTimersByTimeAsync(PASSKEY_SILENT_MS);
        });
        const region = root.querySelector('[role="status"]');
        expect(region?.textContent).toBe(noPasskeyDialogOnAddText(true));
        await act(() => answer({ ok: true, credential: { id: "k" } }));
        await flush();
        expect(client.passkey_register_finish).toHaveBeenCalledOnce();
        expect(region?.textContent).toBe("");
        expect(buttons("Umbenennen")).toHaveLength(3);
    });

    it("names the way out with a request the browser failed", async () => {
        const message = "Der Passkey konnte nicht eingerichtet werden. Bitte versuche es noch einmal.";
        ceremonies.create.mockResolvedValue({ ok: false, kind: "failed", message });
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(
            passkeyAddFailedText(message, true)
        );
        expect(passkeyAddFailedText(message, true)).toBe(
            `${message} Geht es wieder nicht, richte den Passkey in einem anderen Browser ein oder stattdessen die Authenticator-App.`
        );
        expect(button("Weiter").disabled).toBe(false);
    });

    it("keeps Abbrechen off while the server is asked: only the browser's request can end", async () => {
        let started: (value: Awaited<ReturnType<QaClient["passkey_register_start"]>>) => void =
            () => {};
        let finished: (value: Awaited<ReturnType<QaClient["passkey_register_finish"]>>) => void =
            () => {};
        vi.mocked(client.passkey_register_start).mockReturnValue(
            new Promise((resolve) => (started = resolve))
        );
        vi.spyOn(client, "passkey_register_finish").mockReturnValue(
            new Promise((resolve) => (finished = resolve))
        );
        ceremonies.create.mockResolvedValue({ ok: true, credential: { id: "k" } });
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        expect(button("Abbrechen").disabled).toBe(true);
        await act(() => started({ ok: true, ceremony_id: "r1", options: creationOptions() }));
        await flush();
        expect(client.passkey_register_finish).toHaveBeenCalledOnce();
        expect(button("Abbrechen").disabled).toBe(true);
        await act(() =>
            finished({
                ok: true,
                passkey: { id: "pk-3", name: "Neu", created_at: 4, last_used_at: null }
            })
        );
        await flush();
        expect(buttons("Umbenennen")).toHaveLength(3);
    });

    it("never saves a passkey whose request Abbrechen ended, though the browser made it", async () => {
        let answer: (value: unknown) => void = () => {};
        ceremonies.create.mockReturnValue(new Promise((resolve) => (answer = resolve)));
        vi.spyOn(client, "passkey_register_finish");
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        await click(button("Abbrechen"));
        await act(() => answer({ ok: true, credential: { id: "k" } }));
        await flush();
        expect(client.passkey_register_finish).not.toHaveBeenCalled();
        expect(buttons("Umbenennen")).toHaveLength(2);
    });

    it("ignores the ended request's answer in the next try, which keeps its hint", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        let first: (value: unknown) => void = () => {};
        let second: (value: unknown) => void = () => {};
        ceremonies.create
            .mockReturnValueOnce(new Promise((resolve) => (first = resolve)))
            .mockReturnValueOnce(new Promise((resolve) => (second = resolve)));
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        await click(button("Abbrechen"));
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        await act(() => first({ ok: false, kind: "cancelled", message: "" }));
        await flush();
        // The second request still waits: no hint, the form busy.
        expect(root.textContent).not.toContain(PASSKEY_NOT_CREATED);
        expect(button("Abbrechen").disabled).toBe(false);
        // The first answer did not stop the second request's hint.
        await act(async () => {
            await vi.advanceTimersByTimeAsync(PASSKEY_SILENT_MS);
        });
        const region = root.querySelector('[role="status"]');
        expect(region?.textContent).toBe(noPasskeyDialogOnAddText(true));
        await act(() => second({ ok: false, kind: "cancelled", message: "" }));
        await flush();
        expect(region?.textContent).toBe(PASSKEY_NOT_CREATED);
    });

    it("ends a waiting request when a new login replaces the form", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        let answer: (value: unknown) => void = () => {};
        ceremonies.create.mockReturnValue(new Promise((resolve) => (answer = resolve)));
        vi.spyOn(client, "totp_register_start").mockResolvedValue(
            failure("reauth_required", 403)
        );
        vi.spyOn(client, "passkey_register_finish");
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        // The way out the hint names, taken while the browser still waits.
        await click(button("Authenticator-App einrichten"));
        expect(ceremonies.cancel).toHaveBeenCalledOnce();
        expect(root.querySelector("#new-passkey-name")).toBeNull();
        // No hint for a request that is over, and its late answer changes nothing.
        await act(async () => {
            await vi.advanceTimersByTimeAsync(PASSKEY_SILENT_MS);
        });
        await act(() => answer({ ok: true, credential: { id: "k" } }));
        await flush();
        expect(client.passkey_register_finish).not.toHaveBeenCalled();
        expect(root.querySelector('[role="status"]')?.textContent).toBe("");
        expect(root.querySelector("#new-passkey-name")).toBeNull();
    });

    it("ends a waiting request when the page is left", async () => {
        ceremonies.create.mockReturnValue(new Promise(() => {}));
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        expect(ceremonies.cancel).not.toHaveBeenCalled();
        await unmountAll();
        expect(ceremonies.cancel).toHaveBeenCalledOnce();
    });

    it("leaves other requests alone when the page is left without one", async () => {
        await mountSection();
        await unmountAll();
        expect(ceremonies.cancel).not.toHaveBeenCalled();
    });

    it("leaves other requests alone when the page is left after a passkey was added", async () => {
        ceremonies.create.mockResolvedValue({ ok: true, credential: { id: "k" } });
        vi.spyOn(client, "passkey_register_finish").mockResolvedValue({
            ok: true,
            passkey: { id: "pk-3", name: "Neu", created_at: 4, last_used_at: null }
        });
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        expect(buttons("Umbenennen")).toHaveLength(3);
        await unmountAll();
        expect(ceremonies.cancel).not.toHaveBeenCalled();
    });

    it("ends its request once: Abbrechen, then leaving the page, cancels nothing more", async () => {
        ceremonies.create.mockReturnValue(new Promise(() => {}));
        await mountSection();
        await click(button("Passkey hinzufügen"));
        await click(button("Weiter"));
        await click(button("Abbrechen"));
        await unmountAll();
        expect(ceremonies.cancel).toHaveBeenCalledOnce();
    });

    it("explains a browser without WebAuthn; the list stays usable", async () => {
        browser.passkeysSupported.mockReturnValue(false);
        await mountSection();
        expect(buttons("Passkey hinzufügen")).toHaveLength(0);
        expect(root.textContent).toContain("Dieser Browser kann keine Passkeys einrichten.");
        // A login no longer works by the link alone once the account has a passkey.
        expect(root.textContent).not.toContain("Link per E-Mail");
        expect(buttons("Umbenennen")).toHaveLength(2);
        expect(buttons("Löschen")).toHaveLength(2);
    });

    it("explains it also with no passkey yet", async () => {
        browser.passkeysSupported.mockReturnValue(false);
        vi.mocked(client.passkeys).mockResolvedValue({ ok: true, passkeys: [] });
        await mountSection();
        expect(root.textContent).toContain("Dieser Browser kann keine Passkeys einrichten.");
    });
});

describe("passkey names", () => {
    it("refuses a name the server would refuse before the passkey dialog", async () => {
        await mountSection();
        await click(button("Passkey hinzufügen"));
        const field = root.querySelector<HTMLInputElement>("#new-passkey-name")!;
        await act(() => {
            field.value = " \u0085 ";
            field.dispatchEvent(new Event("input", { bubbles: true }));
        });
        await click(button("Weiter"));
        expect(client.passkey_register_start).not.toHaveBeenCalled();
        expect(ceremonies.create).not.toHaveBeenCalled();
        expect(root.querySelector('[role="alert"]')?.textContent).toBe(INVALID_NAME_MESSAGE);
    });

    it("saves a new name as the server stores it", async () => {
        vi.spyOn(client, "passkey_rename").mockResolvedValue({
            ok: true,
            passkey: { ...iphone, name: "\ufeffHandy" }
        });
        await mountSection();
        await click(button("Umbenennen"));
        const field = root.querySelector<HTMLInputElement>(
            'input[aria-label="Name des Passkeys"]'
        )!;
        await act(() => {
            field.value = "\u0085\ufeffHandy ";
            field.dispatchEvent(new Event("input", { bubbles: true }));
        });
        await click(button("Speichern"));
        expect(client.passkey_rename).toHaveBeenCalledExactlyOnceWith("pk-1_a", "\ufeffHandy");
    });
});

describe("deleting the passkey of this login", () => {
    beforeEach(() => {
        client.settleMeetingsCache("u1");
        localStorage.setItem(ACTIVE, '{"meetings":[],"total_count":0,"last_updated":1}');
    });

    const deleteFirst = async () => {
        await click(button("Löschen", { index: 0 }));
        await click(button("Löschen", { index: 0 }));
    };

    it("asks knowing that it may end this login", async () => {
        secondFactor = "Passkey";
        await mountSection();
        await click(button("Löschen", { index: 0 }));
        expect(root.textContent).toContain(
            `Danach kannst du ihn nicht mehr für den zweiten Schritt bei der Anmeldung verwenden. ${DELETE_ENDS_THIS_LOGIN}`
        );
    });

    it("says that the link alone logs in afterwards only before the last second factor goes", async () => {
        await mountSection();
        await click(button("Löschen", { index: 0 }));
        expect(root.textContent).not.toContain(LAST_FACTOR_REMOVED);
        await unmountAll();
        vi.mocked(client.passkeys).mockResolvedValue({ ok: true, passkeys: [iphone] });
        await mountSection();
        await click(button("Löschen", { index: 0 }));
        expect(root.textContent).toContain(
            `Danach kannst du ihn nicht mehr für den zweiten Schritt bei der Anmeldung verwenden. ${LAST_FACTOR_REMOVED}`
        );
        await unmountAll();
        // With the Authenticator-App it is not the last.
        vi.mocked(client.totp).mockResolvedValue({ ok: true, confirmed_at: 5 });
        await mountSection();
        await click(button("Löschen", { index: 0 }));
        expect(root.textContent).not.toContain(LAST_FACTOR_REMOVED);
    });

    it("words the logout after the server's rule", () => {
        expect(DELETE_ENDS_THIS_LOGIN).toBe(
            "Wurde deine Anmeldung hier mit diesem Passkey bestätigt, beim Anmelden oder durch sein Einrichten, wirst du dabei abgemeldet."
        );
        expect(PASSKEYS_INTRO).toBe(
            "Mit einem Passkey bestätigst du die Anmeldung nach dem Link aus der E-Mail mit Fingerabdruck, Gesicht oder PIN deines Geräts."
        );
        expect(RELOGIN_REASON["passkey-delete"]).toBe(
            `Zum Löschen dieses Passkeys musst du dich in den letzten ${AUTH_POLICY.recent_login_ms / MINUTE} Minuten angemeldet haben. Melde dich dafür neu an, danach kannst du ihn gleich löschen.`
        );
    });

    it("does not say so to a login with the Authenticator-App", async () => {
        secondFactor = "Totp";
        await mountSection();
        await click(button("Löschen", { index: 0 }));
        expect(root.textContent).not.toContain(DELETE_ENDS_THIS_LOGIN);
    });

    it("is a logout when the server ended this session with it", async () => {
        secondFactor = "Passkey";
        await mountSection();
        vi.mocked(client.auth_session).mockResolvedValue(failure("no_session", 401));
        router.route.mockImplementation(() => {
            expect(localStorage.getItem(ACTIVE)).toBeNull();
        });
        await deleteFirst();
        expect(client.passkey_delete).toHaveBeenCalledExactlyOnceWith("pk-1_a");
        expect(client.auth_session).toHaveBeenCalledTimes(2);
        expect(router.route).toHaveBeenCalledExactlyOnceWith("/login");
        expect(onLoggedOut).toHaveBeenCalledOnce();
    });

    it("stays when this session logged in with another passkey", async () => {
        secondFactor = "Passkey";
        await mountSection();
        await deleteFirst();
        expect(client.auth_session).toHaveBeenCalledTimes(2);
        expect(router.route).not.toHaveBeenCalled();
        expect(onLoggedOut).not.toHaveBeenCalled();
        expect(buttons("Umbenennen")).toHaveLength(1);
        expect(localStorage.getItem(ACTIVE)).not.toBeNull();
    });

    it("stays when the check gets no answer; the next request tells", async () => {
        secondFactor = "Passkey";
        await mountSection();
        vi.mocked(client.auth_session).mockResolvedValue(failure("network", 0));
        await deleteFirst();
        expect(router.route).not.toHaveBeenCalled();
        expect(buttons("Umbenennen")).toHaveLength(1);
    });

    it("asks nothing more after a login with the Authenticator-App, which no passkey ends", async () => {
        secondFactor = "Totp";
        await mountSection();
        await deleteFirst();
        expect(client.auth_session).toHaveBeenCalledOnce();
        expect(buttons("Umbenennen")).toHaveLength(1);
    });
});

describe("adding a passkey needs a recent login (server: reauth_required)", () => {
    const RELOGIN = RELOGIN_BUTTON["passkey-add"];
    const RELOGIN_TO_ADD_PASSKEY = RELOGIN_REASON["passkey-add"];
    const RELOGIN_ROUTE = "/login?redirect_to=%2Fich%3Ffactor%3Dpasskey-add";

    it("offers to add one right after the login", async () => {
        recentLeft = MINUTE;
        await mountSection();
        expect(buttons("Passkey hinzufügen")).toHaveLength(1);
        expect(buttons(RELOGIN)).toHaveLength(0);
        expect(root.textContent).not.toContain(RELOGIN_TO_ADD_PASSKEY);
    });

    it("offers a new login first when the login is older", async () => {
        recentLeft = 0;
        await mountSection();
        expect(buttons("Passkey hinzufügen")).toHaveLength(0);
        expect(root.textContent).toContain(RELOGIN_TO_ADD_PASSKEY);
        const relogin = button(RELOGIN);
        expect(
            document.getElementById(relogin.getAttribute("aria-describedby")!)?.textContent
        ).toBe(RELOGIN_TO_ADD_PASSKEY);
        // No live region: the focused button reads it as its description, once.
        expect(
            document
                .getElementById("relogin-reason-passkey-add")
                ?.closest('[role="status"], [role="alert"]')
        ).toBeNull();
        // The rest of the section stays; the Authenticator-App's setup needs the new login too.
        expect(buttons("Umbenennen")).toHaveLength(2);
        expect(buttons("Authenticator-App einrichten")).toHaveLength(0);
        expect(buttons(RELOGIN_BUTTON["totp-add"])).toHaveLength(1);
    });

    it("switches when the login gets too old while the page is open", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        recentLeft = MINUTE;
        await mountSection();
        expect(buttons("Passkey hinzufügen")).toHaveLength(1);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(MINUTE - 1);
        });
        expect(buttons("Passkey hinzufügen")).toHaveLength(1);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(1);
        });
        expect(buttons("Passkey hinzufügen")).toHaveLength(0);
        expect(buttons(RELOGIN)).toHaveLength(1);
    });

    it("hands the focus from Passkey hinzufügen to the new login when it gets too old", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        recentLeft = MINUTE;
        await mountSection();
        button("Passkey hinzufügen").focus();
        expect(document.activeElement).toBe(button("Passkey hinzufügen"));
        await act(async () => {
            await vi.advanceTimersByTimeAsync(MINUTE);
        });
        await flush();
        const relogin = button(RELOGIN);
        expect(document.activeElement).toBe(relogin);
        // The button carries the explanation that appeared with it.
        expect(
            document.getElementById(relogin.getAttribute("aria-describedby")!)?.textContent
        ).toBe(RELOGIN_TO_ADD_PASSKEY);
    });

    it("leaves the focus alone when it was elsewhere as the login got too old", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        recentLeft = MINUTE;
        await mountSection();
        const rename = button("Umbenennen");
        rename.focus();
        await act(async () => {
            await vi.advanceTimersByTimeAsync(MINUTE);
        });
        await flush();
        expect(buttons(RELOGIN)).toHaveLength(1);
        expect(document.activeElement).toBe(rename);
    });

    it("keeps an open form (and the focus in it) when the login gets too old", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        recentLeft = MINUTE;
        await mountSection();
        await click(button("Passkey hinzufügen"));
        expect(document.activeElement).toBe(root.querySelector("#new-passkey-name"));
        button("Abbrechen").focus();
        await act(async () => {
            await vi.advanceTimersByTimeAsync(MINUTE);
        });
        await flush();
        // The server decides at "Weiter"; a render must not pull the focus into the field.
        expect(root.querySelector("#new-passkey-name")).not.toBeNull();
        expect(document.activeElement).toBe(button("Abbrechen"));
        await click(button("Abbrechen"));
        expect(document.activeElement).toBe(button(RELOGIN));
    });

    it("the new login logs out, drops the cache and comes back to the form", async () => {
        recentLeft = 0;
        client.settleMeetingsCache("u1");
        localStorage.setItem(ACTIVE, '{"meetings":[],"total_count":0,"last_updated":1}');
        router.route.mockImplementation(() => {
            expect(localStorage.getItem(ACTIVE)).toBeNull();
            expect(onLoggedOut).not.toHaveBeenCalled();
        });
        await mountSection();
        await click(button(RELOGIN));
        expect(client.logout).toHaveBeenCalledOnce();
        expect(client.logout_all).not.toHaveBeenCalled();
        expect(router.route).toHaveBeenCalledExactlyOnceWith(RELOGIN_ROUTE);
        expect(onLoggedOut).toHaveBeenCalledOnce();
    });

    it("stays when that logout fails", async () => {
        recentLeft = 0;
        vi.mocked(client.logout).mockResolvedValue(failure("network", 0));
        await mountSection();
        const relogin = button(RELOGIN);
        relogin.focus();
        await click(relogin);
        expect(router.route).not.toHaveBeenCalled();
        expect(onLoggedOut).not.toHaveBeenCalled();
        expect(root.querySelector('[role="alert"]')?.textContent).toBe("vom Server");
        expect(document.activeElement).toBe(button(RELOGIN));
    });

    it("opens the form at once after that login", async () => {
        window.history.replaceState(null, "", "/ich?factor=passkey-add");
        await mountSection();
        expect(window.location.pathname + window.location.search).toBe("/ich");
        const name = root.querySelector<HTMLInputElement>("#new-passkey-name");
        expect(name?.value).toMatch(/ vom \d\d\.\d\d\.\d{4}$/);
        expect(document.activeElement).toBe(name);
        expect(buttons(RELOGIN)).toHaveLength(0);
    });

    it("follows the server's count, whatever the browser's clock says of the login", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
        // The browser's clock is an hour ahead of the server's: by created_at the login would
        // be too old already.
        vi.setSystemTime(Date.now() + 60 * MINUTE);
        recentLeft = 2 * MINUTE;
        vi.mocked(client.auth_session).mockImplementation(async () => ({
            ok: true,
            session: {
                user_id: "u1",
                email: "a@example.org",
                method: "MagicLink",
                second_factor: null,
                created_at: Date.now() - 60 * MINUTE - AUTH_POLICY.recent_login_ms + recentLeft,
                expires_at: Date.now() + AUTH_POLICY.session_idle_ms,
                recent_login_left_ms: recentLeft
            }
        }));
        await mountSection();
        expect(buttons("Passkey hinzufügen")).toHaveLength(1);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(2 * MINUTE - 1);
        });
        expect(buttons("Passkey hinzufügen")).toHaveLength(1);
        await act(async () => {
            await vi.advanceTimersByTimeAsync(1);
        });
        expect(buttons(RELOGIN)).toHaveLength(1);
    });

    it("states the server's limit", () => {
        for (const reason of Object.values(RELOGIN_REASON)) {
            expect(reason).toContain(
                `in den letzten ${AUTH_POLICY.recent_login_ms / MINUTE} Minuten`
            );
        }
    });

    it("opens nothing on a plain /ich", async () => {
        await mountSection();
        expect(root.querySelector("#new-passkey-name")).toBeNull();
    });

    it.each(["passkey_register_start", "passkey_register_finish"] as const)(
        "turns a reauth_required of %s into the new login",
        async (step) => {
            ceremonies.create.mockResolvedValue({ ok: true, credential: { id: "k" } });
            vi.spyOn(client, "passkey_register_finish").mockResolvedValue({
                ok: true,
                passkey: { id: "pk-3", name: "Neu", created_at: 4, last_used_at: null }
            });
            vi.mocked(client[step]).mockResolvedValue(failure("reauth_required", 403));
            await mountSection();
            await click(button("Passkey hinzufügen"));
            await click(button("Weiter"));
            expect(root.querySelector("#new-passkey-name")).toBeNull();
            expect(root.textContent).toContain(RELOGIN_TO_ADD_PASSKEY);
            expect(root.querySelector('[role="alert"]')).toBeNull();
            expect(document.activeElement).toBe(button(RELOGIN));
            await click(button(RELOGIN));
            expect(router.route).toHaveBeenCalledWith(RELOGIN_ROUTE);
        }
    );
});

describe("a failed load", () => {
    /** Mounts with the passkeys failing; then each "Erneut versuchen" waits for `answer`. */
    const failedLoad = async () => {
        let answer: (result: Awaited<ReturnType<QaClient["passkeys"]>>) => void = () => {};
        vi.mocked(client.passkeys).mockImplementation(
            () => new Promise((resolve) => (answer = resolve))
        );
        vi.mocked(client.passkeys).mockResolvedValueOnce(failure("internal", 500));
        await mountSection();
        /** Clicks "Erneut versuchen" from the focus on it, as a keyboard does. */
        const retry = async () => {
            const control = button("Erneut versuchen");
            control.focus();
            await act(() => control.click());
            await flush();
            // Still there, only disabled: the focus has somewhere to come back to.
            expect(button("Erneut versuchen").disabled).toBe(true);
        };
        const settle = async (result: Awaited<ReturnType<QaClient["passkeys"]>>) => {
            await act(() => answer(result));
            await flush();
        };
        return { retry, settle };
    };
    const alert = () => root.querySelector('[role="alert"]');

    it("gives the focus back to Erneut versuchen and says so when the retry fails too", async () => {
        const { retry, settle } = await failedLoad();
        expect(alert()?.textContent).toBe("vom Server");
        for (let attempt = 0; attempt < 2; attempt++) {
            const before = alert();
            await retry();
            dropFocus();
            await settle(failure("internal", 500));
            expect(document.activeElement).toBe(button("Erneut versuchen"));
            // A new alert, so a screen reader announces it again, and its text says it.
            expect(alert()).not.toBe(before);
            expect(alert()?.textContent).toBe(`${RETRY_FAILED} vom Server`);
        }
    });

    it("leaves the focus where the member moved it while the retry ran", async () => {
        const { retry, settle } = await failedLoad();
        const elsewhere = document.createElement("button");
        document.body.append(elsewhere);
        try {
            await retry();
            elsewhere.focus();
            await settle(failure("internal", 500));
            expect(document.activeElement).toBe(elsewhere);
        } finally {
            elsewhere.remove();
        }
    });

    it("lands on the passkeys once the retry loads them", async () => {
        const { retry, settle } = await failedLoad();
        await retry();
        dropFocus();
        await settle({ ok: true, passkeys: [iphone] });
        expect(alert()).toBeNull();
        expect(document.activeElement).toBe(root.querySelector('[data-focus="passkeys"]'));
        expect(root.textContent).toContain("iPhone");
    });
});

describe("screen readers", () => {
    const describedBy = (element: HTMLElement) =>
        document.getElementById(element.getAttribute("aria-describedby") ?? "")?.textContent;

    it("read the delete question with both of its buttons", async () => {
        await mountSection();
        await click(button("Löschen", { index: 1 }));
        const question =
            "Passkey „Schlüssel“ wirklich löschen? Danach kannst du ihn nicht mehr für den zweiten Schritt bei der Anmeldung verwenden.";
        expect(document.activeElement).toBe(button("Abbrechen"));
        expect(describedBy(button("Abbrechen"))?.replace(/\s+/g, " ")).toBe(question);
        // The confirming button is the second "Löschen" now ("Löschen" of the other passkey first).
        expect(describedBy(button("Löschen", { index: 1 }))?.replace(/\s+/g, " ")).toBe(question);
    });

    it("read the logout-everywhere question with both of its buttons", async () => {
        await mountSection();
        await click(button("Überall abmelden"));
        const question = "Du wirst auf allen Geräten abgemeldet, auch hier.";
        expect(describedBy(button("Abbrechen"))).toBe(question);
        expect(describedBy(button("Überall abmelden"))).toBe(question);
    });

    describe("hear the name of a focused button while it is busy", () => {
        /** Clicks `target` with the focus on it and checks it while the request still runs. */
        const clickAndCheckBusy = async (target: HTMLButtonElement, label: string) => {
            target.focus();
            await click(target);
            expect(document.activeElement).toBe(target);
            expect(target.getAttribute("aria-busy")).toBe("true");
            expect(target.textContent).toBe(label);
            // A `visibility: hidden` label is left out of the name, which would be empty then.
            expect(target.querySelector(".invisible")).toBeNull();
            expect(target.querySelector(".opacity-0")?.textContent).toBe(label);
        };

        it("Weiter, while the passkey is being created", async () => {
            ceremonies.create.mockReturnValue(new Promise(() => {}));
            await mountSection();
            await click(button("Passkey hinzufügen"));
            await clickAndCheckBusy(button("Weiter"), "Weiter");
        });

        it("Speichern, while the new name is saved", async () => {
            vi.spyOn(client, "passkey_rename").mockReturnValue(new Promise(() => {}));
            await mountSection();
            await click(button("Umbenennen"));
            await clickAndCheckBusy(button("Speichern"), "Speichern");
            expect(client.passkey_rename).toHaveBeenCalledOnce();
        });

        it("Löschen, while the passkey is deleted", async () => {
            vi.mocked(client.passkey_delete).mockReturnValue(new Promise(() => {}));
            await mountSection();
            await click(button("Löschen", { index: 1 }));
            // The confirming button is the second "Löschen" now.
            await clickAndCheckBusy(button("Löschen", { index: 1 }), "Löschen");
            expect(client.passkey_delete).toHaveBeenCalledWith("pk-2_b");
        });

        it("Überall abmelden, while every session is ended", async () => {
            vi.mocked(client.logout_all).mockReturnValue(new Promise(() => {}));
            await mountSection();
            await click(button("Überall abmelden"));
            await clickAndCheckBusy(button("Überall abmelden"), "Überall abmelden");
            expect(client.logout_all).toHaveBeenCalledOnce();
        });
    });

    it("hear the hint in a live region that was there before it", async () => {
        let cancel: (value: unknown) => void = () => {};
        ceremonies.create.mockReturnValue(new Promise((resolve) => (cancel = resolve)));
        await mountSection();
        const region = root.querySelector('[role="status"]');
        expect(region?.textContent).toBe("");
        await click(button("Passkey hinzufügen"));
        const next = button("Weiter");
        next.focus();
        await click(next);
        // Chrome moves the focus off a button that gets disabled.
        dropFocus();
        await act(() => cancel({ ok: false, kind: "cancelled", message: "" }));
        await flush();
        expect(root.querySelector('[role="status"]')).toBe(region);
        expect(region?.textContent).toBe(PASSKEY_NOT_CREATED);
        // No second live region inside the first, which would announce it twice.
        expect(region?.querySelector('[role="alert"], [role="status"]')).toBeNull();
        // Back on the button that started it, ready for another try.
        expect(document.activeElement).toBe(button("Weiter"));
    });
});
