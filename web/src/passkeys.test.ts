import {
    WebAuthnAbortService,
    WebAuthnError,
    type WebAuthnErrorCode
} from "@simplewebauthn/browser";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PASSKEY_ALREADY_ON_DEVICE, PasskeyCeremonies, passkeyFailure } from "./passkeys";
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
        ["autofill without input", new Error('No <input> with "webauthn" …')],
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

    it("hands the server's options on unchanged", async () => {
        const credential = { id: "abc", type: "public-key" };
        ceremonies.startAuthentication.mockResolvedValue(credential);
        expect(await owner.getAssertion(options, true)).toEqual({ ok: true, credential });
        expect(ceremonies.startAuthentication).toHaveBeenCalledWith({
            optionsJSON: options,
            useBrowserAutofill: true
        });
        await owner.getAssertion(options, false);
        expect(ceremonies.startAuthentication).toHaveBeenLastCalledWith({
            optionsJSON: options,
            useBrowserAutofill: false
        });
    });

    it("leaves the text of a cancel to the caller", async () => {
        ceremonies.startAuthentication.mockRejectedValue(
            wrapped("NotAllowedError", "ERROR_PASSTHROUGH_SEE_CAUSE_PROPERTY")
        );
        expect(await owner.getAssertion(options, false)).toEqual({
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
        const result = await owner.getAssertion(options, false);
        expect(result.ok).toBe(false);
        expect(!result.ok && result.kind).toBe("failed");
        expect(!result.ok && result.message).toMatch(/Link per E-Mail/);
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

    beforeEach(() => {
        owner = new PasskeyCeremonies();
        events.length = 0;
        ceremonies.startAuthentication.mockReset();
        ceremonies.startRegistration.mockReset();
    });

    it("ends a waiting autofill request before a dialog starts", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("autofill"));
        ceremonies.startAuthentication.mockImplementationOnce(() => {
            events.push("dialog started");
            return Promise.resolve({ id: "x" });
        });
        const autofill = owner.getAssertion(options, true);
        const dialog = await owner.getAssertion(options, false);
        expect(dialog).toEqual({ ok: true, credential: { id: "x" } });
        expect(events).toEqual(["autofill started", "autofill ended", "dialog started"]);
        // The login page ended the autofill request itself: no hint, no restart.
        expect(await autofill).toMatchObject({ ok: false, kind: "aborted", message: "" });
    });

    it("also before a registration", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("autofill"));
        ceremonies.startRegistration.mockImplementationOnce(() => {
            events.push("registration started");
            return Promise.resolve({ id: "new" });
        });
        void owner.getAssertion(options, true);
        expect(await owner.create(newOptions)).toEqual({ ok: true, credential: { id: "new" } });
        expect(events).toEqual(["autofill started", "autofill ended", "registration started"]);
    });

    it("starts at once when no autofill request waits", async () => {
        ceremonies.startAuthentication.mockResolvedValueOnce({ id: "a" });
        await owner.getAssertion(options, true);
        ceremonies.startAuthentication.mockImplementationOnce(() => {
            events.push("dialog started");
            return Promise.resolve({ id: "b" });
        });
        const cancel = vi.spyOn(WebAuthnAbortService, "cancelCeremony");
        expect(await owner.getAssertion(options, false)).toEqual({
            ok: true,
            credential: { id: "b" }
        });
        expect(cancel).not.toHaveBeenCalled();
        expect(events).toEqual(["dialog started"]);
        cancel.mockRestore();
    });

    it("waits only for the autofill request of its own owner", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("autofill"));
        ceremonies.startRegistration.mockImplementationOnce(() => {
            events.push("registration started");
            return Promise.resolve({ id: "new" });
        });
        const autofill = owner.getAssertion(options, true);
        const cancel = vi.spyOn(WebAuthnAbortService, "cancelCeremony");
        expect(await new PasskeyCeremonies().create(newOptions)).toEqual({
            ok: true,
            credential: { id: "new" }
        });
        expect(cancel).not.toHaveBeenCalled();
        expect(events).toEqual(["autofill started", "registration started"]);
        cancel.mockRestore();
        owner.cancel();
        await autofill;
    });

    it("cancel ends the waiting autofill request", async () => {
        ceremonies.startAuthentication.mockImplementationOnce(browserRequest("autofill"));
        const autofill = owner.getAssertion(options, true);
        owner.cancel();
        expect(await autofill).toMatchObject({ ok: false, kind: "aborted" });
        expect(events).toEqual(["autofill started", "autofill ended"]);
    });
});
