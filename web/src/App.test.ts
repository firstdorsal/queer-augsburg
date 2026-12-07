// @vitest-environment happy-dom
import { h } from "preact";
import { route } from "preact-router";
import { act } from "preact/test-utils";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { InternalMember } from "./apiTypes/InternalMember";
import type { SessionResponseBody } from "./apiTypes/SessionResponseBody";
import type { SubmittedMember } from "./apiTypes/SubmittedMember";
import type { User } from "./apiTypes/User";
import App from "./App";
import { button, click, flush, mount, unmountAll } from "./testDom";
import { currentSession } from "./testFixtures";

// react-icons is loaded by Node, outside Vite's react → preact/compat alias, so its elements
// are React's own, which Preact cannot render. MyData's one icon is drawn as nothing here.
vi.mock("react-icons/bs", () => ({ BsInfoCircle: () => null }));

// happy-dom knows the popover attribute but not its methods; the toast after a save opens one.
beforeAll(() => {
    Object.assign(HTMLElement.prototype, { showPopover() {}, hidePopover() {} });
});
afterAll(() => {
    const prototype = HTMLElement.prototype as Partial<HTMLElement>;
    delete prototype.showPopover;
    delete prototype.hidePopover;
});

const API = "https://api.example.org";

const member: InternalMember = {
    type: "Active",
    natural_person: true,
    name: { passport: "Alex Muster", first_name: "Alex", last_name: "Muster" },
    institution: null,
    pronouns: null,
    address: {
        addition: null,
        street: "Maximilianstraße",
        number: "1",
        zip: "86150",
        city: "Augsburg",
        country: "Deutschland"
    },
    email: "",
    phone: null,
    start_time_ms: 1,
    end_time_ms: null,
    status: "Approved",
    user_notes: null,
    admin_notes: null,
    reference: null,
    approved_charter: true,
    approved_privacy: true,
    above_18: true,
    honorary: false
};
const user: User = { _id: "u1", member, capabilities: null };
const session: SessionResponseBody = {
    user_id: "u1",
    email: "login@example.org",
    method: "MagicLink",
    second_factor: null,
    created_at: Date.now(),
    expires_at: Date.now() + 1_000_000,
    recent_login_left_ms: 1_000
};

const json = (body: unknown, status = 200) =>
    new Response(JSON.stringify(body), {
        status,
        headers: { "Content-Type": "application/json" }
    });

/** Answers of the stubbed server by path; a function may answer differently each time. */
let answers: Record<string, (init?: RequestInit) => Promise<Response>>;
const fetchMock = vi.fn<typeof fetch>(async (input, init) => {
    const path = new URL(String(input), "https://web.example.org").pathname;
    const answer = answers[path];
    if (!answer) throw new Error(`unexpected request ${path}`);
    return answer(init);
});
/** How often the page asked for `path`. */
const requests = (path: string) =>
    fetchMock.mock.calls.filter(
        ([input]) => new URL(String(input), "https://web.example.org").pathname === path
    ).length;

let root: HTMLElement;
/** Loads App on /ich and waits until both sections show. */
const openIch = async () => {
    root = await mount(h(App, {}));
    await vi.waitFor(() => {
        if (!root.textContent?.includes("Mitgliedschaft")) throw new Error("not loaded");
        if (!root.textContent?.includes("Passkeys")) throw new Error("not loaded");
    });
    await flush();
};
const contactAddress = () => root.querySelector<HTMLInputElement>('input[name="email"]');
const firstName = () => root.querySelector<HTMLInputElement>('input[name="first_name"]');

beforeEach(() => {
    window.history.replaceState(null, "", "/ich");
    localStorage.clear();
    fetchMock.mockClear();
    vi.stubGlobal("fetch", fetchMock);
    answers = {
        "/config.json": async () =>
            json({ qaServerAddress: API, qaWebAddress: "https://web.example.org" }),
        "/api/get_own_user/": async () => json(user),
        "/api/auth/session/": async () => json(session),
        "/api/auth/passkeys/": async () => json({ passkeys: [] }),
        "/api/auth/totp/": async () => json({ confirmed_at: null }),
        "/api/auth/sessions/": async () => json({ sessions: [currentSession()] }),
        "/api/update_own_member_data/": async () => new Response("Ok")
    };
});

afterEach(async () => {
    await unmountAll();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
});

describe("/ich", () => {
    it("loads the own user and the session once each", async () => {
        await openIch();
        expect(requests("/api/get_own_user/")).toBe(1);
        expect(requests("/api/auth/session/")).toBe(1);
        expect(requests("/api/auth/sessions/")).toBe(1);
        expect(root.querySelector('[role="alert"]')).toBeNull();
        expect(root.textContent).toContain("Deine Anmeldungen");
        expect(firstName()?.value).toBe("Alex");
    });

    it("starts an empty contact address as the login email of that one session", async () => {
        await openIch();
        expect(contactAddress()?.value).toBe("login@example.org");
        expect(requests("/api/auth/session/")).toBe(1);
    });

    it("keeps a stored contact address", async () => {
        answers["/api/get_own_user/"] = async () =>
            json({ ...user, member: { ...member, email: "kontakt@example.org" } });
        await openIch();
        expect(contactAddress()?.value).toBe("kontakt@example.org");
    });

    it("loads the account again after a save, for every page", async () => {
        await openIch();
        // The stubbed server keeps the saved name and answers with it from then on.
        answers["/api/update_own_member_data/"] = async (init) => {
            const saved = JSON.parse(String(init?.body)).member as SubmittedMember;
            answers["/api/get_own_user/"] = async () =>
                json({ ...user, member: { ...member, name: saved.name, status: "Pending" } });
            return new Response("Ok");
        };
        await act(() => {
            const input = firstName()!;
            input.value = "Robin";
            input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        await click(button("Speichern"));
        await vi.waitFor(() => expect(requests("/api/get_own_user/")).toBe(2));
        expect(requests("/api/update_own_member_data/")).toBe(1);
        expect(document.body.textContent).toContain("Daten gespeichert");

        // Another page and back: /ich is built anew, from the account App holds now.
        await act(() => {
            route("/kontakt");
        });
        await flush();
        expect(firstName()).toBeNull();
        await act(() => {
            route("/ich");
        });
        await vi.waitFor(() => expect(firstName()).not.toBeNull());
        await flush();
        expect(firstName()?.value).toBe("Robin");
        expect(requests("/api/get_own_user/")).toBe(2);
    });

    it("stays on /ich when that reload gets no answer", async () => {
        await openIch();
        answers["/api/get_own_user/"] = async () => {
            throw new TypeError("Failed to fetch");
        };
        await click(button("Speichern"));
        await vi.waitFor(() => expect(requests("/api/get_own_user/")).toBe(2));
        await flush();
        expect(window.location.pathname).toBe("/ich");
        expect(root.textContent).toContain("Mitgliedschaft");
    });
});
