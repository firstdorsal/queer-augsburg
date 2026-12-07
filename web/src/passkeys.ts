// The browser half of the passkey ceremonies. The server sends the WebAuthn options as JSON
// (only the `publicKey` part, typed and checked by src/passkeyOptions.ts) and takes the
// browser's answer as JSON; the conversion between JSON and the browser's binary API is
// @simplewebauthn/browser's job.
import {
    browserSupportsWebAuthn,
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

// For `getAssertion`, which the second step of the login calls; that step adds the way out
// the account has (the code, another browser, the board).
const LOGIN_FAILED = "Der Passkey konnte nicht verwendet werden. Bitte versuche es noch einmal.";
const REGISTER_FAILED =
    "Der Passkey konnte nicht eingerichtet werden. Bitte versuche es noch einmal.";
/** The authenticator already holds a passkey of this account (one of `excludeCredentials`). */
export const PASSKEY_ALREADY_ON_DEVICE =
    "Auf diesem Gerät ist schon ein Passkey für dein Konto eingerichtet.";

/** A login dialog ended without a passkey (`cancelled`); a hint, not an error. The second step
 * of the login shows it with the way out the account has. */
export const PASSKEY_NOT_USED = "Kein Passkey verwendet. Versuche es noch einmal.";
/** A registration dialog ended without a passkey (`cancelled`); a hint, not an error. */
export const PASSKEY_NOT_CREATED = "Kein Passkey eingerichtet. Versuche es noch einmal.";

/**
 * What a ceremony error means for the member. Browsers report a closed dialog, a timeout,
 * "no passkey for this site", a request without a recent click (WebKit) and a request the
 * permissions-policy forbids all as NotAllowedError (on purpose, so a page cannot tell the
 * first three apart); SimpleWebAuthn keeps that name on its wrapper. Not every one of them is
 * the member's doing, so a ceremony started by a button says that nothing happened
 * (`PASSKEY_NOT_USED`, `PASSKEY_NOT_CREATED`).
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

/**
 * How long a new request waits for an aborted one to end. Measured on the owner's phone, an
 * aborted request ended after 7 to 11 ms; 3 s leaves a slow device ample time and is still a
 * short wait after a tap. One that has not ended by then is held by a browser that does not
 * answer at all: the new request fails (the caller names the way out) instead of waiting for
 * ever, and the request after it no longer waits for that one.
 */
export const ABORTED_REQUEST_WAIT_MS = 3_000;

/**
 * The browser's passkey requests, each in a dialog of the browser, one at a time: Chrome refuses
 * a new request ("OperationError: A request is already pending") until an aborted one has
 * really ended, and the abort SimpleWebAuthn sends for a new ceremony does not wait for that.
 * A request in the second step of the login waits as long as the browser shows no dialog (some
 * never answer), so a second tap, or a registration on /ich right after leaving the login, ends
 * the waiting request and waits for it first. App makes one for the whole page and hands it to
 * the components in `G`.
 */
export class PasskeyCeremonies {
    /** The request that runs or waits for its turn; settles, never rejects. */
    private running: Promise<void> | null = null;
    /** Counts requests and cancels: a request whose turn came after a newer one never starts. */
    private generation = 0;

    /**
     * Starts `request` once the one before it has ended. When none runs it starts without
     * yielding, so a request made in a click handler reaches the browser within the click.
     */
    private run = async <T>(
        request: () => Promise<T>,
        failedMessage: string
    ): Promise<PasskeyResult<T>> => {
        const before = this.running;
        const generation = ++this.generation;
        let ended = () => {};
        const mine = new Promise<void>((resolve) => (ended = resolve));
        this.running = mine;
        try {
            if (before !== null) {
                WebAuthnAbortService.cancelCeremony();
                let timer: ReturnType<typeof setTimeout> | undefined;
                const ended = await Promise.race([
                    before.then(() => true),
                    new Promise<false>((resolve) => {
                        timer = setTimeout(() => resolve(false), ABORTED_REQUEST_WAIT_MS);
                    })
                ]);
                clearTimeout(timer);
                // A newer request or a cancel came while this one waited for its turn.
                if (generation !== this.generation)
                    return { ok: false, kind: "aborted", message: "" };
                if (!ended) {
                    console.error("an aborted passkey request did not end");
                    return { ok: false, kind: "failed", message: failedMessage };
                }
            }
            return { ok: true, credential: await request() };
        } catch (error) {
            return failure(error, failedMessage);
        } finally {
            ended();
            if (this.running === mine) this.running = null;
        }
    };

    /** Asks the browser for an assertion by one of the passkeys the options name. The second
     * step of the login calls it. */
    getAssertion = (
        options: PasskeyRequestOptions
    ): Promise<PasskeyResult<AuthenticationResponseJSON>> =>
        this.run(() => startAuthentication({ optionsJSON: options }), LOGIN_FAILED);

    create = (options: PasskeyCreationOptions): Promise<PasskeyResult<RegistrationResponseJSON>> =>
        this.run(() => startRegistration({ optionsJSON: options }), REGISTER_FAILED);

    /** Ends a running request, and one that waits for its turn, e.g. when the page is left. */
    cancel = (): void => {
        this.generation++;
        WebAuthnAbortService.cancelCeremony();
    };
}
