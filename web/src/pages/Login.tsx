import { Component } from "preact";
import { route } from "preact-router";
import {
    AUTH_POLICY,
    INVALID_EMAIL_MESSAGE,
    isIosHomeScreenApp,
    isValidRedirect,
    minutesText,
    safeRedirect
} from "../auth";
import { Button, Input, Loader, Message } from "../components/ui";
import { RememberedFocus } from "../focus";
import { G } from "../types";

/**
 * The server sends one link per address and client in this time at most (a second request is
 * dropped).
 */
const RESEND_WAIT_MS = AUTH_POLICY.magic_link_cooldown_ms;

interface LoginProps {
    readonly g: G;
    readonly path?: string;
}
interface LoginState {
    readonly email: string;
    /** The address the last link went to; set, the page shows the "sent" step. */
    readonly sentTo: string | null;
    /** A link is being requested. */
    readonly busy: boolean;
    readonly problem: string | null;
    /** When "Neuen Link senden" works again (ms). */
    readonly resendAt: number;
    readonly now: number;
}

export default class Login extends Component<LoginProps, LoginState> {
    state: LoginState = {
        email: "",
        sentTo: null,
        busy: false,
        problem: null,
        resendAt: 0,
        now: Date.now()
    };

    private unmounted = false;
    /** Set once the page routes on for a member who is logged in, so it does not route twice. */
    private leaving = false;
    /** Counts down to "Neuen Link senden" while the "sent" step shows. */
    private ticker: ReturnType<typeof setInterval> | undefined;
    /** The "sent" text, focused when it replaces the form (the focused button is gone). */
    private sentText: HTMLParagraphElement | null = null;
    private emailInput: HTMLInputElement | null = null;
    /** The element to focus after the next render, when the focused one was replaced. */
    private focusNext: "sent" | "email" | null = null;
    /** The control that had the focus when a request began: a button, or the email field for
     * Enter. */
    private focusBeforeBusy = new RememberedFocus();

    componentDidMount = () => {
        this.update();
    };

    componentDidUpdate = (_previousProps: LoginProps, previous: LoginState) => {
        const focus = this.focusNext;
        this.focusNext = null;
        if (focus !== null) this.focusBeforeBusy.forget();
        if (focus === "sent") this.sentText?.focus();
        if (focus === "email") this.emailInput?.focus();
        if (previous.busy && !this.state.busy && !this.leaving) {
            this.focusBeforeBusy.restore();
        }
        this.update();
    };

    componentWillUnmount = () => {
        this.unmounted = true;
        clearInterval(this.ticker);
    };

    private update = () => {
        const { loggedIn } = this.props.g;
        if (loggedIn === true && !this.leaving) {
            this.leaving = true;
            route(this.target(), true);
        }
    };

    /** `redirect_to` of the address, when valid; `rid` of old links is ignored. */
    private requestedTarget = (): string | null => {
        const raw = new URLSearchParams(window.location.search).get("redirect_to");
        return raw !== null && isValidRedirect(raw) ? raw : null;
    };

    private target = () => safeRedirect(this.requestedTarget());

    private sendLink = async (event?: Event) => {
        event?.preventDefault();
        const client = this.props.g.qaClient;
        const email = this.state.email.trim();
        if (!client || this.state.busy) return;
        if (email === "") {
            this.setState({ problem: INVALID_EMAIL_MESSAGE });
            return;
        }
        this.focusBeforeBusy.remember(this.base);
        this.setState({ busy: true, problem: null });
        const result = await client.request_magic_link(email, this.requestedTarget());
        if (this.unmounted) return;
        if (result.ok) {
            const now = Date.now();
            // Also after "Neuen Link senden", which then waits a minute, disabled.
            this.focusNext = "sent";
            this.setState({ busy: false, sentTo: email, resendAt: now + RESEND_WAIT_MS, now });
            if (this.ticker === undefined) {
                this.ticker = setInterval(() => this.setState({ now: Date.now() }), 1_000);
            }
        } else {
            const now = Date.now();
            this.setState({
                busy: false,
                problem: result.message,
                resendAt:
                    result.retryAfter === null
                        ? this.state.resendAt
                        : now + result.retryAfter * 1_000,
                now
            });
        }
    };

    private otherAddress = () => {
        clearInterval(this.ticker);
        this.ticker = undefined;
        this.focusNext = "email";
        this.setState({ sentTo: null, problem: null });
    };

    private keepSentText = (element: HTMLParagraphElement | null) => {
        this.sentText = element;
    };

    private keepEmailInput = (element: HTMLInputElement | null) => {
        this.emailInput = element;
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
                        loading={busy}
                        disabled={busy || wait > 0}
                        onClick={() => this.sendLink()}
                    >
                        {wait > 0 ? `Neuen Link senden (in ${wait} s)` : "Neuen Link senden"}
                    </Button>
                    <Button variant="link" disabled={busy} onClick={this.otherAddress}>
                        Andere Adresse verwenden
                    </Button>
                </div>
            </>
        );
    };

    private renderForm = () => {
        const { email, busy, problem } = this.state;
        return (
            <form className="LoginForm" onSubmit={this.sendLink} noValidate>
                <label htmlFor="login-email">E-Mail-Adresse</label>
                <Input
                    id="login-email"
                    type="email"
                    name="email"
                    autoComplete="username"
                    inputMode="email"
                    ref={this.keepEmailInput}
                    value={email}
                    disabled={busy}
                    onValueChange={(value) => this.setState({ email: value })}
                />
                {problem && (
                    <Message showIcon type="error">
                        {problem}
                    </Message>
                )}
                <Button type="submit" variant="primary" loading={busy} disabled={busy}>
                    Anmeldelink senden
                </Button>
            </form>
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
                        Der Anmeldelink öffnet sich in Safari. In der App auf dem Home-Bildschirm
                        ist die Anmeldung derzeit nicht möglich; eine Anmeldung in Safari gilt dort
                        nicht.
                    </Message>
                )}
                {sentTo === null ? this.renderForm() : this.renderSent(sentTo)}
            </div>
        );
    };
}
