import {
    WebAuthnAbortService,
    WebAuthnError,
    type WebAuthnErrorCode
} from "@simplewebauthn/browser";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
    ABORTED_REQUEST_WAIT_MS,
    PASSKEY_ALREADY_ON_DEVICE,
    PasskeyCeremonies,
    passkeyFailure
} from "./passkeys";
import { creationOptions, requestOptions } from "./testFixtures";

// Only the ceremonies are replaced; WebAuthnError stays the library's own class, so the tests
// see the errors exactly as @simplewebauthn/browser 14 builds them.
const ceremonies = vi.hoisted(() => ({
    startAuthentication: vi.fn(),
    startRegistration: vi.fn()
}));
vi.mock("@simplewebauthn/browser", async (importOriginal) => ({
    ...(await importOriginal<typeof import("@simplewebauthn/browser")>()),
    ...ceremonies
}));

/** A DOMException-like error as navigator.credentials throws it. */
const domError = (name: string) => Object.assign(new Error(`${name} from the browser`), { name });

/** As identifyAuthenticationError/identifyRegistrationError wrap a browser error. */
const wrapped = (name: string, code: WebAuthnErrorCode) =>
    new WebAuthnError({ message: "wrapped", code, cause: domError(name) });

describe("passkey errors", () => {
    it.each([
        // Closed dialog, timeout, no passkey for this site, no recent click (WebKit), blocked
        // by the permissions-policy: one error, the browser's doing or the member's.
        [
            "NotAllowedError (passed through)",
            wrapped("NotAllowedError", "ERROR_PASSTHROUGH_SEE_CAUSE_PROPERTY")
        ],
        ["NotAllowedError unwrapped", domError("NotAllowedError")]
    ])("%s is cancelled", (_name, error) => {
        expect(passkeyFailure(error)).toBe("cancelled");
    });

    it("tells an abort by this page (another ceremony, the page left) from a cancel", () => {
        expect(passkeyFailure(wrapped("AbortError", "ERROR_CEREMONY_ABORTED"))).toBe("aborted");
    });

    it("tells an authenticator that already holds this account's passkey", () => {
        expect(
            passkeyFailure(
                wrapped("InvalidStateError", "ERROR_AUTHENTICATOR_PREVIOUSLY_REGISTERED")
            )
        ).toBe("exists");
    });

    it.each([
        ["general error", wrapped("UnknownError", "ERROR_AUTHENTICATOR_GENERAL_ERROR")],
        ["wrong rp id", wrapped("SecurityError", "ERROR_INVALID_RP_ID")],
        [
            "no user verification",
            wrapped("ConstraintError", "ERROR_AUTHENTICATOR_MISSING_USER_VERIFICATION_SUPPORT")
        ],
        ["unsupported browser", new Error("WebAuthn is not supported in this browser")],
        ["not an error", "text"],
        ["nothing", undefined]
    ])("%s fails", (_name, error) => {
        expect(passkeyFailure(error)).toBe("failed");
    });
});

describe("ceremonies", () => {
    const options = requestOptions();
    const newOptions = creationOptions();
    let owner: PasskeyCeremonies;

    beforeEach(() => {
        owner = new PasskeyCeremonies();
        ceremonies.startAuthentication.mockReset();
        ceremonies.startRegistration.mockReset();
        vi.spyOn(console, "error").mockImplementation(() => {});
    });

    it("hands the server's options on unchanged, for a dialog of the browser", async () => {
        const credential = { id: "abc", type: "public-key" };
        ceremonies.startAuthentication.mockResolvedValue(credential);
        expect(await owner.getAssertion(options)).toEqual({ ok: true, credential });
        // Nothing but the options: no autofill of an input is asked for.
        expect(ceremonies.startAuthentication).toHaveBeenCalledWith({ optionsJSON: options });
    });

    it("leaves the text of a cancel to the caller", async () => {
        ceremonies.startAuthentication.mockRejectedValue(
            wrapped("NotAllowedError", "ERROR_PASSTHROUGH_SEE_CAUSE_PROPERTY")
        );
        expect(await owner.getAssertion(options)).toEqual({
            ok: false,
            kind: "cancelled",
            message: ""
        });
        expect(console.error).not.toHaveBeenCalled();
    });

    it("explains a failed login and logs it", async () => {
        ceremonies.startAuthentication.mockRejectedValue(
            wrapped("UnknownError", "ERROR_AUTHENTICATOR_GENERAL_ERROR")
        );
        const result = await owner.getAssertion(options);
        expect(result.ok).toBe(false);
        expect(!result.ok && result.kind).toBe("failed");
        expect(!result.ok && result.message).toBe(
            "Der Passkey konnte nicht verwendet werden. Bitte versuche es noch einmal."
        );
        expect(console.error).toHaveBeenCalledOnce();
    });

    it("registers", async () => {
        const credential = { id: "new", type: "public-key" };
        ceremonies.startRegistration.mockResolvedValue(credential);
        expect(await owner.create(newOptions)).toEqual({ ok: true, credential });
        expect(ceremonies.startRegistration).toHaveBeenCalledWith({ optionsJSON: newOptions });
    });

    it("tells a passkey that is already on the device", async () => {
        ceremonies.startRegistration.mockRejectedValue(
            wrapped("InvalidStateError", "ERROR_AUTHENTICATOR_PREVIOUSLY_REGISTERED")
        );
        expect(await owner.create(newOptions)).toEqual({
            ok: false,
            kind: "exists",
            message: PASSKEY_ALREADY_ON_DEVICE
        });
    });

    it("explains a failed registration", async () => {
        ceremonies.startRegistration.mockRejectedValue(new Error("Registration was not completed"));
        const result = await owner.create(newOptions);
        expect(!result.ok && result.kind).toBe("failed");
        expect(!result.ok && result.message).toMatch(/nicht eingerichtet/);
    });
});

describe("one browser request at a time", () => {
    const options = requestOptions();
    const newOptions = creationOptions();
    const events: string[] = [];
    let owner: PasskeyCeremonies;

    /** A request as Chrome handles it: pending until aborted, and the abort is reported a
     * moment later (until then a new request fails with "A request is already pending"). */
    const browserRequest = (name: string) => () => {
        events.push(`${name} started`);
        const signal = WebAuthnAbortService.createNewAbortSignal();
        return new Promise((_resolve, reject) => {
            signal.addEventListener("abort", () =>
                setTimeout(() => {
                    events.push(`${name} ended`);
                    reject(wrapped("AbortError", "ERROR_CEREMONY_ABORTED"));
                }, 20)
            );
        });
    };
    const answering = (name: string, credential: unknown) => () => {
        events.push(`${name} started`);
        return Promise.resolve(credential);
    };

    beforeEach(() => {
        owner = new PasskeyCeremonies();
        events.length = 0;
        ceremonies.startAuthentication.mockReset();
        ceremonies.startRegistration.mockReset();
    });

    it("ends a waiting request and starts the next once it has really ended", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("first"));
        ceremonies.startAuthentication.mockImplementationOnce(answering("second", { id: "x" }));
        const first = owner.getAssertion(options);
        const second = await owner.getAssertion(options);
        expect(second).toEqual({ ok: true, credential: { id: "x" } });
        expect(events).toEqual(["first started", "first ended", "second started"]);
        // Ended by the page itself: no hint.
        expect(await first).toEqual({ ok: false, kind: "aborted", message: "" });
    });

    it("also before a registration", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("login"));
        ceremonies.startRegistration.mockImplementationOnce(answering("registration", { id: "n" }));
        void owner.getAssertion(options);
        expect(await owner.create(newOptions)).toEqual({ ok: true, credential: { id: "n" } });
        expect(events).toEqual(["login started", "login ended", "registration started"]);
    });

    it("starts within the call when no request waits, so a click's request reaches the browser", async () => {
        ceremonies.startAuthentication.mockResolvedValueOnce({ id: "a" });
        await owner.getAssertion(options);
        ceremonies.startAuthentication.mockImplementationOnce(answering("dialog", { id: "b" }));
        const cancel = vi.spyOn(WebAuthnAbortService, "cancelCeremony");
        const request = owner.getAssertion(options);
        // Before anything could yield.
        expect(events).toEqual(["dialog started"]);
        expect(await request).toEqual({ ok: true, credential: { id: "b" } });
        expect(cancel).not.toHaveBeenCalled();
        cancel.mockRestore();
    });

    it("waits only for the request of its own owner", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("login"));
        ceremonies.startRegistration.mockImplementationOnce(answering("registration", { id: "n" }));
        const login = owner.getAssertion(options);
        const cancel = vi.spyOn(WebAuthnAbortService, "cancelCeremony");
        expect(await new PasskeyCeremonies().create(newOptions)).toEqual({
            ok: true,
            credential: { id: "n" }
        });
        expect(cancel).not.toHaveBeenCalled();
        expect(events).toEqual(["login started", "registration started"]);
        cancel.mockRestore();
        owner.cancel();
        await login;
    });

    it("starts only the newest of the requests that wait for their turn", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("first"));
        ceremonies.startAuthentication.mockImplementationOnce(answering("next", { id: "n" }));
        void owner.getAssertion(options);
        const second = owner.getAssertion(options);
        const third = owner.getAssertion(options);
        expect(await second).toEqual({ ok: false, kind: "aborted", message: "" });
        expect(await third).toEqual({ ok: true, credential: { id: "n" } });
        // One request after the first: the third's.
        expect(events).toEqual(["first started", "first ended", "next started"]);
        expect(ceremonies.startAuthentication).toHaveBeenCalledTimes(2);
    });

    it("waits at most a few seconds for an aborted request that never ends", async () => {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
        vi.spyOn(console, "error").mockImplementation(() => {});
        // A browser that answers nothing, not even the abort.
        ceremonies.startAuthentication.mockImplementationOnce(() => {
            events.push("stuck started");
            return new Promise(() => {});
        });
        ceremonies.startAuthentication.mockImplementationOnce(answering("next", { id: "n" }));
        void owner.getAssertion(options);
        let second: unknown = null;
        void owner.getAssertion(options).then((result) => (second = result));
        await vi.advanceTimersByTimeAsync(ABORTED_REQUEST_WAIT_MS - 1);
        expect(second).toBeNull();
        await vi.advanceTimersByTimeAsync(1);
        expect(second).toEqual({
            ok: false,
            kind: "failed",
            message: "Der Passkey konnte nicht verwendet werden. Bitte versuche es noch einmal."
        });
        expect(ABORTED_REQUEST_WAIT_MS).toBeLessThanOrEqual(5_000);
        // The next request no longer waits for the stuck one.
        expect(await owner.getAssertion(options)).toEqual({ ok: true, credential: { id: "n" } });
        expect(events).toEqual(["stuck started", "next started"]);
        vi.useRealTimers();
    });

    it("cancel ends the waiting request, and one waiting for its turn never starts", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("first"));
        ceremonies.startAuthentication.mockImplementationOnce(answering("second", { id: "2" }));
        const first = owner.getAssertion(options);
        const second = owner.getAssertion(options);
        owner.cancel();
        expect(await first).toEqual({ ok: false, kind: "aborted", message: "" });
        expect(await second).toEqual({ ok: false, kind: "aborted", message: "" });
        expect(events).toEqual(["first started", "first ended"]);
    });
});

describe("leaving a page", () => {
    it("cancel ends the request that waits in the browser", async () => {
        const events: string[] = [];
        // A request as Chrome handles it: pending until aborted, and the abort is reported a
        // moment later.
        ceremonies.startAuthentication.mockReset();
        ceremonies.startAuthentication.mockImplementationOnce(() => {
            events.push("started");
            const signal = WebAuthnAbortService.createNewAbortSignal();
            return new Promise((_resolve, reject) => {
                signal.addEventListener("abort", () =>
                    setTimeout(() => {
                        events.push("ended");
                        reject(wrapped("AbortError", "ERROR_CEREMONY_ABORTED"));
                    }, 20)
                );
            });
        });
        const owner = new PasskeyCeremonies();
        const waiting = owner.getAssertion(requestOptions());
        owner.cancel();
        // Ended by the page itself: no hint.
        expect(await waiting).toEqual({ ok: false, kind: "aborted", message: "" });
        expect(events).toEqual(["started", "ended"]);
    });
});
