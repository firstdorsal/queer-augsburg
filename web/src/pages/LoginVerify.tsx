import { Component } from "preact";
import { route } from "preact-router";
import type { AccountState, AuthFailure } from "../api";
import type { MagicLinkVerifyResponseBody } from "../apiTypes/MagicLinkVerifyResponseBody";
import type { SecondFactorKind } from "../apiTypes/SecondFactorKind";
import {
    DEAD_LINK_CODES,
    forgetLinkToken,
    knownSecondFactors,
    loginNotLoadedMessage,
    NEEDS_BOARD_CODE,
    RETRY_FAILED,
    safeRedirect,
    takeFragmentToken
} from "../auth";
import LoginSecondFactor from "../components/LoginSecondFactor";
import { Button, Loader, Message } from "../components/ui";
import { RememberedFocus } from "../focus";
import { G } from "../types";

interface LoginVerifyProps {
    readonly g: G;
    readonly path?: string;
    /** Loads the account after the session cookie is set. */
    readonly onLogin: () => Promise<AccountState>;
}
type LoginVerifyState =
    | { readonly step: "missing" }
    | { readonly step: "checking" }
    | {
          readonly step: "confirm";
          readonly email: string;
          readonly accountExists: boolean;
          /** The account's second factors (none: the click logs in). */
          readonly factors: ReadonlyArray<SecondFactorKind>;
          readonly verifying: boolean;
      }
    | {
          /** The account has a second factor: the click opened the step that asks for it. */
          readonly step: "second";
          readonly token: string;
          readonly email: string;
          readonly factors: ReadonlyArray<SecondFactorKind>;
      }
    | { readonly step: "failed"; readonly failure: AuthFailure }
    | {
          /** The link logged in, but the account did not load afterwards. */
          readonly step: "notLoaded";
          readonly account: "loggedOut" | "unreachable";
          readonly target: string;
          readonly retrying: boolean;
          /** Loads that failed in a row: from the second on, the message says so. */
          readonly failures: number;
      };

/** /login/verify#token=…, the page a mailed login link opens. */
export default class LoginVerify extends Component<LoginVerifyProps, LoginVerifyState> {
    /** Kept in memory: the address bar loses it before the first request. (The second step
     * also keeps it in `sessionStorage`, see `storeLinkToken`.) */
    private token: string | null = null;
    private inspected = false;
    /**
     * The next inspect goes on into the second step, without "Als … anmelden": `kept`, the
     * token was kept by the step, which opened only after that click (a reload); or the
     * server's `second_factor_required` to that click, whose text stands if the inspect then
     * names no factor this page can ask for.
     */
    private intoSecondStep: "kept" | AuthFailure | null = null;
    private unmounted = false;
    /** The control a new step starts with (marked `data-step-start`); focused when the step
     * changes, because the control that had the focus is gone with the old step. */
    private stepStart = () =>
        (this.base as HTMLElement | undefined)?.querySelector<HTMLElement>("[data-step-start]");
    /**
     * The control that had the focus when "Erneut versuchen" began. A retry that fails again
     * stays on the same step, so no step change moves the focus.
     */
    private focusBeforeRetry = new RememberedFocus();

    constructor(props: LoginVerifyProps) {
        super(props);
        const link = takeFragmentToken(window.location, window.history, "/login/verify");
        this.token = link?.token ?? null;
        if (link?.kept) this.intoSecondStep = "kept";
        this.state = link === null ? { step: "missing" } : { step: "checking" };
    }

    componentDidMount = () => {
        window.addEventListener("hashchange", this.newToken);
        this.inspect();
    };

    componentDidUpdate = (_previousProps: LoginVerifyProps, previousState: LoginVerifyState) => {
        const state = this.state;
        if (previousState.step !== state.step) {
            this.focusBeforeRetry.forget();
            this.stepStart()?.focus();
        } else if (
            previousState.step === "notLoaded" &&
            previousState.retrying &&
            state.step === "notLoaded" &&
            !state.retrying
        ) {
            this.focusBeforeRetry.restore();
        }
        this.inspect();
    };

    componentWillUnmount = () => {
        this.unmounted = true;
        window.removeEventListener("hashchange", this.newToken);
        // Left ("Abbrechen", "Neuen Link anfordern", logged in): no reload brings it back.
        forgetLinkToken();
    };

    /** Another link pasted into this tab changes only the fragment, so the page stays. */
    private newToken = () => {
        const link = takeFragmentToken(window.location, window.history, "/login/verify");
        if (link === null || link.token === this.token) return;
        this.token = link.token;
        this.intoSecondStep = link.kept ? "kept" : null;
        this.retry();
    };

    /** Asks whom the link logs in; does not use it up. Runs once the client exists. */
    private inspect = async () => {
        const client = this.props.g.qaClient;
        if (!client || this.token === null || this.inspected) return;
        this.inspected = true;
        this.setState({ step: "checking" });
        const intoSecondStep = this.intoSecondStep;
        this.intoSecondStep = null;
        const result = await client.inspect_magic_link(this.token);
        if (this.unmounted) return;
        if (!result.ok) {
            if (DEAD_LINK_CODES.includes(result.code) || result.code === NEEDS_BOARD_CODE) {
                forgetLinkToken();
            }
            this.setState({ step: "failed", failure: result });
            return;
        }
        const factors = knownSecondFactors(result.second_factors);
        if (intoSecondStep !== null && intoSecondStep !== "kept" && factors.length === 0) {
            // The server asks for a factor this page cannot name: no loop back to the click.
            this.setState({ step: "failed", failure: intoSecondStep });
            return;
        }
        this.setState(
            intoSecondStep !== null && factors.length > 0
                ? { step: "second", token: this.token, email: result.email, factors }
                : {
                      step: "confirm",
                      email: result.email,
                      accountExists: result.account_exists,
                      factors,
                      verifying: false
                  }
        );
    };

    /** "Als … anmelden": logs in, or opens the second step of an account that has one. */
    private confirm = async () => {
        const client = this.props.g.qaClient;
        const state = this.state;
        if (!client || this.token === null || state.step !== "confirm" || state.verifying) return;
        if (state.factors.length > 0) {
            this.setState({
                step: "second",
                token: this.token,
                email: state.email,
                factors: state.factors
            });
            return;
        }
        this.setState({ ...state, verifying: true });
        const result = await client.verify_magic_link(this.token);
        if (this.unmounted) return;
        if (!result.ok) {
            if (result.code === "second_factor_required") {
                // A second factor was set up since the inspect: ask which, then ask for it.
                this.intoSecondStep = result;
                this.retry();
                return;
            }
            this.setState({ step: "failed", failure: result });
            return;
        }
        await this.verified(result);
    };

    private verified = async (result: MagicLinkVerifyResponseBody) => {
        this.token = null;
        await this.loadAccount(safeRedirect(result.redirect_to));
    };

    /** The second step got an answer after which this link logs in no more. */
    private linkEnded = (failure: AuthFailure) => this.setState({ step: "failed", failure });

    /** Goes on to the target once the account loads; says why not otherwise. */
    private loadAccount = async (target: string) => {
        const account = await this.props.onLogin();
        if (this.unmounted) return;
        if (account === "loggedIn") {
            route(target, true);
            return;
        }
        const previous = this.state;
        const failures = previous.step === "notLoaded" ? previous.failures + 1 : 1;
        this.setState({ step: "notLoaded", account, target, retrying: false, failures });
    };

    private retryAccount = async () => {
        const state = this.state;
        if (state.step !== "notLoaded" || state.retrying) return;
        this.focusBeforeRetry.remember(this.base);
        this.setState({ ...state, retrying: true });
        await this.loadAccount(state.target);
    };

    private retry = () => {
        this.inspected = false;
        this.inspect();
    };

    private newLink = () => route("/login");

    private renderStep = () => {
        const state = this.state;
        switch (state.step) {
            case "missing":
                return (
                    <>
                        <p>
                            Dieser Link ist unvollständig. Kopiere ihn bitte ganz aus der E-Mail
                            oder fordere einen neuen an.
                        </p>
                        <div className="LoginActions">
                            <Button variant="primary" data-step-start onClick={this.newLink}>
                                Neuen Link anfordern
                            </Button>
                        </div>
                    </>
                );
            case "checking":
                // The Loader is a role="status" region, named by this text.
                return <Loader content="Link wird geprüft …" />;
            case "confirm":
                return (
                    <div className="LoginActions">
                        <Button
                            variant="primary"
                            data-step-start
                            loading={state.verifying}
                            disabled={state.verifying}
                            onClick={this.confirm}
                        >
                            {state.accountExists
                                ? `Als ${state.email} anmelden`
                                : `Konto für ${state.email} anlegen und anmelden`}
                        </Button>
                        <Button disabled={state.verifying} onClick={() => route("/")}>
                            Abbrechen
                        </Button>
                    </div>
                );
            case "second":
                // Has its own focus target (`data-step-start`), the first of its controls.
                return (
                    <LoginSecondFactor
                        g={this.props.g}
                        token={state.token}
                        email={state.email}
                        factors={state.factors}
                        onVerified={this.verified}
                        onLinkEnded={this.linkEnded}
                    />
                );
            case "failed": {
                if (state.failure.code === NEEDS_BOARD_CODE) {
                    return (
                        <>
                            <Message showIcon type="error">
                                {state.failure.message}
                            </Message>
                            <div className="LoginActions">
                                <Button
                                    variant="primary"
                                    data-step-start
                                    onClick={() => route("/kontakt")}
                                >
                                    Vorstand kontaktieren
                                </Button>
                                <Button onClick={() => route("/")}>Zur Startseite</Button>
                            </div>
                        </>
                    );
                }
                const deadLink = DEAD_LINK_CODES.includes(state.failure.code);
                return (
                    <>
                        <Message showIcon type="error">
                            {state.failure.message}
                        </Message>
                        <div className="LoginActions">
                            {!deadLink && (
                                <Button data-step-start onClick={this.retry}>
                                    Erneut versuchen
                                </Button>
                            )}
                            <Button
                                variant={deadLink ? "primary" : "default"}
                                data-step-start={deadLink || undefined}
                                onClick={this.newLink}
                            >
                                Neuen Link anfordern
                            </Button>
                        </div>
                    </>
                );
            }
            case "notLoaded": {
                const message = loginNotLoadedMessage(state.account);
                return (
                    <>
                        {/* Keyed by the failures: a retry that fails again inserts a new alert,
                            which is announced; an unchanged one would not be. */}
                        <Message key={state.failures} showIcon type="error">
                            {state.failures > 1 ? `${RETRY_FAILED} ${message}` : message}
                        </Message>
                        <div className="LoginActions">
                            {state.account === "unreachable" ? (
                                <Button
                                    variant="primary"
                                    data-step-start
                                    loading={state.retrying}
                                    disabled={state.retrying}
                                    onClick={this.retryAccount}
                                >
                                    Erneut versuchen
                                </Button>
                            ) : (
                                <Button variant="primary" data-step-start onClick={this.newLink}>
                                    Neuen Link anfordern
                                </Button>
                            )}
                        </div>
                    </>
                );
            }
        }
    };

    render = () => (
        <div className="Login Pad">
            <h1>Anmelden</h1>
            {this.renderStep()}
        </div>
    );
}
