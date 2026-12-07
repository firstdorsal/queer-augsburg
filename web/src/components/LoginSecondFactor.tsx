import { Component } from "preact";
import { route } from "preact-router";
import type { AuthFailure } from "../api";
import type { MagicLinkVerifyResponseBody } from "../apiTypes/MagicLinkVerifyResponseBody";
import type { PasskeyRequestOptions } from "../apiTypes/PasskeyRequestOptions";
import type { SecondFactorBody } from "../apiTypes/SecondFactorBody";
import type { SecondFactorKind } from "../apiTypes/SecondFactorKind";
import {
    AUTH_POLICY,
    DEAD_LINK_CODES,
    forgetLinkToken,
    isTotpCode,
    NEEDS_BOARD_CODE,
    storeLinkToken,
    TOTP_CODE_MESSAGE
} from "../auth";
import { RememberedFocus } from "../focus";
import { PASSKEY_NOT_USED, passkeysSupported } from "../passkeys";
import { G } from "../types";
import { Button, CodeInput, Message } from "./ui";

/**
 * Codes after which this link logs in no more: only a new link helps, or (for a member without
 * login email) the board. The page that mounts the step shows them.
 */
export const LINK_ENDING_CODES: ReadonlyArray<AuthFailure["code"]> = [
    ...DEAD_LINK_CODES,
    NEEDS_BOARD_CODE
];

/**
 * The passkey step's ceremony is renewed this often, ahead of any tap, so that a tap asks the
 * browser at once: the server forgets a ceremony after `ceremony_lifetime_ms` (6 minutes),
 * counted from its start. The browser's own timeout runs only from the request.
 */
export const CEREMONY_RENEW_MS = 4 * 60_000;

/** After this long without an answer of the browser, the step says how to go on without it. */
export const PASSKEY_SILENT_MS = 15_000;

export const WAITING_FOR_PASSKEY = "Warte auf deinen Passkey …";

/** The way on without the passkey, by what else the account has. */
const wayOut = (withCode: boolean): string =>
    withCode
        ? "Du kannst auch den Code aus deiner Authenticator-App eingeben oder den Link in einem anderen Browser öffnen."
        : "Du kannst den Link auch in einem anderen Browser öffnen oder dich an den Vorstand wenden.";

/** For a browser that shows no passkey dialog: some never answer the request. */
export const noPasskeyDialogText = (withCode: boolean): string =>
    `Kein Fenster für den Passkey zu sehen? Manche Browser zeigen es nicht an. ${wayOut(withCode)}`;

/** In place of the button in a browser without WebAuthn, which never asked for a passkey. */
export const passkeysUnsupportedText = (withCode: boolean): string =>
    `Dieser Browser kann keine Passkeys verwenden. ${wayOut(withCode)}`;

/** A passkey dialog that ended without a passkey; a hint, not an error. */
export const passkeyNotUsedText = (withCode: boolean): string =>
    `${PASSKEY_NOT_USED} ${wayOut(withCode)}`;

/** A failed passkey request, with the way on. */
export const passkeyFailedText = (message: string, withCode: boolean): string =>
    `${message} ${wayOut(withCode)}`;

/** What the step asks for, by the account's second factors. */
export const stepIntro = (withPasskey: boolean, withCode: boolean): string =>
    withPasskey && withCode
        ? "mit deinem Passkey oder einem Code aus deiner Authenticator-App."
        : withPasskey
          ? "mit deinem Passkey."
          : "mit einem Code aus deiner Authenticator-App.";

export const WRONG_TRIES_HINT = `Nach ${AUTH_POLICY.second_factor_failures_per_link} falschen Versuchen brauchst du einen neuen Anmeldelink.`;

interface Ceremony {
    readonly id: string;
    readonly options: PasskeyRequestOptions;
    /** When it was fetched (`Date.now()`). */
    readonly at: number;
}

interface LoginSecondFactorProps {
    readonly g: G;
    /** The link's token. */
    readonly token: string;
    readonly email: string;
    /** The account's second factors, at least one. */
    readonly factors: ReadonlyArray<SecondFactorKind>;
    /** The link logged in. */
    readonly onVerified: (result: MagicLinkVerifyResponseBody) => void;
    /** An answer of `LINK_ENDING_CODES`: this link logs in no more. */
    readonly onLinkEnded: (failure: AuthFailure) => void;
}
interface LoginSecondFactorState {
    readonly code: string;
    /** A request to the server runs: the passkey step's start before a tap, or the login. */
    readonly busy: "start" | "passkey" | "code" | null;
    /** The browser asks for a passkey. */
    readonly waiting: boolean;
    /** It has asked for `PASSKEY_SILENT_MS` without an answer. */
    readonly silent: boolean;
    readonly problem: string | null;
    /** A hint that is no error: the passkey dialog ended without a passkey. */
    readonly notice: string | null;
}

/**
 * The second step of a login by link, for an account with a second factor: one of its passkeys
 * or a code of its Authenticator-App, either is enough. Mounted by /login/verify once the
 * member confirmed "Als … anmelden".
 */
export default class LoginSecondFactor extends Component<
    LoginSecondFactorProps,
    LoginSecondFactorState
> {
    state: LoginSecondFactorState = {
        code: "",
        busy: null,
        waiting: false,
        silent: false,
        problem: null,
        notice: null
    };

    private unmounted = false;
    /**
     * The passkey step's ceremony, fetched ahead so that a tap reaches the browser at once, and
     * renewed every `CEREMONY_RENEW_MS`. A request the browser ended leaves it usable; only the
     * server's answer to a passkey uses it up.
     */
    private ceremony: Ceremony | null = null;
    /** The ceremony on its way from the server. */
    private fetching: Promise<AuthFailure | { readonly ok: true }> | null = null;
    private renewTimer: ReturnType<typeof setTimeout> | undefined;
    /** Counts the browser's passkey requests: an answer to one that is no longer the latest
     * (a code was sent meanwhile, or another tap replaced it) is ignored. */
    private passkeyRun = 0;
    /** Whether the latest request waits for the browser. */
    private passkeyWaiting = false;
    /** A login with a second factor runs. */
    private verifying = false;
    /** The link logged in: nothing about the ceremony matters any more. */
    private done = false;
    /**
     * A renewal came while the ceremony was in use: the server's start deletes the link's
     * ceremony before, so it waits until the browser's request or the login ends without a
     * login.
     */
    private renewalDue = false;
    private silentTimer: ReturnType<typeof setTimeout> | undefined;
    /** The control that had the focus when a request began. */
    private focusBefore = new RememberedFocus();

    private withPasskey = () => this.props.factors.includes("Passkey");
    private withCode = () => this.props.factors.includes("Totp");

    componentDidMount = () => {
        this.unmounted = false;
        storeLinkToken(this.props.token);
        if (!this.withPasskeyButton()) return;
        document.addEventListener("visibilitychange", this.visibilityChanged);
        void this.renew();
    };

    componentDidUpdate = (
        _previousProps: LoginSecondFactorProps,
        previous: LoginSecondFactorState
    ) => {
        // The button is disabled while a request to the server runs, and Chrome then moves the
        // focus away; while the browser waits for a passkey it is usable.
        const busyEnded = previous.busy !== null && this.state.busy === null;
        const waitEnded = previous.waiting && !this.state.waiting && this.state.busy === null;
        if (!busyEnded && !waitEnded) return;
        this.focusBefore.restore();
        // The tap goes on (the browser waits now): its end gives the focus back once more.
        if (this.state.waiting) this.focusBefore.remember(this.base);
    };

    componentWillUnmount = () => {
        this.unmounted = true;
        clearTimeout(this.silentTimer);
        clearTimeout(this.renewTimer);
        document.removeEventListener("visibilitychange", this.visibilityChanged);
        // Logged in, a dead link or left: a reload must not bring this link back.
        forgetLinkToken();
        if (this.passkeyWaiting) this.props.g.passkeyCeremonies.cancel();
    };

    /** Fetches a ceremony, which replaces the one before when it is there, or joins the fetch
     * on its way. The next renewal is due `CEREMONY_RENEW_MS` after it. */
    private fetchCeremony = (): Promise<AuthFailure | { readonly ok: true }> => {
        const client = this.props.g.qaClient;
        if (!client) return Promise.resolve({ ok: true });
        if (this.fetching === null) {
            this.fetching = client.passkey_second_factor_start(this.props.token).then((start) => {
                this.fetching = null;
                if (!start.ok || this.unmounted || this.done) return start;
                this.ceremony = { id: start.ceremony_id, options: start.options, at: Date.now() };
                clearTimeout(this.renewTimer);
                this.renewTimer = setTimeout(this.renew, CEREMONY_RENEW_MS);
                return { ok: true as const };
            });
        }
        return this.fetching;
    };

    /**
     * A new ceremony for the next tap; the one before stays usable until it is there. Held
     * while the browser waits on the ceremony or a login runs (`renewalDue`). Silent unless the
     * link is dead: a tap without a usable ceremony fetches and says what failed.
     */
    private renew = async () => {
        if (this.unmounted || this.done) return;
        if (this.passkeyWaiting || this.verifying) {
            this.renewalDue = true;
            return;
        }
        this.renewalDue = false;
        const start = await this.fetchCeremony();
        // A login's own answer says what became of the link.
        if (this.unmounted || this.done || this.verifying) return;
        if (!start.ok && LINK_ENDING_CODES.includes(start.code)) this.props.onLinkEnded(start);
    };

    /** Runs a renewal that came while the ceremony was in use, once it no longer is. */
    private renewIfDue = () => {
        if (this.renewalDue) void this.renew();
    };

    /** Timers stand still in a hidden tab or on a sleeping device: renewed on return. */
    private visibilityChanged = () => {
        const ceremony = this.ceremony;
        if (document.visibilityState !== "visible" || ceremony === null) return;
        if (Date.now() - ceremony.at >= CEREMONY_RENEW_MS) void this.renew();
    };

    /** "Passkey verwenden": with a usable ceremony the browser is asked within the click. */
    private tap = () => {
        if (this.state.busy !== null) return;
        this.focusBefore.remember(this.base);
        const ceremony = this.ceremony;
        if (
            this.fetching === null &&
            ceremony !== null &&
            Date.now() - ceremony.at < CEREMONY_RENEW_MS
        ) {
            void this.askPasskey(ceremony);
            return;
        }
        // The renewal runs, or failed, or the server used the ceremony up just before.
        void this.fetchAndAskPasskey();
    };

    private fetchAndAskPasskey = async () => {
        this.setState({ busy: "start", problem: null, notice: null });
        const start = await this.fetchCeremony();
        if (this.unmounted) return;
        if (!start.ok) {
            if (LINK_ENDING_CODES.includes(start.code)) this.props.onLinkEnded(start);
            else this.setState({ busy: null, problem: start.message });
            return;
        }
        this.setState({ busy: null });
        if (this.ceremony !== null) void this.askPasskey(this.ceremony);
    };

    private askPasskey = async (ceremony: Ceremony) => {
        const run = ++this.passkeyRun;
        // First, before anything that could yield: the browser wants the click.
        const request = this.props.g.passkeyCeremonies.getAssertion(ceremony.options);
        this.passkeyWaiting = true;
        clearTimeout(this.silentTimer);
        this.silentTimer = setTimeout(() => {
            if (run === this.passkeyRun && this.passkeyWaiting) this.setState({ silent: true });
        }, PASSKEY_SILENT_MS);
        this.setState({ waiting: true, silent: false, problem: null, notice: null });
        const answer = await request;
        if (this.unmounted || run !== this.passkeyRun) return;
        this.passkeyWaiting = false;
        clearTimeout(this.silentTimer);
        if (answer.ok) {
            await this.verify({
                passkey: { ceremony_id: ceremony.id, credential: answer.credential }
            });
            return;
        }
        this.renewIfDue();
        if (answer.kind === "aborted") {
            // Ended by this page: nothing to say.
            this.setState({ waiting: false, silent: false });
            return;
        }
        // The browser ended it; the server never saw the ceremony, so the next tap uses it too.
        const withCode = this.withCode();
        this.setState({
            waiting: false,
            silent: false,
            problem:
                answer.kind === "cancelled" ? null : passkeyFailedText(answer.message, withCode),
            notice: answer.kind === "cancelled" ? passkeyNotUsedText(withCode) : null
        });
    };

    /** Ends a waiting passkey request; an answer that still comes is ignored. */
    private endPasskeyRequest = () => {
        if (!this.passkeyWaiting) return;
        this.passkeyRun++;
        this.passkeyWaiting = false;
        clearTimeout(this.silentTimer);
        this.props.g.passkeyCeremonies.cancel();
    };

    private submitCode = (event: Event) => {
        event.preventDefault();
        if (this.state.busy !== null) return;
        const { code } = this.state;
        if (!isTotpCode(code)) {
            this.setState({ problem: TOTP_CODE_MESSAGE, notice: null });
            return;
        }
        this.focusBefore.remember(this.base);
        this.endPasskeyRequest();
        void this.verify({ totp: code });
    };

    private verify = async (secondFactor: SecondFactorBody) => {
        const client = this.props.g.qaClient;
        if (!client) return;
        const byPasskey = "passkey" in secondFactor;
        this.verifying = true;
        this.setState({
            busy: byPasskey ? "passkey" : "code",
            waiting: false,
            silent: false,
            problem: null,
            notice: null
        });
        const result = await client.verify_magic_link(this.props.token, secondFactor);
        this.verifying = false;
        if (this.unmounted) return;
        if (result.ok) {
            // A renewal still on its way answers `link_used`, which must not show.
            this.done = true;
            clearTimeout(this.renewTimer);
            forgetLinkToken();
            this.props.onVerified(result);
            return;
        }
        if (LINK_ENDING_CODES.includes(result.code)) {
            this.props.onLinkEnded(result);
            return;
        }
        // The server took the ceremony whatever the outcome: the next tap needs a new one.
        if (byPasskey) {
            this.ceremony = null;
            void this.renew();
        } else {
            this.renewIfDue();
        }
        // Never a retry by itself: the member decides, with the field and the focus kept.
        this.setState({ busy: null, problem: result.message });
    };

    /** Whether the step has a passkey button: the account has passkeys and the browser can
     * use them. */
    private withPasskeyButton = () => this.withPasskey() && passkeysSupported();

    private renderPasskey = () => {
        const withCode = this.withCode();
        if (!passkeysSupported()) {
            // The focus target when there is no code field, which else is described by it.
            return (
                <p id="passkeys-unsupported" tabIndex={-1} data-step-start={!withCode || undefined}>
                    {passkeysUnsupportedText(withCode)}
                </p>
            );
        }
        const { busy, waiting, silent, notice } = this.state;
        const status = silent
            ? noPasskeyDialogText(withCode)
            : waiting
              ? WAITING_FOR_PASSKEY
              : notice;
        return (
            <>
                <div className="LoginActions">
                    {/* Usable while the browser waits: a second tap asks it again. */}
                    <Button
                        variant={withCode ? "default" : "primary"}
                        data-step-start
                        loading={busy === "start" || busy === "passkey"}
                        disabled={busy !== null}
                        onClick={this.tap}
                    >
                        Passkey verwenden
                    </Button>
                </div>
                {/* Always on the page: a live region inserted together with its text is not
                    reliably announced. */}
                <div role="status" className="LoginNotice">
                    {status && (
                        <Message showIcon type="info" role="none">
                            {status}
                        </Message>
                    )}
                </div>
            </>
        );
    };

    private renderCode = () => {
        const { code, busy } = this.state;
        return (
            <form className="LoginForm" noValidate onSubmit={this.submitCode}>
                <label htmlFor="login-code">Code aus der Authenticator-App</label>
                <CodeInput
                    id="login-code"
                    data-step-start={this.withPasskeyButton() ? undefined : true}
                    aria-describedby={
                        this.withPasskey() && !passkeysSupported()
                            ? "passkeys-unsupported login-code-hint"
                            : "login-code-hint"
                    }
                    value={code}
                    disabled={busy !== null}
                    onValueChange={(value) => this.setState({ code: value })}
                />
                <p id="login-code-hint" className="LoginHint">
                    {WRONG_TRIES_HINT}
                </p>
                <Button
                    type="submit"
                    variant="primary"
                    loading={busy === "code"}
                    disabled={busy !== null}
                >
                    Anmelden
                </Button>
            </form>
        );
    };

    render = () => {
        const { busy, problem } = this.state;
        const withPasskey = this.withPasskey();
        const withCode = this.withCode();
        return (
            <div className="LoginSecondFactor">
                <p>
                    Bestätige die Anmeldung als <b>{this.props.email}</b>{" "}
                    {stepIntro(withPasskey, withCode)}
                </p>
                {withPasskey && this.renderPasskey()}
                {this.withPasskeyButton() && withCode && <p className="LoginOr">oder</p>}
                {withCode && this.renderCode()}
                {problem && (
                    <Message showIcon type="error">
                        {problem}
                    </Message>
                )}
                <div className="LoginActions">
                    <Button disabled={busy !== null} onClick={() => route("/")}>
                        Abbrechen
                    </Button>
                </div>
            </div>
        );
    };
}
