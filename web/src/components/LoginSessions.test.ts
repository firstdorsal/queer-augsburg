// @vitest-environment happy-dom
import { h } from "preact";
import { act } from "preact/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { QaClient, type AccountState } from "../api";
import type { PasskeyInfo } from "../apiTypes/PasskeyInfo";
import type { SessionDevice } from "../apiTypes/SessionDevice";
import type { SessionInfo } from "../apiTypes/SessionInfo";
import { AUTH_POLICY, RETRY_FAILED } from "../auth";
import type { PasskeyCeremonies } from "../passkeys";
import { button, buttons, click, flush, mount, testG, unmountAll } from "../testDom";
import { currentSession } from "../testFixtures";
import LoginSecurity from "./LoginSecurity";
import LoginSessions, {
    deviceText,
    SESSION_ENDED,
    SESSIONS_INTRO,
    THIS_SESSION,
    THIS_SESSION_ENDS,
    UNKNOWN_DEVICE
} from "./LoginSessions";
import { TOTP_INTRO } from "./LoginTotp";

const router = vi.hoisted(() => ({ route: vi.fn() }));
vi.mock("preact-router", () => ({ route: router.route }));

const browser = vi.hoisted(() => ({ passkeysSupported: vi.fn(() => true) }));
vi.mock("../passkeys", async (importOriginal) => ({
    ...(await importOriginal<typeof import("../passkeys")>()),
    ...browser
}));
const ceremonies = { getAssertion: vi.fn(), create: vi.fn(), cancel: vi.fn() };

const iphone: PasskeyInfo = { id: "pk-1_a", name: "iPhone", created_at: 1, last_used_at: null };
const key: PasskeyInfo = { id: "pk-2_b", name: "Schlüssel", created_at: 2, last_used_at: 3 };

/** Another login of the account: Safari on an iPhone. */
const phone = (overrides: Partial<SessionInfo> = {}): SessionInfo =>
    currentSession({
        id: "5d2c8f4a-7b1e-4c3d-9a6f-2e8b1c0d4f37",
        current: false,
        created_at: Date.UTC(2026, 10, 20, 18, 0),
        last_seen_at: Date.UTC(2026, 11, 3, 18, 0),
        second_factor: "Passkey",
        device: { browser: "Safari", os: "iOS", kind: "Phone" },
        ...overrides
    });
/** A login from before the server stored devices. */
const old = (overrides: Partial<SessionInfo> = {}): SessionInfo =>
    currentSession({
        id: "9e7a3b21-0c4d-4f58-8b6e-1a2d3c4e5f60",
        current: false,
        device: { browser: null, os: null, kind: null },
        ...overrides
    });

let client: QaClient;
const onLoggedOut = vi.fn();
const onSessionLost = vi.fn<() => Promise<AccountState>>();
const onSessionLoaded = vi.fn();

let root: HTMLElement;
const section = () => root.querySelector<HTMLElement>(".LoginSessions");
const sectionText = () => (section()?.textContent ?? "").replace(/\s+/g, " ");
const rows = () => [...(section()?.querySelectorAll("li") ?? [])];
const rowText = (row: Element) => (row.textContent ?? "").replace(/\s+/g, " ");
const alertText = () => root.querySelector('[role="alert"]')?.textContent ?? null;
const statusText = () => section()?.querySelector('[role="status"]')?.textContent ?? null;
const headings = () => [...root.querySelectorAll("h2")].map((heading) => heading.textContent);
const HEADING = "Deine Anmeldungen";
/** Ids in `attribute` of `element`, read as the texts of the elements they name. */
const textsOf = (element: Element, attribute: string) =>
    (element.getAttribute(attribute) ?? "")
        .split(" ")
        .map((id) => document.getElementById(id)?.textContent)
        .join(" ");
/** A request whose answer the test gives when it wants. */
const pending = <T>() => {
    let answer: (value: T) => void = () => {};
    const promise = new Promise<T>((resolve) => {
        answer = resolve;
    });
    return { promise, answer: (value: T) => act(() => answer(value)).then(flush) };
};
type SessionsAnswer = Awaited<ReturnType<QaClient["sessions"]>>;
const becomeVisible = async () => {
    await act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
    });
    await flush();
};
const mountPage = async () => {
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
    message: "vom Server",
    retryAfter: null
});
/** The way-back server's answer to a route of the login it does not have (3fff8c39). */
const wayBackAnswer = () =>
    new Response(
        JSON.stringify({
            code: "invalid_request",
            message:
                "Die Anfrage passt nicht zu dieser Version der Seite. Bitte lade die Seite neu und versuche es noch einmal."
        }),
        { status: 400, headers: { "Content-Type": "application/json" } }
    );

beforeEach(() => {
    vi.clearAllMocks();
    window.history.replaceState(null, "", "/ich");
    browser.passkeysSupported.mockReturnValue(true);
    client = new QaClient("https://api.example.org");
    vi.spyOn(client, "auth_session").mockResolvedValue({
        ok: true,
        session: {
            user_id: "u1",
            email: "a@example.org",
            method: "MagicLink",
            second_factor: null,
            created_at: Date.now(),
            expires_at: Date.now() + AUTH_POLICY.session_idle_ms,
            recent_login_left_ms: AUTH_POLICY.recent_login_ms
        }
    });
    vi.spyOn(client, "passkeys").mockResolvedValue({ ok: true, passkeys: [iphone, key] });
    vi.spyOn(client, "totp").mockResolvedValue({ ok: true, confirmed_at: null });
    vi.spyOn(client, "sessions").mockResolvedValue({
        ok: true,
        sessions: [phone(), currentSession(), old()]
    });
    vi.spyOn(client, "session_revoke").mockResolvedValue({ ok: true });
    vi.spyOn(client, "passkey_delete").mockResolvedValue({ ok: true });
    vi.spyOn(client, "logout").mockResolvedValue({ ok: true });
    vi.spyOn(client, "logout_all").mockResolvedValue({ ok: true });
});

afterEach(async () => {
    await unmountAll();
    vi.restoreAllMocks();
});

describe("the device of a login", () => {
    it.each([
        [
            "Desktop",
            { browser: "Firefox", os: "Windows", kind: "Desktop" },
            "Firefox auf Windows (Computer)"
        ],
        ["Phone", { browser: "Safari", os: "iOS", kind: "Phone" }, "Safari auf iOS (Smartphone)"],
        [
            "Tablet",
            { browser: "Samsung Internet", os: "Android", kind: "Tablet" },
            "Samsung Internet auf Android (Tablet)"
        ]
    ] as [string, SessionDevice, string][])(
        "names a %s in German",
        async (_kind, device, named) => {
            vi.mocked(client.sessions).mockResolvedValue({
                ok: true,
                sessions: [currentSession(), phone({ device })]
            });
            await mountPage();
            expect(rowText(rows()[1])).toContain(named);
        }
    );

    it("says plainly that it is unknown, e.g. for a login from before this release", async () => {
        await mountPage();
        expect(rows()[2].querySelector("b")?.textContent).toBe(UNKNOWN_DEVICE);
        expect(UNKNOWN_DEVICE).toBe("Unbekanntes Gerät");
    });

    it.each([
        [{ browser: "Chrome", os: null, kind: null }, "Chrome"],
        [{ browser: null, os: "Android", kind: "Phone" }, "Android (Smartphone)"],
        [{ browser: null, os: null, kind: "Tablet" }, "Tablet"],
        [{ browser: "Firefox", os: "Linux", kind: null }, "Firefox auf Linux"],
        // A kind of a newer server.
        [{ browser: "Firefox", os: "Linux", kind: "Watch" as never }, "Firefox auf Linux"],
        [{ browser: null, os: null, kind: "Watch" as never }, UNKNOWN_DEVICE]
    ] as [SessionDevice, string][])(
        "names what is known of a partly known one: %o",
        (device, named) => {
            expect(deviceText(device)).toBe(named);
        }
    );
});

describe("the list of logins", () => {
    it("shows each login with its device, when it logged in and when it was last active", async () => {
        await mountPage();
        expect(sectionText()).toContain(SESSIONS_INTRO);
        expect(rows().map((row) => row.querySelector("b")?.textContent)).toEqual([
            "Safari auf iOS (Smartphone)",
            "Firefox auf Windows (Computer)",
            UNKNOWN_DEVICE
        ]);
        // The test runs in Los Angeles: the member's own time zone, as the passkeys show it.
        expect(rowText(rows()[0])).toContain(
            "angemeldet am 20.11.2026, zuletzt aktiv am 03.12.2026"
        );
        expect(rowText(rows()[1])).toContain(
            "angemeldet am 01.12.2026, zuletzt aktiv am 05.12.2026"
        );
    });

    it("keeps the server's order", async () => {
        vi.mocked(client.sessions).mockResolvedValue({
            ok: true,
            sessions: [old(), currentSession(), phone()]
        });
        await mountPage();
        expect(rows().map((row) => row.querySelector("b")?.textContent)).toEqual([
            UNKNOWN_DEVICE,
            "Firefox auf Windows (Computer)",
            "Safari auf iOS (Smartphone)"
        ]);
    });

    it("shows no id, no way of login and no second factor", async () => {
        await mountPage();
        for (const session of [phone(), currentSession(), old()]) {
            expect(sectionText()).not.toContain(session.id);
        }
        for (const word of ["MagicLink", "Link", "Passkey", "Authenticator", "Totp"]) {
            expect(sectionText()).not.toContain(word);
        }
    });

    it("is headed Deine Anmeldungen and sits right above Abmelden, which ends this login", async () => {
        await mountPage();
        const all = headings();
        expect(all.indexOf("Abmelden")).toBe(all.indexOf(HEADING) + 1);
    });

    it("says what an unknown device means and what ending a login does", async () => {
        await mountPage();
        expect(SESSIONS_INTRO).toBe(
            "Hier siehst du, auf welchen Geräten du angemeldet bist. Browser und Gerät erkennen wir nur ungefähr (ein iPad etwa als Mac), bei älteren Anmeldungen gar nicht. Kennst du eine Anmeldung nicht, beende sie: Dort bist du dann abgemeldet."
        );
        expect(section()?.querySelector("p")?.textContent).toBe(SESSIONS_INTRO);
    });

    it("marks this login right after its device, with weight, and gives it no button", async () => {
        await mountPage();
        const own = rows()[1];
        const [device, mark] = own.querySelectorAll("b");
        expect(device.textContent).toBe("Firefox auf Windows (Computer)");
        expect(mark.textContent).toBe(THIS_SESSION);
        expect(device.nextElementSibling).toBe(mark.parentElement);
        expect(rowText(own)).toContain(
            "Diese Anmeldung, in diesem Browser. Du beendest sie unten mit „Abmelden“."
        );
        expect(`${THIS_SESSION} ${THIS_SESSION_ENDS}`).toBe(
            "Diese Anmeldung, in diesem Browser. Du beendest sie unten mit „Abmelden“."
        );
        expect(own.querySelector("button")).toBeNull();
        expect(rowText(rows()[0])).not.toContain(THIS_SESSION);
        expect(rowText(rows()[2])).not.toContain(THIS_SESSION);
        expect(buttons("Beenden")).toHaveLength(2);
        expect(rows()[0].querySelector("button")?.textContent).toBe("Beenden");
        expect(rows()[2].querySelector("button")?.textContent).toBe("Beenden");
    });

    it("marks this login also when its device is unknown, as for a login from before", async () => {
        vi.mocked(client.sessions).mockResolvedValue({
            ok: true,
            sessions: [old({ current: true }), phone()]
        });
        await mountPage();
        const own = rows()[0];
        expect(rowText(own)).toContain(`${UNKNOWN_DEVICE}${THIS_SESSION} ${THIS_SESSION_ENDS}`);
        expect(own.querySelector("button")).toBeNull();
        expect(buttons("Beenden")).toHaveLength(1);
    });

    it("names each end button with its device", async () => {
        await mountPage();
        expect(textsOf(button("Beenden", { index: 0 }), "aria-labelledby")).toBe(
            "Beenden Safari auf iOS (Smartphone)"
        );
        expect(textsOf(button("Beenden", { index: 1 }), "aria-labelledby")).toBe(
            `Beenden ${UNKNOWN_DEVICE}`
        );
    });
});

describe("ending a login", () => {
    it("ends the one of its row, loads the list again and says so", async () => {
        await mountPage();
        vi.mocked(client.sessions).mockResolvedValue({
            ok: true,
            sessions: [currentSession(), old()]
        });
        const end = button("Beenden", { index: 0 });
        end.focus();
        await click(end);
        expect(client.session_revoke).toHaveBeenCalledExactlyOnceWith(phone().id);
        expect(client.sessions).toHaveBeenCalledTimes(2);
        expect(rows()).toHaveLength(2);
        expect(sectionText()).not.toContain("Safari auf iOS");
        expect(statusText()).toBe(SESSION_ENDED);
        expect(alertText()).toBeNull();
        // The row with the focused button is gone: the focus goes to the heading.
        expect(document.activeElement?.textContent).toBe(HEADING);
    });

    it("loads the list again without an error when the login has ended meanwhile (404)", async () => {
        vi.mocked(client.session_revoke).mockResolvedValue({
            ok: false,
            code: "session_not_found",
            status: 404,
            message: "Diese Anmeldung gibt es nicht mehr.",
            retryAfter: null
        });
        await mountPage();
        vi.mocked(client.sessions).mockResolvedValue({
            ok: true,
            sessions: [currentSession(), old()]
        });
        await click(button("Beenden", { index: 0 }));
        expect(client.sessions).toHaveBeenCalledTimes(2);
        expect(alertText()).toBeNull();
        expect(sectionText()).not.toContain("Diese Anmeldung gibt es nicht mehr.");
        expect(rows()).toHaveLength(2);
    });

    it("shows any other refusal with the server's text and keeps the list", async () => {
        vi.mocked(client.session_revoke).mockResolvedValue(failure("internal", 500));
        await mountPage();
        const end = button("Beenden", { index: 0 });
        end.focus();
        await click(end);
        expect(alertText()).toBe("vom Server");
        expect(client.sessions).toHaveBeenCalledOnce();
        expect(rows()).toHaveLength(3);
        expect(statusText()).toBe("");
        expect(document.activeElement).toBe(button("Beenden", { index: 0 }));
    });

    it("goes to the login when the session itself is gone", async () => {
        vi.mocked(client.session_revoke).mockResolvedValue(failure("no_session", 401));
        await mountPage();
        await click(button("Beenden", { index: 0 }));
        expect(onSessionLost).toHaveBeenCalledOnce();
    });

    it("ends one at a time: the other buttons wait", async () => {
        let answer: (result: { ok: true }) => void = () => {};
        vi.mocked(client.session_revoke).mockReturnValue(
            new Promise((resolve) => {
                answer = resolve;
            })
        );
        await mountPage();
        await click(button("Beenden", { index: 0 }));
        expect(button("Beenden", { index: 0 }).getAttribute("aria-busy")).toBe("true");
        expect(button("Beenden", { index: 1 }).disabled).toBe(true);
        await click(button("Beenden", { index: 1 }));
        expect(client.session_revoke).toHaveBeenCalledOnce();
        await act(() => answer({ ok: true }));
        await flush();
        expect(client.sessions).toHaveBeenCalledTimes(2);
    });

    it("keeps the buttons waiting when another load answers meanwhile", async () => {
        const revoke = pending<{ ok: true }>();
        vi.mocked(client.session_revoke).mockReturnValue(revoke.promise);
        await mountPage();
        await click(button("Beenden", { index: 0 }));
        await becomeVisible();
        expect(client.sessions).toHaveBeenCalledTimes(2);
        expect(button("Beenden", { index: 0 }).getAttribute("aria-busy")).toBe("true");
        expect(button("Beenden", { index: 1 }).disabled).toBe(true);
        await revoke.answer({ ok: true });
        expect(button("Beenden", { index: 0 }).getAttribute("aria-busy")).toBe("false");
        expect(button("Beenden", { index: 1 }).disabled).toBe(false);
    });

    it("keeps the buttons waiting until a load that took the place of its reload answers", async () => {
        await mountPage();
        const reload = pending<SessionsAnswer>();
        const later = pending<SessionsAnswer>();
        vi.mocked(client.sessions)
            .mockReturnValueOnce(reload.promise)
            .mockReturnValueOnce(later.promise);
        await click(button("Beenden", { index: 0 }));
        await becomeVisible();
        // The reload after the end answers late, with the ended row still in it: not shown.
        await reload.answer({ ok: true, sessions: [phone(), currentSession(), old()] });
        expect(button("Beenden", { index: 0 }).getAttribute("aria-busy")).toBe("true");
        expect(button("Beenden", { index: 1 }).disabled).toBe(true);
        await later.answer({ ok: true, sessions: [currentSession(), old()] });
        expect(rows()).toHaveLength(2);
        expect(buttons("Beenden")).toHaveLength(1);
        expect(button("Beenden").disabled).toBe(false);
        expect(button("Beenden").getAttribute("aria-busy")).toBe("false");
        expect(statusText()).toBe(SESSION_ENDED);
    });

    it("drops the ended row and says so when the list cannot be loaded again", async () => {
        await mountPage();
        vi.mocked(client.sessions).mockResolvedValue(failure("internal", 500));
        await click(button("Beenden", { index: 0 }));
        expect(rows()).toHaveLength(2);
        expect(sectionText()).not.toContain("Safari auf iOS");
        expect(statusText()).toBe(SESSION_ENDED);
        expect(alertText()).toBeNull();
        expect(buttons("Beenden")).toHaveLength(1);
        expect(button("Beenden").disabled).toBe(false);
    });

    it("leaves the focus where the member moved it while the login was ended", async () => {
        const revoke = pending<{ ok: true }>();
        vi.mocked(client.session_revoke).mockReturnValue(revoke.promise);
        await mountPage();
        const end = button("Beenden", { index: 0 });
        end.focus();
        await click(end);
        const elsewhere = button("Überall abmelden");
        elsewhere.focus();
        vi.mocked(client.sessions).mockResolvedValue({
            ok: true,
            sessions: [currentSession(), old()]
        });
        await revoke.answer({ ok: true });
        expect(rows()).toHaveLength(2);
        expect(document.activeElement).toBe(elsewhere);
    });
});

describe("loading the list", () => {
    it("loads again when the page becomes visible again", async () => {
        await mountPage();
        expect(client.sessions).toHaveBeenCalledOnce();
        await act(() => {
            document.dispatchEvent(new Event("visibilitychange"));
        });
        await flush();
        expect(client.sessions).toHaveBeenCalledTimes(2);
    });

    it("does not load when the page is hidden", async () => {
        await mountPage();
        const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
        await becomeVisible();
        visibility.mockRestore();
        expect(client.sessions).toHaveBeenCalledOnce();
    });

    it("keeps a shown list silent when a load the member did not start fails", async () => {
        await mountPage();
        vi.mocked(client.sessions).mockResolvedValue(failure("internal", 500));
        await becomeVisible();
        await click(button("Löschen", { index: 1 }));
        await click(button("Löschen", { index: 1 }));
        expect(client.sessions).toHaveBeenCalledTimes(3);
        expect(alertText()).toBeNull();
        expect(rows()).toHaveLength(3);
    });

    it("stops listening once the page is left", async () => {
        await mountPage();
        await unmountAll();
        document.dispatchEvent(new Event("visibilitychange"));
        await flush();
        expect(client.sessions).toHaveBeenCalledOnce();
    });

    it("loads again when a second factor goes, which may end logins", async () => {
        await mountPage();
        await click(button("Löschen", { index: 1 }));
        await click(button("Löschen", { index: 1 }));
        expect(client.passkey_delete).toHaveBeenCalledWith(key.id);
        expect(client.sessions).toHaveBeenCalledTimes(2);
    });

    it("does not load again on a render that changes no factor", async () => {
        await mountPage();
        await click(button("Überall abmelden"));
        await click(button("Abbrechen"));
        expect(client.sessions).toHaveBeenCalledOnce();
    });

    it("shows a failed load with a retry, which lands on the list", async () => {
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("internal", 500));
        await mountPage();
        expect(headings()).toContain(HEADING);
        expect(alertText()).toBe("vom Server");
        expect(rows()).toHaveLength(0);
        // The rest of the page stays.
        expect(buttons("Umbenennen")).toHaveLength(2);
        expect(buttons("Abmelden")).toHaveLength(1);
        const retry = button("Erneut versuchen");
        retry.focus();
        await click(retry);
        expect(alertText()).toBeNull();
        expect(rows()).toHaveLength(3);
        expect(document.activeElement?.textContent).toBe(HEADING);
    });

    it("waits while the retry runs and says so when it fails again, with the focus kept", async () => {
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("internal", 500));
        await mountPage();
        const again = pending<ReturnType<typeof failure>>();
        vi.mocked(client.sessions).mockReturnValueOnce(again.promise);
        const retry = button("Erneut versuchen");
        retry.focus();
        await click(retry);
        expect(retry.disabled).toBe(true);
        expect(retry.getAttribute("aria-busy")).toBe("true");
        // What Chrome does with the focus on a disabled control.
        document.body.focus();
        await again.answer(failure("internal", 500));
        expect(alertText()).toBe(`${RETRY_FAILED} vom Server`);
        expect(button("Erneut versuchen").disabled).toBe(false);
        expect(document.activeElement).toBe(button("Erneut versuchen"));
    });

    it("takes no focus when the list first shows, so arriving at /ich stays at the top", async () => {
        document.body.focus();
        await mountPage();
        expect(rows()).toHaveLength(3);
        expect(document.activeElement).toBe(document.body);
    });

    it("hands a retry's focus to Abmelden when the server turns out to have no list", async () => {
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("internal", 500));
        await mountPage();
        const again = pending<SessionsAnswer>();
        vi.mocked(client.sessions).mockReturnValueOnce(again.promise);
        const retry = button("Erneut versuchen");
        retry.focus();
        await click(retry);
        await again.answer(failure("outdated", 400));
        expect(section()).toBeNull();
        expect(document.activeElement?.tagName).toBe("H2");
        expect(document.activeElement?.textContent).toBe("Abmelden");
        // A heading takes a script's focus in a browser only with a tabindex.
        expect(document.activeElement?.getAttribute("tabindex")).toBe("-1");
    });

    it("repeats no alert when a load the member did not start fails again without a list", async () => {
        vi.mocked(client.sessions).mockResolvedValue(failure("internal", 500));
        await mountPage();
        const alert = root.querySelector('[role="alert"]');
        expect(alert?.textContent).toBe("vom Server");
        await becomeVisible();
        expect(client.sessions).toHaveBeenCalledTimes(2);
        expect(root.querySelector('[role="alert"]')).toBe(alert);
        expect(alertText()).toBe("vom Server");
    });

    it("moves the focus from Erneut versuchen to the heading when a load it did not start brings the list", async () => {
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("internal", 500));
        await mountPage();
        button("Erneut versuchen").focus();
        await becomeVisible();
        expect(rows()).toHaveLength(3);
        expect(document.activeElement?.textContent).toBe(HEADING);
    });

    it("leaves a focus on the page's body alone when such a load brings the list", async () => {
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("internal", 500));
        await mountPage();
        document.body.focus();
        await becomeVisible();
        expect(rows()).toHaveLength(3);
        expect(document.activeElement).toBe(document.body);
    });

    it("hands a focus in the section to Abmelden when such a load finds no list", async () => {
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("internal", 500));
        await mountPage();
        button("Erneut versuchen").focus();
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("outdated", 400));
        await becomeVisible();
        expect(section()).toBeNull();
        expect(document.activeElement?.textContent).toBe("Abmelden");
    });

    it("leaves the focus where the member moved it when a retry finds no list", async () => {
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("internal", 500));
        await mountPage();
        const again = pending<SessionsAnswer>();
        vi.mocked(client.sessions).mockReturnValueOnce(again.promise);
        const retry = button("Erneut versuchen");
        retry.focus();
        await click(retry);
        const elsewhere = button("Überall abmelden");
        elsewhere.focus();
        await again.answer(failure("outdated", 400));
        expect(section()).toBeNull();
        expect(document.activeElement).toBe(elsewhere);
    });

    it("leaves the focus elsewhere when such a load brings the list", async () => {
        vi.mocked(client.sessions).mockResolvedValueOnce(failure("internal", 500));
        await mountPage();
        const elsewhere = button("Überall abmelden");
        elsewhere.focus();
        await becomeVisible();
        expect(rows()).toHaveLength(3);
        expect(document.activeElement).toBe(elsewhere);
    });

    it("goes to the login when the session is gone", async () => {
        vi.mocked(client.sessions).mockResolvedValue(failure("no_session", 401));
        await mountPage();
        expect(onSessionLost).toHaveBeenCalled();
    });

    it("shows only the latest answer of loads that overlap", async () => {
        const answers: ((rows: SessionInfo[]) => void)[] = [];
        vi.mocked(client.sessions).mockImplementation(
            () =>
                new Promise((resolve) => {
                    answers.push((sessions) => resolve({ ok: true, sessions }));
                })
        );
        await mountPage();
        await act(() => {
            document.dispatchEvent(new Event("visibilitychange"));
        });
        await flush();
        expect(answers).toHaveLength(2);
        await act(() => answers[1]([currentSession()]));
        await flush();
        await act(() => answers[0]([phone(), currentSession(), old()]));
        await flush();
        expect(rows()).toHaveLength(1);
    });
});

describe("a server of the way back, which has no list", () => {
    it.each([
        ["400 invalid_request", wayBackAnswer],
        ["a plain 404", () => new Response("Not found", { status: 404 })]
    ])("(%s): no list, and passkeys, app and Abmelden work", async (_name, answer) => {
        vi.mocked(client.sessions).mockRestore();
        vi.stubGlobal(
            "fetch",
            vi.fn(async (input: RequestInfo | URL) => {
                if (!String(input).endsWith("/api/auth/sessions/"))
                    throw new Error(`fetch ${input}`);
                return answer();
            })
        );
        vi.stubGlobal("navigator", { ...navigator, serviceWorker: undefined });
        try {
            await mountPage();
            expect(section()).toBeNull();
            expect(headings()).not.toContain(HEADING);
            expect(alertText()).toBeNull();
            expect(buttons("Umbenennen")).toHaveLength(2);
            expect(root.textContent).toContain(TOTP_INTRO);
            expect(buttons("Authenticator-App einrichten")).toHaveLength(1);
            expect(buttons("Überall abmelden")).toHaveLength(1);
            await click(button("Abmelden"));
            expect(client.logout).toHaveBeenCalledOnce();
            expect(onLoggedOut).toHaveBeenCalledOnce();
        } finally {
            vi.unstubAllGlobals();
        }
    });
});

describe("the server of the way back itself", () => {
    it.each([
        ["Abmelden", [] as string[], "logout"],
        ["Überall abmelden", ["Überall abmelden"], "logout_all"]
    ] as const)(
        "answers both the app's and the list's route with its 400: neither shows, %s works",
        async (label, confirm, route) => {
            vi.mocked(client.sessions).mockRestore();
            vi.mocked(client.totp).mockRestore();
            const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
                const path = new URL(String(input)).pathname;
                if (path !== "/api/auth/sessions/" && path !== "/api/auth/totp/")
                    throw new Error(`fetch ${input}`);
                return wayBackAnswer();
            });
            vi.stubGlobal("fetch", fetchMock);
            vi.stubGlobal("navigator", { ...navigator, serviceWorker: undefined });
            try {
                await mountPage();
                expect(fetchMock).toHaveBeenCalledTimes(2);
                expect(section()).toBeNull();
                expect(root.querySelector(".LoginTotp")).toBeNull();
                expect(alertText()).toBeNull();
                expect(buttons("Umbenennen")).toHaveLength(2);
                await click(button(label));
                // "Überall abmelden" asks first, with a button of the same name.
                for (const again of confirm) await click(button(again));
                expect(client[route]).toHaveBeenCalledOnce();
                expect(client[route === "logout" ? "logout_all" : "logout"]).not.toHaveBeenCalled();
                expect(onLoggedOut).toHaveBeenCalledOnce();
            } finally {
                vi.unstubAllGlobals();
            }
        }
    );
});

describe("LoginSessions alone", () => {
    it("renders nothing before the server's first answer", async () => {
        vi.mocked(client.sessions).mockReturnValue(new Promise(() => {}));
        root = await mount(
            h(LoginSessions, { g: testG({ qaClient: client }), onSessionLost, factors: "" })
        );
        expect(root.innerHTML).toBe("");
    });
});
