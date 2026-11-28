import type { AuthenticationResponseJSON } from "@simplewebauthn/browser";
import { Component } from "preact";
import { route } from "preact-router";
import type { AccountState } from "../api";
import {
    AUTH_POLICY,
    INVALID_EMAIL_MESSAGE,
    isIosHomeScreenApp,
    isValidRedirect,
    loginNotLoadedMessage,
    minutesText,
    safeRedirect
} from "../auth";
import { Button, Input, Loader, Message } from "../components/ui";
import { RememberedFocus } from "../focus";
import { PASSKEY_NOT_USED, passkeyAutofillSupported, passkeysSupported } from "../passkeys";
import { G } from "../types";

/**
 * The server sends one link per address and client in this time at most (a second request is
 * dropped).
 */
const RESEND_WAIT_MS = AUTH_POLICY.magic_link_cooldown_ms;
/**
 * A waiting autofill request is renewed this often: before the server forgets its ceremony
 * (`ceremony_lifetime_ms`, pinned by the tests) and before the 300 s timeout of the options,
 * which some browsers apply to it too. One ceremony per 4 minutes is nothing against the
 * per-IP budget.
 */
export const AUTOFILL_RENEW_MS = 4 * 60_000;
/**
 * An autofill request the browser ended by itself (NotAllowedError) is started again, unless it
 * ended this soon: then the browser refuses it, and restarts would only use up the budget.
 */
export const AUTOFILL_MIN_LIFE_MS = 30_000;
/** When the renewal is due while a link is being sent, it is tried again this much later… */
const AUTOFILL_RENEW_BUSY_MS = 5_000;
/** …and this much later when the server did not start the new ceremony (e.g. 429). */
const AUTOFILL_RENEW_FAILED_MS = 60_000;
/** An autofill passkey chosen after its ceremony ended (a sleeping device): choose again. */
const AUTOFILL_CHOOSE_AGAIN =
    "Die Anmeldung mit dem Passkey hat zu lange gedauert. Bitte wähle ihn noch einmal.";

interface LoginProps {
    readonly g: G;
    readonly path?: string;
    /** Loads the account after the session cookie is set. */
    readonly onLogin: () => Promise<AccountState>;
}
interface LoginState {
    readonly email: string;
    /** The address the last link went to; set, the page shows the "sent" step. */
    readonly sentTo: string | null;
    readonly busy: "link" | "passkey" | null;
    readonly problem: string | null;
    /** A hint that is no error, e.g. a passkey dialog that ended without a passkey. */
    readonly notice: string | null;
    /** When "Neuen Link senden" works again (ms). */
    readonly resendAt: number;
    readonly now: number;
}

export default class Login extends Component<LoginProps, LoginState> {
    state: LoginState = {
        email: "",
        sentTo: null,
        busy: null,
        problem: null,
        notice: null,
        resendAt: 0,
        now: Date.now()
    };

    private unmounted = false;
    /** Set once the login succeeded, so the page does not route twice. */
    private leaving = false;
    /** The autofill is started when the form first shows, then renewed (`AUTOFILL_RENEW_MS`)
     * and started again after an attempt that did not log in. */
    private autofillStarted = false;
    /** Counts the autofill runs; a run that is no longer the latest ends without a word. */
    private autofillRun = 0;
    /** When the waiting autofill request started; null while none waits. */
    private autofillSince: number | null = null;
    /** The browser has no autofill for passkeys or refuses the request: not tried again. */
    private autofillOff = false;
    private autofillTimer: ReturnType<typeof setTimeout> | undefined;
    /** Counts down to "Neuen Link senden" while the "sent" step shows. */
    private ticker: ReturnType<typeof setInterval> | undefined;
    /** The "sent" text, focused when it replaces the form (the focused button is gone). */
    private sentText: HTMLParagraphElement | null = null;
    private emailInput: HTMLInputElement | null = null;
    /** The element to focus after the next render, when the focused one was replaced. */
    private focusNext: "sent" | "email" | null = null;
    /** The control that had the focus when a request began: a button, or the email field for
     * Enter and the autofill. */
    private focusBeforeBusy = new RememberedFocus();

    componentDidMount = () => {
        document.addEventListener("visibilitychange", this.visibilityChanged);
        this.update();
    };

    componentDidUpdate = (_previousProps: LoginProps, previous: LoginState) => {
        const focus = this.focusNext;
        this.focusNext = null;
        if (focus !== null) this.focusBeforeBusy.forget();
        if (focus === "sent") this.sentText?.focus();
        if (focus === "email") this.emailInput?.focus();
        if (previous.busy !== null && this.state.busy === null && !this.leaving) {
            this.focusBeforeBusy.restore();
        }
        this.update();
    };

    componentWillUnmount = () => {
        this.unmounted = true;
        clearInterval(this.ticker);
        clearTimeout(this.autofillTimer);
        document.removeEventListener("visibilitychange", this.visibilityChanged);
        this.autofillRun++;
        // Ends a waiting autofill request or a passkey dialog of this page (no other page runs
        // a ceremony while this one is shown).
        this.props.g.passkeyCeremonies.cancel();
    };

    /** Remembers the focused control when the page becomes busy (not again while it is). */
    private rememberFocus = () => {
        if (this.state.busy === null) this.focusBeforeBusy.remember(this.base);
    };

    private update = () => {
        const { loggedIn } = this.props.g;
        if (loggedIn === true && !this.leaving) {
            this.leaving = true;
            route(this.target(), true);
        } else if (loggedIn === false && !this.autofillStarted) {
            // Only now is the email field (the autofill's anchor) on the page.
            this.autofillStarted = true;
            this.startAutofill();
        }
    };

    /** `redirect_to` of the address, when valid; `rid` of old links is ignored. */
    private requestedTarget = (): string | null => {
        const raw = new URLSearchParams(window.location.search).get("redirect_to");
        return raw !== null && isValidRedirect(raw) ? raw : null;
    };

    private target = () => safeRedirect(this.requestedTarget());

    /** After the server's yes: goes on once the account loads, says why not otherwise. */
    private loggedIn = async () => {
        this.leaving = true;
        const account = await this.props.onLogin();
        if (this.unmounted) return;
        if (account === "loggedIn") {
            route(this.target(), true);
            return;
        }
        this.leaving = false;
        this.setState(
            { busy: null, problem: loginNotLoadedMessage(account, false) },
            this.startAutofill
        );
    };

    private sendLink = async (event?: Event) => {
        event?.preventDefault();
        const client = this.props.g.qaClient;
        const email = this.state.email.trim();
        if (!client || this.state.busy) return;
        if (email === "") {
            this.setState({ problem: INVALID_EMAIL_MESSAGE });
            return;
        }
        // An autofill start still on its way must not ask the browser once the link is sent:
        // the "sent" step has no email field, and the request would fail with a passkey error.
        this.autofillRun++;
        this.rememberFocus();
        this.setState({ busy: "link", problem: null, notice: null });
        const result = await client.request_magic_link(email, this.requestedTarget());
        if (this.unmounted) return;
        if (result.ok) {
            const now = Date.now();
            // Also after "Neuen Link senden", which then waits a minute, disabled.
            this.focusNext = "sent";
            this.setState({ busy: null, sentTo: email, resendAt: now + RESEND_WAIT_MS, now });
            if (this.ticker === undefined) {
                this.ticker = setInterval(() => this.setState({ now: Date.now() }), 1_000);
            }
        } else {
            const now = Date.now();
            // A waiting autofill request keeps waiting; only a dropped start is made again.
            this.setState(
                {
                    busy: null,
                    problem: result.message,
                    resendAt:
                        result.retryAfter === null
                            ? this.state.resendAt
                            : now + result.retryAfter * 1_000,
                    now
                },
                this.autofillSince === null ? this.startAutofill : undefined
            );
        }
    };

    /**
     * Conditional UI: the browser offers the site's passkeys in the email field's autofill.
     * Waits for a choice as long as the form shows, renewed every `AUTOFILL_RENEW_MS`; a
     * newer run or a dialog ceremony replaces it. Without a word: the autofill is an extra,
     * link and passkey button still say what is wrong.
     */
    private startAutofill = async () => {
        const client = this.props.g.qaClient;
        if (!client || this.autofillOff || this.leaving || this.unmounted) return;
        if (this.state.busy !== null || this.state.sentTo !== null) return;
        const run = ++this.autofillRun;
        clearTimeout(this.autofillTimer);
        if (!(await passkeyAutofillSupported())) {
            this.autofillOff = true;
            return;
        }
        if (run !== this.autofillRun || this.unmounted) return;
        const start = await client.passkey_login_start(null);
        // A dialog or a newer run that started meanwhile must not be replaced by this one.
        if (run !== this.autofillRun || this.unmounted) return;
        if (!start.ok) {
            // A renewal that failed: the older request waits on, its renewal is tried later.
            if (this.autofillSince !== null) {
                this.autofillTimer = setTimeout(this.renewAutofill, AUTOFILL_RENEW_FAILED_MS);
            }
            return;
        }
        const startedAt = Date.now();
        // Replaces the request of an older run, if one still waits.
        const request = this.props.g.passkeyCeremonies.getAssertion(start.options, true);
        this.autofillSince = startedAt;
        this.autofillTimer = setTimeout(this.renewAutofill, AUTOFILL_RENEW_MS);
        const assertion = await request;
        if (this.unmounted) return;
        if (assertion.ok) {
            // Chosen just before a renewal replaced it: its ceremony still counts.
            if (this.leaving || this.state.busy !== null) return;
            this.autofillRun++;
            this.autofillSince = null;
            clearTimeout(this.autofillTimer);
            await this.finishPasskey(start.ceremony_id, assertion.credential, true);
            return;
        }
        if (run !== this.autofillRun) return;
        this.autofillSince = null;
        clearTimeout(this.autofillTimer);
        if (assertion.kind === "aborted") return;
        if (assertion.kind === "cancelled") {
            // Ended by the browser (its timeout, or it refuses the request), not by a choice.
            if (Date.now() - startedAt >= AUTOFILL_MIN_LIFE_MS) this.startAutofill();
            else this.autofillOff = true;
            return;
        }
        this.setState({ problem: assertion.message });
    };

    /** A fresh ceremony for the waiting autofill request, before the old one runs out. */
    private renewAutofill = () => {
        if (this.autofillSince === null || this.unmounted) return;
        // Hidden: renewed when the page shows again (`visibilityChanged`); the "sent" step has
        // no email field to offer passkeys in, "Andere Adresse verwenden" starts it again.
        if (document.visibilityState === "hidden" || this.state.sentTo !== null) return;
        if (this.state.busy !== null) {
            this.autofillTimer = setTimeout(this.renewAutofill, AUTOFILL_RENEW_BUSY_MS);
            return;
        }
        this.startAutofill();
    };

    /** Timers stand still in a hidden tab or on a sleeping device; catches up on return. */
    private visibilityChanged = () => {
        if (document.visibilityState !== "visible" || this.autofillSince === null) return;
        if (Date.now() - this.autofillSince >= AUTOFILL_RENEW_MS) this.renewAutofill();
    };

    private loginWithPasskey = async () => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        const email = this.state.email.trim();
        // An autofill start still on its way must not replace the dialog.
        this.autofillRun++;
        this.rememberFocus();
        this.setState({ busy: "passkey", problem: null, notice: null });
        const start = await client.passkey_login_start(email === "" ? null : email);
        if (this.unmounted) return;
        if (!start.ok) {
            // A waiting autofill request keeps waiting; only a dropped start is made again.
            this.setState(
                { busy: null, problem: start.message },
                this.autofillSince === null ? this.startAutofill : undefined
            );
            return;
        }
        // Ends a waiting autofill request first; it is started again when this one does not
        // log in.
        this.autofillSince = null;
        clearTimeout(this.autofillTimer);
        const assertion = await this.props.g.passkeyCeremonies.getAssertion(start.options, false);
        if (this.unmounted) return;
        if (!assertion.ok) {
            // A dialog that ended without a passkey need not be the member's doing (WebKit
            // without a recent click, a blocked permission), so it says that nothing happened.
            const { kind, message } = assertion;
            this.setState(
                {
                    busy: null,
                    problem: kind === "exists" || kind === "failed" ? message : null,
                    notice: kind === "cancelled" ? PASSKEY_NOT_USED : null
                },
                this.startAutofill
            );
            return;
        }
        await this.finishPasskey(start.ceremony_id, assertion.credential, false);
    };

    private finishPasskey = async (
        ceremonyId: string,
        credential: AuthenticationResponseJSON,
        fromAutofill: boolean
    ) => {
        const client = this.props.g.qaClient;
        if (!client) return;
        // From the autofill, the email field had the focus.
        this.rememberFocus();
        this.setState({ busy: "passkey", problem: null, notice: null });
        const result = await client.passkey_login_finish(ceremonyId, credential);
        if (this.unmounted) return;
        if (result.ok) {
            await this.loggedIn();
            return;
        }
        // The autofill is renewed before its ceremony runs out, but timers stand still on a
        // sleeping device: a passkey chosen too late is asked for once more.
        const late = fromAutofill && result.code === "ceremony_invalid";
        this.setState(
            {
                busy: null,
                problem: late ? null : result.message,
                notice: late ? AUTOFILL_CHOOSE_AGAIN : null
            },
            this.startAutofill
        );
    };

    private otherAddress = () => {
        clearInterval(this.ticker);
        this.ticker = undefined;
        this.focusNext = "email";
        this.setState({ sentTo: null, problem: null, notice: null }, this.startAutofill);
    };

    private keepSentText = (element: HTMLParagraphElement | null) => {
        this.sentText = element;
    };

    private keepEmailInput = (element: HTMLInputElement | null) => {
        this.emailInput = element;
    };

    /** Always on the page with the passkey button: a live region inserted together with its
     * text is not reliably announced. Notices come only from passkeys. */
    private renderNotice = () => {
        const { notice } = this.state;
        return (
            <div role="status" className="LoginNotice">
                {notice && (
                    <Message showIcon type="info" role="none">
                        {notice}
                    </Message>
                )}
            </div>
        );
    };

    private renderSent = (sentTo: string) => {
        const { busy, problem, resendAt, now } = this.state;
        const wait = Math.ceil((resendAt - now) / 1_000);
        return (
            <>
                <p role="status" tabIndex={-1} ref={this.keepSentText} className="LoginSent">
                    Wir haben dir einen Link an <b>{sentTo}</b> geschickt. Er gilt{" "}
                    {minutesText(AUTH_POLICY.magic_link_lifetime_ms, "eine Minute")}. Falls nichts
                    ankommt, schau im Spam-Ordner nach oder fordere nach{" "}
                    {minutesText(RESEND_WAIT_MS, "einer Minute")} einen neuen an.
                </p>
                {problem && (
                    <Message showIcon type="error">
                        {problem}
                    </Message>
                )}
                <div className="LoginActions">
                    <Button
                        loading={busy === "link"}
                        disabled={busy !== null || wait > 0}
                        onClick={() => this.sendLink()}
                    >
                        {wait > 0 ? `Neuen Link senden (in ${wait} s)` : "Neuen Link senden"}
                    </Button>
                    <Button variant="link" disabled={busy !== null} onClick={this.otherAddress}>
                        Andere Adresse verwenden
                    </Button>
                </div>
            </>
        );
    };

    private renderForm = () => {
        const { email, busy, problem } = this.state;
        return (
            <>
                <form className="LoginForm" onSubmit={this.sendLink} noValidate>
                    <label htmlFor="login-email">E-Mail-Adresse</label>
                    <Input
                        id="login-email"
                        type="email"
                        name="email"
                        // "webauthn" lets the browser offer passkeys here (conditional UI).
                        autoComplete="username webauthn"
                        inputMode="email"
                        ref={this.keepEmailInput}
                        value={email}
                        disabled={busy !== null}
                        onValueChange={(value) => this.setState({ email: value })}
                    />
                    {problem && (
                        <Message showIcon type="error">
                            {problem}
                        </Message>
                    )}
                    <Button
                        type="submit"
                        variant="primary"
                        loading={busy === "link"}
                        disabled={busy !== null}
                    >
                        Anmeldelink senden
                    </Button>
                </form>
                {passkeysSupported() && (
                    <div className="LoginPasskey">
                        <p className="LoginOr">oder</p>
                        <Button
                            loading={busy === "passkey"}
                            disabled={busy !== null}
                            onClick={this.loginWithPasskey}
                        >
                            Mit Passkey anmelden
                        </Button>
                        {this.renderNotice()}
                        {/* One live region, so "Warte auf deinen Passkey …" is announced. */}
                        <p className="LoginHint" role="status">
                            {busy === "passkey"
                                ? "Warte auf deinen Passkey …"
                                : "Mit leerem Feld wählst du einen gespeicherten Passkey, mit E-Mail-Adresse auch einen Sicherheitsschlüssel."}
                        </p>
                    </div>
                )}
            </>
        );
    };

    render = () => {
        const { g } = this.props;
        if (g.qaClient === null || g.loggedIn !== false) {
            return (
                <div className="Login Pad">
                    <Loader content="Lädt…" />
                </div>
            );
        }
        const { sentTo } = this.state;
        return (
            <div className="Login Pad">
                <h1>Anmelden</h1>
                {isIosHomeScreenApp() && (
                    <Message showIcon type="info">
                        Der Link öffnet sich in Safari. Um dich hier in der App anzumelden, melde
                        dich in Safari an, richte unter „Ich“ einen Passkey ein und melde dich hier
                        mit dem Passkey an.
                    </Message>
                )}
                {sentTo === null ? this.renderForm() : this.renderSent(sentTo)}
            </div>
        );
    };
}
