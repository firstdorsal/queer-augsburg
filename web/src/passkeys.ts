// The browser half of the passkey ceremonies. The server sends the WebAuthn options as JSON
// (only the `publicKey` part, typed and checked by src/passkeyOptions.ts) and takes the
// browser's answer as JSON; the conversion between JSON and the browser's binary API is
// @simplewebauthn/browser's job.
import {
    browserSupportsWebAuthn,
    browserSupportsWebAuthnAutofill,
    startAuthentication,
    startRegistration,
    WebAuthnAbortService,
    type AuthenticationResponseJSON,
    type RegistrationResponseJSON
} from "@simplewebauthn/browser";
import type { PasskeyCreationOptions } from "./apiTypes/PasskeyCreationOptions";
import type { PasskeyRequestOptions } from "./apiTypes/PasskeyRequestOptions";

/**
 * aborted: this page ended the request (another ceremony replaced it, or the page was left);
 * nothing to show. cancelled: the browser ended it with NotAllowedError, see `passkeyFailure`.
 * exists: the authenticator already holds a passkey of this account.
 */
export type PasskeyFailure = "aborted" | "cancelled" | "exists" | "failed";

export type PasskeyResult<T> =
    | { readonly ok: true; readonly credential: T }
    | { readonly ok: false; readonly kind: PasskeyFailure; readonly message: string };

const LOGIN_FAILED =
    "Der Passkey konnte nicht verwendet werden. Bitte versuche es noch einmal oder melde dich mit einem Link per E-Mail an.";
const REGISTER_FAILED =
    "Der Passkey konnte nicht eingerichtet werden. Bitte versuche es noch einmal.";
/** The authenticator already holds a passkey of this account (one of `excludeCredentials`). */
export const PASSKEY_ALREADY_ON_DEVICE =
    "Auf diesem Gerät ist schon ein Passkey für dein Konto eingerichtet.";

/** A login dialog ended without a passkey (`cancelled`); a hint, not an error. */
export const PASSKEY_NOT_USED =
    "Kein Passkey verwendet. Versuche es noch einmal oder melde dich mit einem Link an.";
/** A registration dialog ended without a passkey (`cancelled`); a hint, not an error. */
export const PASSKEY_NOT_CREATED = "Kein Passkey eingerichtet. Versuche es noch einmal.";

/**
 * What a ceremony error means for the member. Browsers report a closed dialog, a timeout,
 * "no passkey for this site", a request without a recent click (WebKit) and a request the
 * permissions-policy forbids all as NotAllowedError (on purpose, so a page cannot tell the
 * first three apart); SimpleWebAuthn keeps that name on its wrapper. Not every one of them is
 * the member's doing, so a ceremony started by a button says that nothing happened
 * (`PASSKEY_NOT_USED`, `PASSKEY_NOT_CREATED`); only the autofill stays silent.
 */
export const passkeyFailure = (error: unknown): PasskeyFailure => {
    const { name, code } = (error ?? {}) as { name?: unknown; code?: unknown };
    if (code === "ERROR_CEREMONY_ABORTED") return "aborted";
    if (name === "NotAllowedError") return "cancelled";
    if (code === "ERROR_AUTHENTICATOR_PREVIOUSLY_REGISTERED") return "exists";
    return "failed";
};

const failure = (error: unknown, failedMessage: string) => {
    const kind = passkeyFailure(error);
    if (kind === "failed") console.error("passkey ceremony failed:", error);
    // Only for `exists` and `failed`: the caller decides whether `cancelled` gets a hint.
    const message =
        kind === "exists" ? PASSKEY_ALREADY_ON_DEVICE : kind === "failed" ? failedMessage : "";
    return { ok: false as const, kind, message };
};

export const passkeysSupported = (): boolean => browserSupportsWebAuthn();

/** Passkeys offered in the email field's autofill (conditional mediation). */
export const passkeyAutofillSupported = (): Promise<boolean> =>
    browserSupportsWebAuthnAutofill().catch(() => false);

/**
 * The browser's passkey requests. One browser request at a time: Chrome refuses a new one
 * ("OperationError: A request is already pending") until a waiting autofill request has really
 * ended, and the abort signal SimpleWebAuthn sends for a new ceremony does not wait for that.
 * So a dialog ceremony ends the autofill request and waits for it first. App makes one for the
 * whole page and hands it to the components in `G`: a passkey dialog on /ich then also waits
 * for an autofill request that the login page ended just before.
 */
export class PasskeyCeremonies {
    /** The autofill request while it waits for a choice; settles, never rejects. */
    private waitingAutofill: Promise<void> | null = null;

    /**
     * Ends the waiting autofill request and returns it. Null when none waits: the caller then
     * starts its request without yielding, so an autofill request is registered before
     * anything else runs.
     */
    private endWaitingAutofill = (): Promise<void> | null => {
        const waiting = this.waitingAutofill;
        if (waiting === null) return null;
        WebAuthnAbortService.cancelCeremony();
        return waiting;
    };

    /**
     * Asks the browser for an assertion. With `autofill` the browser offers the passkeys in
     * the autofill of the input with `autocomplete="… webauthn"` instead of opening a dialog;
     * that request stays open until a passkey is chosen or another ceremony starts.
     */
    getAssertion = async (
        options: PasskeyRequestOptions,
        autofill: boolean
    ): Promise<PasskeyResult<AuthenticationResponseJSON>> => {
        const ending = this.endWaitingAutofill();
        if (ending !== null) await ending;
        const request = startAuthentication({
            optionsJSON: options,
            useBrowserAutofill: autofill
        });
        if (autofill) {
            const settled = request.then(
                () => undefined,
                () => undefined
            );
            this.waitingAutofill = settled;
            settled.then(() => {
                if (this.waitingAutofill === settled) this.waitingAutofill = null;
            });
        }
        try {
            return { ok: true, credential: await request };
        } catch (error) {
            return failure(error, LOGIN_FAILED);
        }
    };

    create = async (
        options: PasskeyCreationOptions
    ): Promise<PasskeyResult<RegistrationResponseJSON>> => {
        const ending = this.endWaitingAutofill();
        if (ending !== null) await ending;
        try {
            const credential = await startRegistration({
                optionsJSON: options
            });
            return { ok: true, credential };
        } catch (error) {
            return failure(error, REGISTER_FAILED);
        }
    };

    /** Ends a running ceremony, e.g. the autofill request when the page is left. */
    cancel = (): void => WebAuthnAbortService.cancelCeremony();
}
