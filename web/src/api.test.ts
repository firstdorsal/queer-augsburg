import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { checkForNewServiceWorker, QaClient } from "./api";
import type { AuthErrorCode } from "./apiTypes/AuthErrorCode";
import type { PasskeyInfo } from "./apiTypes/PasskeyInfo";
import type { SessionResponseBody } from "./apiTypes/SessionResponseBody";
import type { User } from "./apiTypes/User";
import { NETWORK_MESSAGE, OUTDATED_MESSAGE } from "./auth";
import { creationOptions, currentSession, requestOptions } from "./testFixtures";

const API = "https://api.example.org";

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
    new Response(JSON.stringify(body), {
        status,
        headers: { "Content-Type": "application/json", ...headers }
    });

const fetchMock = vi.fn<typeof fetch>();

beforeEach(() => {
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
    vi.spyOn(console, "error").mockImplementation(() => {});
});

afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
});

const client = () => new QaClient(API);

/** URL and init of the only request. */
const request = () => {
    expect(fetchMock).toHaveBeenCalledOnce();
    const [url, init] = fetchMock.mock.calls[0];
    return { url: String(url), init: init ?? {} };
};

const passkey: PasskeyInfo = { id: "pk1", name: "iPhone", created_at: 1, last_used_at: null };
const session: SessionResponseBody = {
    user_id: "u1",
    email: "a@example.org",
    method: "MagicLink",
    second_factor: null,
    created_at: 1,
    expires_at: 2,
    recent_login_left_ms: 0
};
const ownSession = currentSession();

// Every method: what it sends and what a success gives.
describe.each([
    {
        name: "auth_session",
        call: (c: QaClient) => c.auth_session(),
        method: "GET",
        path: "session",
        body: undefined,
        answer: json(200, session),
        result: { ok: true, session }
    },
    {
        name: "request_magic_link",
        call: (c: QaClient) => c.request_magic_link("a@example.org", "/dokumente/x"),
        method: "POST",
        path: "magic_link_request",
        body: { email: "a@example.org", redirect_to: "/dokumente/x" },
        answer: json(202, {}),
        result: { ok: true }
    },
    {
        name: "request_magic_link without target",
        call: (c: QaClient) => c.request_magic_link("a@example.org", null),
        method: "POST",
        path: "magic_link_request",
        body: { email: "a@example.org", redirect_to: null },
        answer: json(202, {}),
        result: { ok: true }
    },
    {
        name: "inspect_magic_link",
        call: (c: QaClient) => c.inspect_magic_link("tok"),
        method: "POST",
        path: "magic_link_inspect",
        body: { token: "tok" },
        answer: json(200, { email: "a@example.org", account_exists: false, second_factors: [] }),
        result: { ok: true, email: "a@example.org", account_exists: false, second_factors: [] }
    },
    {
        name: "verify_magic_link",
        call: (c: QaClient) => c.verify_magic_link("tok"),
        method: "POST",
        path: "magic_link_verify",
        body: { token: "tok" },
        answer: json(200, { redirect_to: "/ich", created: true }),
        result: { ok: true, redirect_to: "/ich", created: true }
    },
    {
        name: "verify_magic_link with a code",
        call: (c: QaClient) => c.verify_magic_link("tok", { totp: "123456" }),
        method: "POST",
        path: "magic_link_verify",
        body: { token: "tok", second_factor: { totp: "123456" } },
        answer: json(200, { redirect_to: "/ich", created: false }),
        result: { ok: true, redirect_to: "/ich", created: false }
    },
    {
        name: "verify_magic_link with a passkey",
        call: (c: QaClient) =>
            c.verify_magic_link("tok", { passkey: { ceremony_id: "c1", credential: { id: "k" } } }),
        method: "POST",
        path: "magic_link_verify",
        body: {
            token: "tok",
            second_factor: { passkey: { ceremony_id: "c1", credential: { id: "k" } } }
        },
        answer: json(200, { redirect_to: "/ich", created: false }),
        result: { ok: true, redirect_to: "/ich", created: false }
    },
    {
        name: "passkey_second_factor_start",
        call: (c: QaClient) => c.passkey_second_factor_start("tok"),
        method: "POST",
        path: "passkey_second_factor_start",
        body: { token: "tok" },
        answer: json(200, { ceremony_id: "c1", options: requestOptions() }),
        result: { ok: true, ceremony_id: "c1", options: requestOptions() }
    },
    {
        name: "totp",
        call: (c: QaClient) => c.totp(),
        method: "GET",
        path: "totp",
        body: undefined,
        answer: json(200, { confirmed_at: 5 }),
        result: { ok: true, confirmed_at: 5 }
    },
    {
        name: "totp_register_start",
        call: (c: QaClient) => c.totp_register_start(),
        method: "POST",
        path: "totp_register_start",
        body: {},
        answer: json(200, { secret: "ABCD", otpauth_url: "otpauth://totp/x?secret=ABCD" }),
        result: { ok: true, secret: "ABCD", otpauth_url: "otpauth://totp/x?secret=ABCD" }
    },
    {
        name: "totp_register_finish",
        call: (c: QaClient) => c.totp_register_finish("012345"),
        method: "POST",
        path: "totp_register_finish",
        body: { code: "012345" },
        answer: json(201, { confirmed_at: 7 }),
        result: { ok: true, confirmed_at: 7 }
    },
    {
        name: "totp_delete",
        call: (c: QaClient) => c.totp_delete(),
        method: "POST",
        path: "totp_delete",
        body: {},
        answer: new Response(null, { status: 204 }),
        result: { ok: true }
    },
    {
        name: "passkeys",
        call: (c: QaClient) => c.passkeys(),
        method: "GET",
        path: "passkeys",
        body: undefined,
        answer: json(200, { passkeys: [passkey] }),
        result: { ok: true, passkeys: [passkey] }
    },
    {
        name: "passkey_register_start",
        call: (c: QaClient) => c.passkey_register_start(),
        method: "POST",
        path: "passkey_register_start",
        body: {},
        answer: json(200, { ceremony_id: "c2", options: creationOptions() }),
        result: { ok: true, ceremony_id: "c2", options: creationOptions() }
    },
    {
        name: "passkey_register_finish",
        call: (c: QaClient) =>
            c.passkey_register_finish(
                "c2",
                {
                    id: "id",
                    rawId: "id",
                    type: "public-key",
                    response: { attestationObject: "a", clientDataJSON: "c" },
                    clientExtensionResults: {}
                },
                "iPhone"
            ),
        method: "POST",
        path: "passkey_register_finish",
        body: {
            ceremony_id: "c2",
            credential: {
                id: "id",
                rawId: "id",
                type: "public-key",
                response: { attestationObject: "a", clientDataJSON: "c" },
                clientExtensionResults: {}
            },
            name: "iPhone"
        },
        answer: json(201, { passkey }),
        result: { ok: true, passkey }
    },
    {
        name: "passkey_rename",
        call: (c: QaClient) => c.passkey_rename("pk1", "Handy"),
        method: "POST",
        path: "passkey_rename",
        body: { id: "pk1", name: "Handy" },
        answer: json(200, { passkey: { ...passkey, name: "Handy" } }),
        result: { ok: true, passkey: { ...passkey, name: "Handy" } }
    },
    {
        name: "passkey_delete",
        call: (c: QaClient) => c.passkey_delete("pk1"),
        method: "POST",
        path: "passkey_delete",
        body: { id: "pk1" },
        answer: new Response(null, { status: 204 }),
        result: { ok: true }
    },
    {
        name: "logout",
        call: (c: QaClient) => c.logout(),
        method: "POST",
        path: "logout",
        body: {},
        answer: new Response(null, { status: 204 }),
        result: { ok: true }
    },
    {
        name: "logout_all",
        call: (c: QaClient) => c.logout_all(),
        method: "POST",
        path: "logout_all",
        body: {},
        answer: new Response(null, { status: 204 }),
        result: { ok: true }
    },
    {
        name: "sessions",
        call: (c: QaClient) => c.sessions(),
        method: "GET",
        path: "sessions",
        body: undefined,
        answer: json(200, { sessions: [ownSession] }),
        result: { ok: true, sessions: [ownSession] }
    },
    {
        name: "session_revoke",
        call: (c: QaClient) => c.session_revoke(ownSession.id),
        method: "POST",
        path: "session_revoke",
        body: { id: ownSession.id },
        answer: new Response(null, { status: 204 }),
        result: { ok: true }
    }
])("$name", ({ call, method, path, body, answer, result }) => {
    it("sends the request of the contract", async () => {
        fetchMock.mockResolvedValue(answer);
        expect(await call(client())).toEqual(result);
        const { url, init } = request();
        expect(url).toBe(`${API}/api/auth/${path}/`);
        expect(init.method).toBe(method);
        // The session cookie lives on the API's host.
        expect(init.credentials).toBe("include");
        if (body === undefined) {
            expect(init.body).toBeUndefined();
            expect(init.headers).toBeUndefined();
        } else {
            expect(init.headers).toEqual({ "Content-Type": "application/json" });
            expect(JSON.parse(String(init.body))).toEqual(body);
        }
    });

    it("never throws without an answer", async () => {
        fetchMock.mockRejectedValue(new TypeError("Failed to fetch"));
        expect(await call(client())).toEqual({
            ok: false,
            code: "network",
            status: 0,
            message: NETWORK_MESSAGE,
            retryAfter: null
        });
    });
});

describe("auth errors", () => {
    const statuses: Record<AuthErrorCode, number> = {
        no_session: 401,
        invalid_email: 400,
        invalid_redirect: 400,
        rate_limited: 429,
        link_invalid: 410,
        link_expired: 410,
        link_used: 410,
        ceremony_invalid: 400,
        passkey_rejected: 401,
        passkey_exists: 409,
        too_many_passkeys: 409,
        invalid_name: 400,
        not_found: 404,
        origin_rejected: 403,
        internal: 500,
        reauth_required: 403,
        account_needs_board: 409,
        invalid_request: 400,
        second_factor_required: 401,
        second_factor_rejected: 401,
        link_void: 410,
        session_not_found: 404,
        totp_exists: 409
    };

    it.each(Object.entries(statuses) as [AuthErrorCode, number][])(
        "%s keeps its code and the server's text",
        async (code, status) => {
            const message = `Text des Servers zu ${code}.`;
            fetchMock.mockResolvedValue(json(status, { code, message }));
            expect(await client().inspect_magic_link("tok")).toEqual({
                ok: false,
                code,
                status,
                message,
                retryAfter: null
            });
        }
    );

    it("keeps a known code without the server's text, explained by its status", async () => {
        fetchMock.mockResolvedValue(json(401, { code: "no_session" }));
        expect(await client().auth_session()).toEqual({
            ok: false,
            code: "no_session",
            status: 401,
            message:
                "Unerwartete Antwort vom Server (Fehler 401). Bitte versuche es später noch einmal.",
            retryAfter: null
        });
    });

    it("reads Retry-After of a 429", async () => {
        fetchMock.mockResolvedValue(
            json(429, { code: "rate_limited", message: "x" }, { "Retry-After": "17" })
        );
        const result = await client().request_magic_link("a@example.org", null);
        expect(result).toMatchObject({ ok: false, code: "rate_limited", retryAfter: 17 });
    });

    it("ignores a Retry-After that is not whole seconds", async () => {
        fetchMock.mockResolvedValue(
            json(429, { code: "rate_limited", message: "x" }, { "Retry-After": "Wed, 21 Oct" })
        );
        const result = await client().request_magic_link("a@example.org", null);
        expect(result).toMatchObject({ ok: false, code: "rate_limited", retryAfter: null });
    });

    it("shows the server's text for a code this bundle does not know", async () => {
        fetchMock.mockResolvedValue(json(400, { code: "brand_new", message: "Neuer Grund." }));
        expect(await client().passkey_rename("pk1", "x")).toEqual({
            ok: false,
            code: "unexpected",
            status: 400,
            message: "Neuer Grund.",
            retryAfter: null
        });
    });

    it.each([
        [
            "axum's plain text rejection",
            new Response("Failed to parse the request body", { status: 422 })
        ],
        ["a proxy page", new Response("<html>Bad Gateway</html>", { status: 502 })],
        ["an empty body", new Response(null, { status: 500 })],
        ["JSON without a message", json(503, { error: "down" })]
    ])("explains %s by its status", async (_name, response) => {
        fetchMock.mockResolvedValue(response);
        const result = await client().verify_magic_link("tok");
        expect(result).toEqual({
            ok: false,
            code: "unexpected",
            status: response.status,
            message: `Unerwartete Antwort vom Server (Fehler ${response.status}). Bitte versuche es später noch einmal.`,
            retryAfter: null
        });
    });

    describe("a server from before the own login (plain 404)", () => {
        const update = vi.fn(async () => {});
        const getRegistration = vi.fn(async () => ({ update }));
        beforeEach(() => {
            update.mockClear();
            getRegistration.mockClear();
            vi.stubGlobal("navigator", { serviceWorker: { getRegistration } });
        });

        // c26b2a4's fallback answers every unknown route with 404 "Not found" (text/plain).
        it.each([
            ["its fallback", () => new Response("Not found", { status: 404 })],
            ["an empty 404", () => new Response(null, { status: 404 })]
        ])("asks for a reload after %s", async (_name, response) => {
            fetchMock.mockImplementation(async () => response());
            for (const call of [
                () => client().request_magic_link("a@example.org", null),
                () => client().passkey_register_start(),
                () => client().auth_session()
            ]) {
                expect(await call()).toEqual({
                    ok: false,
                    code: "outdated",
                    status: 404,
                    message: OUTDATED_MESSAGE,
                    retryAfter: null
                });
            }
            // The browser looks for the service worker of the server's version at once.
            await vi.waitFor(() => expect(update).toHaveBeenCalledTimes(3));
        });

        it("keeps the own login's not_found (JSON) as it is", async () => {
            fetchMock.mockResolvedValue(
                json(404, { code: "not_found", message: "Diesen Passkey gibt es nicht." })
            );
            expect(await client().passkey_delete("pk1")).toMatchObject({
                code: "not_found",
                message: "Diesen Passkey gibt es nicht."
            });
            expect(getRegistration).not.toHaveBeenCalled();
        });

        it("other plain answers stay unexpected", async () => {
            fetchMock.mockResolvedValue(new Response("Not found", { status: 410 }));
            expect(await client().verify_magic_link("tok")).toMatchObject({ code: "unexpected" });
            expect(getRegistration).not.toHaveBeenCalled();
        });
    });

    it("does not trust a success without JSON", async () => {
        fetchMock.mockResolvedValue(new Response("<html>login portal</html>", { status: 200 }));
        expect(await client().auth_session()).toMatchObject({
            ok: false,
            code: "unexpected",
            status: 200
        });
    });
});

describe("passkey start answers the browser could not take", () => {
    const unexpected = {
        ok: false,
        code: "unexpected",
        status: 200,
        message:
            "Unerwartete Antwort vom Server (Fehler 200). Bitte versuche es später noch einmal.",
        retryAfter: null
    };
    const login = requestOptions();
    const creation = creationOptions();

    it.each([
        ["no ceremony", { options: creation }],
        ["no user", { ceremony_id: "c2", options: { ...creation, user: undefined } }],
        [
            "a user id that is no base64url",
            { ceremony_id: "c2", options: { ...creation, user: { ...creation.user, id: "ü" } } }
        ],
        ["no algorithm", { ceremony_id: "c2", options: { ...creation, pubKeyCredParams: [] } }],
        [
            "an algorithm that is no number",
            {
                ceremony_id: "c2",
                options: { ...creation, pubKeyCredParams: [{ type: "public-key", alg: "ES256" }] }
            }
        ],
        [
            "no authenticator selection",
            { ceremony_id: "c2", options: { ...creation, authenticatorSelection: undefined } }
        ],
        [
            "an unknown resident key",
            {
                ceremony_id: "c2",
                options: {
                    ...creation,
                    authenticatorSelection: {
                        ...creation.authenticatorSelection,
                        residentKey: "always"
                    }
                }
            }
        ],
        [
            "an unknown attestation",
            { ceremony_id: "c2", options: { ...creation, attestation: "enterprise" } }
        ],
        [
            "extensions that are no object",
            { ceremony_id: "c2", options: { ...creation, extensions: [] } }
        ],
        [
            "an excluded passkey id that is no base64url",
            {
                ceremony_id: "c2",
                options: { ...creation, excludeCredentials: [{ type: "public-key", id: "" }] }
            }
        ],
        ["login options", { ceremony_id: "c2", options: login }]
    ])("refuses a registration start with %s", async (_name, answer) => {
        fetchMock.mockResolvedValue(json(200, answer));
        expect(await client().passkey_register_start()).toEqual(unexpected);
        expect(console.error).toHaveBeenCalledOnce();
    });

    it("takes the options without the optional members", async () => {
        const {
            timeout: _timeout,
            excludeCredentials: _excluded,
            attestation: _attestation,
            extensions: _extensions,
            ...creationRequired
        } = creation;
        fetchMock.mockResolvedValueOnce(
            json(200, { ceremony_id: "c2", options: creationRequired })
        );
        expect(await client().passkey_register_start()).toEqual({
            ok: true,
            ceremony_id: "c2",
            options: creationRequired
        });
    });
});

describe("second factor answers", () => {
    const unexpected = (status: number) => ({
        ok: false,
        code: "unexpected",
        status,
        message: `Unerwartete Antwort vom Server (Fehler ${status}). Bitte versuche es später noch einmal.`,
        retryAfter: null
    });

    it("refuses a passkey step that names no passkey (the browser would offer any)", async () => {
        fetchMock.mockResolvedValue(
            json(200, { ceremony_id: "c1", options: { ...requestOptions(), allowCredentials: [] } })
        );
        expect(await client().passkey_second_factor_start("tok")).toEqual(unexpected(200));
        expect(console.error).toHaveBeenCalledOnce();
    });

    it.each([
        ["totp", (c: QaClient) => c.totp()],
        ["sessions", (c: QaClient) => c.sessions()]
    ])(
        "reads the way-back server's answer to the unknown route %s as a server too old for it",
        async (_name, call) => {
            // 3fff8c39 answers a path of the login it does not have exactly so.
            fetchMock.mockResolvedValue(
                json(400, {
                    code: "invalid_request",
                    message:
                        "Die Anfrage passt nicht zu dieser Version der Seite. Bitte lade die Seite neu und versuche es noch einmal."
                })
            );
            expect(await call(client())).toEqual({
                ok: false,
                code: "outdated",
                status: 400,
                message: OUTDATED_MESSAGE,
                retryAfter: null
            });
        }
    );

    it("logs which field an answer lacks, never the answer, which may hold the key", async () => {
        const secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
        fetchMock.mockResolvedValue(json(200, { secret }));
        expect(await client().totp_register_start()).toEqual(unexpected(200));
        expect(console.error).toHaveBeenCalledOnce();
        expect(JSON.stringify(vi.mocked(console.error).mock.calls)).not.toContain(secret);
        expect(String(vi.mocked(console.error).mock.calls[0][0])).toContain("otpauth_url");
    });

    it("reads an Authenticator-App the answer does not name as none", async () => {
        fetchMock.mockResolvedValue(json(200, {}));
        expect(await client().totp()).toEqual({ ok: true, confirmed_at: null });
        fetchMock.mockResolvedValue(json(200, { confirmed_at: null }));
        expect(await client().totp()).toEqual({ ok: true, confirmed_at: null });
    });

    it.each([
        ["no secret", { otpauth_url: "otpauth://totp/x" }],
        ["no URL", { secret: "ABCD" }],
        ["nothing", null]
    ])("refuses a setup with %s", async (_name, answer) => {
        fetchMock.mockResolvedValue(json(200, answer));
        expect(await client().totp_register_start()).toEqual(unexpected(200));
    });

    it("refuses a confirmation that does not say when", async () => {
        fetchMock.mockResolvedValue(json(201, {}));
        expect(await client().totp_register_finish("123456")).toEqual(unexpected(201));
    });
});

describe("admin_create_member", () => {
    const member = JSON.stringify({ email: "neu@example.org" });

    it.each(["Set", "Taken", "Unusable"] as const)(
        "says what became of the login email (%s)",
        async (login_email) => {
            fetchMock.mockResolvedValue(json(201, { user_id: "u9", login_email }));
            expect(await client().admin_create_member(member)).toEqual({
                ok: true,
                user_id: "u9",
                login_email
            });
            const { url, init } = request();
            expect(url).toBe(`${API}/api/admin_create_member/`);
            expect(init).toMatchObject({ method: "POST", credentials: "include", body: member });
        }
    );

    it("shows the server's text when nothing was created", async () => {
        fetchMock.mockResolvedValue(new Response("Datenbankfehler", { status: 500 }));
        expect(await client().admin_create_member(member)).toEqual({
            ok: false,
            message: "Datenbankfehler"
        });
    });

    it("names the status of an answer without text", async () => {
        fetchMock.mockResolvedValue(new Response(null, { status: 403 }));
        expect(await client().admin_create_member(member)).toEqual({
            ok: false,
            message: "Fehler 403"
        });
    });

    it("says that the member exists when the answer does not name the login email", async () => {
        fetchMock.mockResolvedValue(json(201, { user_id: "u9", login_email: "Maybe" }));
        const result = await client().admin_create_member(member);
        expect(result.ok).toBe(false);
        expect(!result.ok && result.message).toMatch(/^Das Mitglied wurde angelegt/);
    });

    it("never throws without an answer", async () => {
        fetchMock.mockRejectedValue(new TypeError("Failed to fetch"));
        expect(await client().admin_create_member(member)).toEqual({
            ok: false,
            message: "Keine Antwort vom Server."
        });
    });
});

describe("check_session (the editor's check)", () => {
    it.each([
        ["a live session", () => Promise.resolve(json(200, session)), "live"],
        [
            "no session",
            () => Promise.resolve(json(401, { code: "no_session", message: "x" })),
            "loggedOut"
        ],
        ["a server error", () => Promise.resolve(new Response("", { status: 500 })), "unreachable"],
        [
            "a proxy error during a restart",
            () => Promise.resolve(new Response("", { status: 502 })),
            "unreachable"
        ],
        [
            "a 401 that is not the own login's",
            () => Promise.resolve(new Response("Unauthorized", { status: 401 })),
            "unreachable"
        ],
        [
            "a server from before the own login",
            () => Promise.resolve(new Response("Not found", { status: 404 })),
            "unreachable"
        ],
        ["no answer", () => Promise.reject(new TypeError("Failed to fetch")), "unreachable"]
    ] as const)("%s → %s", async (_name, answer, expected) => {
        fetchMock.mockImplementation(answer);
        expect(await client().check_session()).toBe(expected);
        const { url, init } = request();
        expect(url).toBe(`${API}/api/auth/session/`);
        expect(init.method ?? "GET").toBe("GET");
        expect(init.credentials).toBe("include");
    });

    it("gives up after three seconds", async () => {
        const timeout = vi.spyOn(AbortSignal, "timeout");
        fetchMock.mockResolvedValue(json(200, session));
        await client().check_session();
        expect(timeout).toHaveBeenCalledExactlyOnceWith(3_000);
        expect(request().init.signal).toBe(timeout.mock.results[0].value);
    });

    it("is the session request without a time limit otherwise", async () => {
        fetchMock.mockResolvedValue(json(200, session));
        await client().auth_session();
        expect(request().init.signal).toBeUndefined();
    });
});

describe("own_account (who is logged in)", () => {
    const user: User = { _id: "u1", member: null, capabilities: null };

    it.each([
        ["a user", () => Promise.resolve(json(200, user)), { state: "loggedIn", user }],
        [
            "no session",
            () => Promise.resolve(new Response("Unauthorized", { status: 401 })),
            { state: "loggedOut" }
        ],
        [
            "a session whose user is gone",
            () => Promise.resolve(new Response("User not found", { status: 404 })),
            { state: "loggedOut" }
        ],
        [
            "a server error",
            () => Promise.resolve(new Response("", { status: 500 })),
            { state: "unreachable" }
        ],
        [
            "a proxy error during a restart",
            () => Promise.resolve(new Response("", { status: 502 })),
            { state: "unreachable" }
        ],
        [
            "a success without JSON",
            () => Promise.resolve(new Response("<html>", { status: 200 })),
            { state: "unreachable" }
        ],
        [
            "a success without a user",
            () => Promise.resolve(json(200, null)),
            { state: "unreachable" }
        ],
        [
            "no answer",
            () => Promise.reject(new TypeError("Failed to fetch")),
            { state: "unreachable" }
        ]
    ] as const)("%s", async (_name, answer, expected) => {
        fetchMock.mockImplementation(answer);
        expect(await client().own_account()).toEqual(expected);
        const { url, init } = request();
        expect(url).toBe(`${API}/api/get_own_user/`);
        expect(init.method ?? "GET").toBe("GET");
        expect(init.credentials).toBe("include");
    });
});

describe("checkForNewServiceWorker", () => {
    it("updates the registration", async () => {
        const update = vi.fn(async () => {});
        await checkForNewServiceWorker({ getRegistration: async () => ({ update }) as never });
        expect(update).toHaveBeenCalledOnce();
    });

    it("never throws: no service worker, no registration, a failed update", async () => {
        await expect(checkForNewServiceWorker(undefined)).resolves.toBeUndefined();
        await expect(
            checkForNewServiceWorker({ getRegistration: async () => undefined })
        ).resolves.toBeUndefined();
        await expect(
            checkForNewServiceWorker({
                getRegistration: async () =>
                    ({
                        update: async () => {
                            throw new TypeError("offline");
                        }
                    }) as never
            })
        ).resolves.toBeUndefined();
    });
});
