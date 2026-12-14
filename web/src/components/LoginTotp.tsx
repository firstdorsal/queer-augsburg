import { Component } from "preact";
import type { AuthFailure } from "../api";
import type { SecondFactorKind } from "../apiTypes/SecondFactorKind";
import { AUTH_POLICY, formatDay, isTotpCode, TOTP_CODE_MESSAGE, type FactorAction } from "../auth";
import { RememberedFocus } from "../focus";
import { G } from "../types";
import { LoginRelogin } from "./LoginRelogin";
import QrCode from "./QrCode";
import { Button, CodeInput, Message } from "./ui";

export type TotpAction = Extract<FactorAction, "totp-add" | "totp-delete">;

/**
 * Said before the first second factor of `kind` is confirmed: once there is one, only the board
 * can remove it, and there are no recovery codes.
 */
export const firstFactorWarning = (kind: SecondFactorKind): string =>
    `${kind === "Passkey" ? "Mit diesem Passkey" : "Mit der Authenticator-App"} braucht ab jetzt jede Anmeldung einen zweiten Schritt. Hast du keinen Passkey und keine Authenticator-App mehr, kann nur der Vorstand den zweiten Schritt entfernen; Wiederherstellungscodes gibt es nicht. Richte deshalb am besten zwei ein, z. B. einen Passkey und die Authenticator-App.`;

export const TOTP_INTRO = `Mit einer Authenticator-App (z. B. Aegis, FreeOTP, Google Authenticator) bestätigst du die Anmeldung nach dem Link aus der E-Mail mit dem ${AUTH_POLICY.totp_digits}-stelligen Code, den die App gerade anzeigt.`;

/** Added to the question before the account's last second factor is removed. */
export const LAST_FACTOR_REMOVED = "Dann meldest du dich allein mit dem Link aus der E-Mail an.";

/** Added to the question before the app is removed. */
export const DELETE_THE_APP_ENTRY = "Lösche auch den Eintrag in der App.";

/** Added to the question before the app is removed when this session proved it: the server
 * ends the sessions that proved it. */
export const REMOVAL_ENDS_THIS_LOGIN =
    "Du hast sie hier bei der Anmeldung verwendet oder eingerichtet und wirst dabei abgemeldet.";

/** A setup older than the server keeps one (`ceremony_invalid` at its confirmation). */
export const SETUP_EXPIRED =
    "Die Einrichtung hat zu lange gedauert. Lösche den neuen Eintrag in deiner Authenticator-App und richte sie noch einmal ein.";

/** What the setup asks for: the app link on this device, the key where no app takes the link
 * (every desktop, some apps), the QR code from another device. */
export const SETUP_INTRO =
    "Ist die Authenticator-App auf diesem Gerät, tippe auf „In der Authenticator-App öffnen“. Öffnet sich nichts, kopiere den Schlüssel und gib ihn in der App ein. Ist die App auf einem anderen Gerät, scanne dort den QR-Code. Bestätige die Einrichtung dann mit dem Code, den die App anzeigt.";

/** The link that hands the setup to an app on this device (`otpauth://`). */
export const OPEN_IN_APP = "In der Authenticator-App öffnen";

export const KEY_COPIED = "Schlüssel kopiert.";
export const KEY_NOT_COPIED =
    "Der Schlüssel ließ sich nicht kopieren. Markiere ihn und kopiere ihn selbst.";

/** The key as an app's manual entry asks for it: in groups of four. */
export const keyInGroups = (secret: string): string => secret.match(/.{1,4}/g)?.join(" ") ?? "";

interface LoginTotpProps {
    readonly g: G;
    /** When a code confirmed the app; null without one. */
    readonly confirmedAt: number | null;
    /** The account has no second factor yet: the setup says what the first one means. */
    readonly firstFactor: boolean;
    /** This session proved the app: removing it ends this login. */
    readonly endsThisLogin: boolean;
    /** The account has no passkey: removing the app leaves the link alone. */
    readonly lastFactor: boolean;
    /** The login is too old for a change: the setup is offered after a new login. */
    readonly loginTooOld: boolean;
    /** The server refused this action for an old login: its new login is offered. */
    readonly relogin: TotpAction | null;
    /** The new login runs (its logout). */
    readonly reloginBusy: boolean;
    /** Came back from a new login for this action: it goes on at once. */
    readonly openOnMount: TotpAction | null;
    readonly onRelogin: (action: TotpAction) => void;
    /** `no_session` and `reauth_required`, which "Anmeldung" handles for every factor. */
    readonly onFailed: (failure: AuthFailure, action: TotpAction) => void;
    readonly onConfirmed: (confirmedAt: number) => void;
    /** An app confirmed meanwhile elsewhere, found when the setup was refused. */
    readonly onFound: (confirmedAt: number) => void;
    /** Resolves once "Anmeldung" took the app off the page, or left it because the login ended. */
    readonly onRemoved: () => Promise<void>;
}
interface LoginTotpState {
    /** The key of a setup that waits for its code. */
    readonly setup: { readonly secret: string; readonly url: string } | null;
    readonly code: string;
    /** The removal waits for confirmation. */
    readonly removing: boolean;
    readonly busy: boolean;
    readonly problem: string | null;
    /** What became of "Schlüssel kopieren": `KEY_COPIED` or `KEY_NOT_COPIED`. */
    readonly copied: string | null;
    /** Counts the copies: each result is a new text in the status region, so a second copy
     * with the same result is announced again. */
    readonly copies: number;
}

/** "Authenticator-App" in "Anmeldung" on /ich: set it up, see it, remove it. One per account. */
export default class LoginTotp extends Component<LoginTotpProps, LoginTotpState> {
    state: LoginTotpState = {
        setup: null,
        code: "",
        removing: false,
        busy: false,
        problem: null,
        copied: null,
        copies: 0
    };

    private unmounted = false;
    /** The `data-focus` of the control to focus after the next render (see LoginSecurity). */
    private focusNext: string | null = null;
    private focusBeforeBusy = new RememberedFocus();

    componentDidMount = () => {
        this.unmounted = false;
        const { openOnMount, confirmedAt } = this.props;
        if (openOnMount === "totp-add" && confirmedAt === null) void this.start();
        if (openOnMount === "totp-delete" && confirmedAt !== null) {
            this.setStateAndFocus({ removing: true }, "totp-remove-cancel");
        }
    };

    componentDidUpdate = (_previousProps: LoginTotpProps, previous: LoginTotpState) => {
        const key = this.focusNext;
        if (key !== null) {
            this.focusNext = null;
            this.focusBeforeBusy.forget();
            (this.base as HTMLElement | undefined)
                ?.querySelector<HTMLElement>(`[data-focus="${key}"]`)
                ?.focus();
            return;
        }
        if (previous.busy && !this.state.busy) this.focusBeforeBusy.restore();
    };

    componentWillUnmount = () => {
        this.unmounted = true;
    };

    private setStateAndFocus = <K extends keyof LoginTotpState>(
        state: Pick<LoginTotpState, K>,
        focus: string
    ) => {
        this.focusNext = focus;
        this.setState(state);
    };

    private startBusy = () => {
        this.focusBeforeBusy.remember(this.base);
        this.setState({ busy: true, problem: null });
    };

    private failed = (failure: AuthFailure, action: TotpAction) => {
        if (failure.code === "no_session" || failure.code === "reauth_required") {
            this.setState({ busy: false });
            this.props.onFailed(failure, action);
            return;
        }
        this.setState({ busy: false, problem: failure.message });
    };

    private start = async () => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        this.startBusy();
        const result = await client.totp_register_start();
        if (this.unmounted) return;
        if (!result.ok && result.code === "totp_exists") {
            // Set up meanwhile, e.g. on another device: shown as it is.
            const totp = await client.totp();
            if (this.unmounted) return;
            this.setState({ busy: false, problem: result.message });
            if (totp.ok && totp.confirmed_at !== null) this.props.onFound(totp.confirmed_at);
            return;
        }
        if (!result.ok) return this.failed(result, "totp-add");
        this.setStateAndFocus(
            {
                busy: false,
                code: "",
                copied: null,
                setup: { secret: result.secret, url: result.otpauth_url }
            },
            "totp-setup"
        );
    };

    private finish = async (event: Event) => {
        event.preventDefault();
        const client = this.props.g.qaClient;
        const { code, busy } = this.state;
        if (!client || busy) return;
        if (!isTotpCode(code)) {
            this.setState({ problem: TOTP_CODE_MESSAGE });
            return;
        }
        this.startBusy();
        const result = await client.totp_register_finish(code);
        if (this.unmounted) return;
        if (result.ok) {
            this.setStateAndFocus({ busy: false, setup: null, code: "" }, "totp");
            this.props.onConfirmed(result.confirmed_at);
            return;
        }
        if (result.code === "ceremony_invalid") {
            // The setup is older than the server keeps one: it starts again with a new key.
            this.setStateAndFocus(
                { busy: false, setup: null, code: "", problem: SETUP_EXPIRED },
                this.props.loginTooOld ? "relogin-totp-add" : "totp-add"
            );
            return;
        }
        // A wrong code keeps the setup, the code and the focus for another try.
        this.failed(result, "totp-add");
    };

    private remove = async () => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        this.startBusy();
        const result = await client.totp_delete();
        if (this.unmounted) return;
        if (result.ok || result.code === "not_found") {
            // The removal waits, still busy, until "Anmeldung" knows whether it ended this login.
            await this.props.onRemoved();
            if (this.unmounted) return;
            this.setStateAndFocus(
                // Not found: removed meanwhile, e.g. on another device.
                { busy: false, removing: false, problem: result.ok ? null : result.message },
                "totp"
            );
            return;
        }
        this.failed(result, "totp-delete");
    };

    /** Copies the key without its spaces, as an app's manual entry takes it. */
    private copyKey = async (secret: string) => {
        try {
            await navigator.clipboard.writeText(secret);
            if (!this.unmounted)
                this.setState(({ copies }) => ({ copied: KEY_COPIED, copies: copies + 1 }));
        } catch {
            // No clipboard (an insecure page, a refused permission): the key is on the page.
            if (!this.unmounted)
                this.setState(({ copies }) => ({ copied: KEY_NOT_COPIED, copies: copies + 1 }));
        }
    };

    private renderProblem = () =>
        this.state.problem && (
            <Message showIcon type="error">
                {this.state.problem}
            </Message>
        );

    private renderConfirmed = (confirmedAt: number) => {
        const { removing, busy } = this.state;
        const { relogin, reloginBusy, onRelogin, endsThisLogin, lastFactor } = this.props;
        return (
            <>
                <p>Eingerichtet am {formatDay(confirmedAt)}.</p>
                {this.renderProblem()}
                {removing ? (
                    <>
                        <p id="totp-remove-question">
                            Authenticator-App wirklich entfernen? Danach fragt die Anmeldung nicht
                            mehr nach ihren Codes.
                            {lastFactor && ` ${LAST_FACTOR_REMOVED}`} {DELETE_THE_APP_ENTRY}
                            {endsThisLogin && ` ${REMOVAL_ENDS_THIS_LOGIN}`}
                        </p>
                        <div className="LoginActions">
                            <Button
                                variant="primary"
                                tone="red"
                                loading={busy}
                                aria-describedby="totp-remove-question"
                                onClick={this.remove}
                            >
                                Entfernen
                            </Button>
                            <Button
                                disabled={busy}
                                aria-describedby="totp-remove-question"
                                data-focus="totp-remove-cancel"
                                onClick={() =>
                                    this.setStateAndFocus({ removing: false }, "totp-remove")
                                }
                            >
                                Abbrechen
                            </Button>
                        </div>
                    </>
                ) : relogin === "totp-delete" ? (
                    <LoginRelogin
                        action="totp-delete"
                        busy={reloginBusy}
                        onRelogin={() => onRelogin("totp-delete")}
                    />
                ) : (
                    <div className="LoginActions">
                        <Button
                            disabled={busy}
                            data-focus="totp-remove"
                            onClick={() =>
                                // "Abbrechen" first: the safe choice for a stray Enter.
                                this.setStateAndFocus(
                                    { removing: true, problem: null },
                                    "totp-remove-cancel"
                                )
                            }
                        >
                            Entfernen
                        </Button>
                    </div>
                )}
            </>
        );
    };

    private renderSetup = (setup: { readonly secret: string; readonly url: string }) => {
        const { code, busy } = this.state;
        return (
            <>
                {this.props.firstFactor && (
                    <Message showIcon type="warning" role="none">
                        <span id="first-factor-totp">{firstFactorWarning("Totp")}</span>
                    </Message>
                )}
                {/* The focus lands here: the warning above is read with it. */}
                <p
                    tabIndex={-1}
                    data-focus="totp-setup"
                    aria-describedby={this.props.firstFactor ? "first-factor-totp" : undefined}
                >
                    {SETUP_INTRO}
                </p>
                <div className="LoginActions">
                    {/* Not the primary: where no app takes the link it does nothing. */}
                    <Button href={setup.url}>
                        {OPEN_IN_APP}
                    </Button>
                </div>
                <QrCode url={setup.url} label="QR-Code für die Authenticator-App" />
                <p>
                    Oder gib den Schlüssel in der App ein:{" "}
                    <code className="LoginTotpKey">{keyInGroups(setup.secret)}</code>
                </p>
                <div className="LoginActions">
                    <Button onClick={() => void this.copyKey(setup.secret)}>
                        Schlüssel kopieren
                    </Button>
                </div>
                {/* Always on the page: a live region inserted together with its text is not
                    reliably announced. */}
                <div role="status" className="LoginNotice">
                    {this.state.copied && (
                        <Message
                            key={this.state.copies}
                            showIcon
                            type={this.state.copied === KEY_COPIED ? "success" : "warning"}
                            role="none"
                        >
                            {this.state.copied}
                        </Message>
                    )}
                </div>
                <form className="LoginForm" noValidate onSubmit={this.finish}>
                    <label htmlFor="totp-setup-code">Code aus der Authenticator-App</label>
                    <CodeInput
                        id="totp-setup-code"
                        value={code}
                        disabled={busy}
                        onValueChange={(value) => this.setState({ code: value })}
                    />
                    {this.renderProblem()}
                    <div className="LoginActions">
                        <Button type="submit" variant="primary" loading={busy}>
                            Bestätigen
                        </Button>
                        <Button
                            disabled={busy}
                            onClick={() =>
                                this.setStateAndFocus(
                                    { setup: null, code: "", problem: null },
                                    this.props.loginTooOld ? "relogin-totp-add" : "totp-add"
                                )
                            }
                        >
                            Abbrechen
                        </Button>
                    </div>
                </form>
            </>
        );
    };

    private renderAdd = () => {
        const { loginTooOld, relogin, reloginBusy, onRelogin } = this.props;
        return (
            <>
                <p>{TOTP_INTRO}</p>
                {this.renderProblem()}
                {loginTooOld || relogin === "totp-add" ? (
                    <LoginRelogin
                        action="totp-add"
                        busy={reloginBusy}
                        onRelogin={() => onRelogin("totp-add")}
                    />
                ) : (
                    <div className="LoginActions">
                        <Button
                            loading={this.state.busy}
                            disabled={this.state.busy}
                            data-focus="totp-add"
                            onClick={this.start}
                        >
                            Authenticator-App einrichten
                        </Button>
                    </div>
                )}
            </>
        );
    };

    render = () => {
        const { confirmedAt } = this.props;
        const { setup } = this.state;
        return (
            <div className="LoginTotp">
                <h2 tabIndex={-1} data-focus="totp">
                    Authenticator-App
                </h2>
                {confirmedAt !== null
                    ? this.renderConfirmed(confirmedAt)
                    : setup !== null
                      ? this.renderSetup(setup)
                      : this.renderAdd()}
            </div>
        );
    };
}
