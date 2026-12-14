import { Component } from "preact";
import { route } from "preact-router";
import type { AccountState, AuthFailure } from "../api";
import type { PasskeyInfo } from "../apiTypes/PasskeyInfo";
import type { SecondFactorKind } from "../apiTypes/SecondFactorKind";
import {
    cleanPasskeyName,
    defaultPasskeyName,
    factorTarget,
    formatDay,
    ICH_PATH,
    INVALID_NAME_MESSAGE,
    knownSecondFactor,
    loginPath,
    RETRY_FAILED,
    wantedFactorAction,
    type FactorAction,
    type FactorRequest
} from "../auth";
import { RememberedFocus } from "../focus";
import { PASSKEY_NOT_CREATED, passkeysSupported } from "../passkeys";
import { G } from "../types";
import { LoginRelogin } from "./LoginRelogin";
import { PASSKEY_SILENT_MS } from "./LoginSecondFactor";
import LoginSessions from "./LoginSessions";
import LoginTotp, { firstFactorWarning, LAST_FACTOR_REMOVED, type TotpAction } from "./LoginTotp";
import { Button, Input, Loader, Message } from "./ui";

export const PASSKEYS_INTRO =
    "Mit einem Passkey bestätigst du die Anmeldung nach dem Link aus der E-Mail mit Fingerabdruck, Gesicht oder PIN deines Geräts.";

/** Said in the status region when the Authenticator-App's setup or removal went through. */
export const TOTP_ADDED = "Authenticator-App eingerichtet.";
export const TOTP_REMOVED = "Authenticator-App entfernt.";

interface LoginSecurityProps {
    readonly g: G;
    /** The session is gone (401): reload the account, which sends the page to the login. */
    readonly onSessionLost: () => Promise<AccountState>;
    /** After a logout: forget the account. */
    readonly onLoggedOut: () => void;
    /** The session loaded, with its login email (null when removed by hand after the login). */
    readonly onSessionLoaded: (loginEmail: string | null) => void;
}
interface LoginSecurityState {
    /** The login email; null only when it was removed by hand after the login. */
    readonly email: string | null;
    /** The second factor this session proved (at its login, or by setting one up here). */
    readonly secondFactor: SecondFactorKind | null;
    readonly passkeys: PasskeyInfo[] | null;
    /** When a code confirmed the Authenticator-App; null without one. */
    readonly totpConfirmedAt: number | null;
    /** The server has the Authenticator-App (one of the way back does not). */
    readonly totpAvailable: boolean;
    readonly loadProblem: string | null;
    /** Loads that failed in a row: from the second on, the message says so. */
    readonly loadFailures: number;
    /** The passkey being renamed and the name typed so far. */
    readonly renaming: { readonly id: string; readonly name: string } | null;
    /** The passkey whose deletion waits for confirmation. */
    readonly deleting: string | null;
    /** The name typed for a new passkey; set, the form for it shows. */
    readonly adding: string | null;
    /** The login is too old to add a factor (`reauth_required`): a new login comes first. */
    readonly loginTooOld: boolean;
    /** The change the server refused for an old login: its new login is offered in its place. */
    readonly relogin: FactorRequest | null;
    /** Came back from a new login for a change of the Authenticator-App: it goes on at once. */
    readonly openTotp: TotpAction | null;
    /** Changes when every open form closes: the Authenticator-App's are its own state. */
    readonly totpForms: number;
    readonly confirmLogoutAll: boolean;
    readonly busy: boolean;
    /** The browser is asked for a new passkey: "Abbrechen" ends the request. */
    readonly creating: boolean;
    readonly problem: string | null;
    /** A hint that is no error: the passkey dialog ended without a passkey, or shows none. */
    readonly notice: string | null;
}

/** The way on when this browser makes no passkey; the Authenticator-App only while it is
 * offered and not set up yet. */
const addElsewhere = (offerApp: boolean): string =>
    `richte den Passkey in einem anderen Browser ein${offerApp ? " oder stattdessen die Authenticator-App" : ""}.`;

/**
 * For a browser that shows no dialog to make a passkey: Brave on Android never answers some
 * requests, and the page would wait for ever.
 */
export const noPasskeyDialogOnAddText = (offerApp: boolean): string =>
    `Kein Fenster für den Passkey zu sehen? Manche Browser zeigen es nicht an. Brich dann ab und ${addElsewhere(offerApp)}`;

/** A failed request for a new passkey, with the way on: a browser that never answered an
 * ended request fails the next one too. */
export const passkeyAddFailedText = (message: string, offerApp: boolean): string =>
    `${message} Geht es wieder nicht, ${addElsewhere(offerApp)}`;

/**
 * Added to the question before a passkey is deleted when this session proved a passkey: the
 * server ends the sessions that name the deleted one, which are those that proved it at their
 * login or by setting it up while they had proved none, and the page does not know which one
 * this session names.
 */
export const DELETE_ENDS_THIS_LOGIN =
    "Wurde deine Anmeldung hier mit diesem Passkey bestätigt, beim Anmelden oder durch sein Einrichten, wirst du dabei abgemeldet.";

/** "Anmeldung" on /ich: the login email, the second factors and the logout buttons. */
export default class LoginSecurity extends Component<LoginSecurityProps, LoginSecurityState> {
    state: LoginSecurityState = {
        email: null,
        secondFactor: null,
        passkeys: null,
        totpConfirmedAt: null,
        totpAvailable: true,
        loadProblem: null,
        loadFailures: 0,
        renaming: null,
        deleting: null,
        adding: null,
        loginTooOld: false,
        relogin: null,
        openTotp: null,
        totpForms: 0,
        confirmLogoutAll: false,
        busy: false,
        creating: false,
        problem: null,
        notice: null
    };

    private unmounted = false;
    private focused: HTMLInputElement | null = null;
    /**
     * The `data-focus` of the control to focus after the next render. Set when the focused
     * control goes away (a confirmation replaces its button, a deleted passkey), so keyboard
     * and screen-reader users keep their place instead of landing on the page body.
     */
    private focusNext: string | null = null;
    /** The control that had the focus when a request began; it gets it back when nothing else
     * takes it. */
    private focusBeforeBusy = new RememberedFocus();
    /** Came back from a new login for a change ("Neu anmelden und …"): it goes on once loaded. */
    private wanted: FactorRequest | null = null;
    /** Shows the new login when the current one gets too old while the page is open. */
    private loginAgeTimer: ReturnType<typeof setTimeout> | undefined;
    /** Shows `noPasskeyDialogOnAddText` when the browser has not answered a new passkey. */
    private silentTimer: ReturnType<typeof setTimeout> | undefined;
    /** Counts the requests for a new passkey and their ends: the answer to one that is no
     * longer the latest ("Abbrechen" closed its form) is ignored. */
    private creation = 0;
    /** The browser is asked for a new passkey; `state.creating` lags until the next render. */
    private creationWaiting = false;

    /**
     * Focuses a name field when it appears (Enter and Escape act on it at once), and only then:
     * should the ref be called again for the same field, that must not pull the focus back
     * from a button.
     */
    private focusOnShow = (input: HTMLInputElement | null) => {
        if (input === null || input === this.focused) return;
        this.focused = input;
        input.focus();
    };

    componentDidMount = () => {
        this.wanted = wantedFactorAction(window.location.search);
        if (this.wanted !== null) {
            // Once: a reload or a bookmark of /ich does not go on with it again.
            window.history.replaceState(null, "", window.location.pathname);
        }
        this.load();
    };

    componentDidUpdate = (_previousProps: LoginSecurityProps, previous: LoginSecurityState) => {
        const key = this.focusNext;
        if (key !== null) {
            this.focusNext = null;
            this.focusBeforeBusy.forget();
            // Keys are fixed words and passkey ids (generate_id: letters, digits, "-", "_").
            (this.base as HTMLElement | undefined)
                ?.querySelector<HTMLElement>(`[data-focus="${key}"]`)
                ?.focus();
            return;
        }
        if (previous.busy && !this.state.busy) this.focusBeforeBusy.restore();
    };

    componentWillUnmount = () => {
        this.unmounted = true;
        clearTimeout(this.loginAgeTimer);
        this.endCreation();
    };

    /** Ends a waiting request for a new passkey; an answer that still comes is ignored. Not
     * waiting for it to end: a browser that never answered may not end it either. */
    private endCreation = () => {
        this.creation++;
        clearTimeout(this.silentTimer);
        if (this.creationWaiting) this.props.g.passkeyCeremonies.cancel();
        this.creationWaiting = false;
    };

    /** The Authenticator-App is a way on for a passkey this browser does not make. */
    private offerApp = () => this.state.totpAvailable && this.state.totpConfirmedAt === null;

    /** Changes the state and moves the focus to `focus` once it is rendered. */
    private setStateAndFocus = <K extends keyof LoginSecurityState>(
        state: Pick<LoginSecurityState, K>,
        focus: string
    ) => {
        this.focusNext = focus;
        this.setState(state);
    };

    /** Marks the page busy and remembers where the focus was. */
    private startBusy = () => {
        this.focusBeforeBusy.remember(this.base);
        this.setState({ busy: true, problem: null, notice: null });
    };

    /**
     * Loads the login email, the passkeys and the Authenticator-App. After a failed load,
     * "Erneut versuchen" runs it again with the message and the button left in place (the
     * button only disabled), so a repeated failure gives the focus back to the button; a load
     * that works moves a lost focus to the passkeys, since the button is gone then.
     */
    private load = async () => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        const again = this.state.loadProblem !== null;
        if (again) this.startBusy();
        const [session, passkeys, totp] = await Promise.all([
            client.auth_session(),
            client.passkeys(),
            client.totp()
        ]);
        if (this.unmounted) return;
        if (!session.ok) return this.failed(session, null, true);
        if (!passkeys.ok) return this.failed(passkeys, null, true);
        // A server from before the Authenticator-App does not know the route: none, and no setup.
        if (!totp.ok && totp.code !== "outdated") return this.failed(totp, null, true);
        const wanted = this.wanted;
        this.wanted = null;
        const openForm = wanted?.action === "passkey-add" && passkeysSupported();
        const deleting =
            wanted?.action === "passkey-delete" &&
            passkeys.passkeys.some((passkey) => passkey.id === wanted.passkey)
                ? wanted.passkey
                : null;
        const openTotp =
            wanted?.action === "totp-add" || wanted?.action === "totp-delete"
                ? wanted.action
                : null;
        this.watchLoginAge(session.session.recent_login_left_ms);
        // An opened form takes the focus itself (its name field, the setup of the app).
        if (deleting !== null) this.focusNext = `delete-cancel-${deleting}`;
        else if (again && !openForm && openTotp === null && this.focusBeforeBusy.isLost()) {
            this.focusNext = "passkeys";
        }
        this.setState({
            busy: false,
            loadProblem: null,
            loadFailures: 0,
            email: session.session.email,
            secondFactor: knownSecondFactor(session.session.second_factor),
            passkeys: passkeys.passkeys,
            totpConfirmedAt: totp.ok ? totp.confirmed_at : null,
            totpAvailable: totp.ok,
            deleting,
            openTotp,
            ...(openForm ? { adding: defaultPasskeyName(navigator.userAgent, new Date()) } : {})
        });
        this.props.onSessionLoaded(session.session.email);
    };

    /**
     * Sets `loginTooOld` now or once the `left` milliseconds the server still counts the login
     * as recent have passed. The server measures them, so the browser's clock plays no part.
     */
    private watchLoginAge = (left: number) => {
        clearTimeout(this.loginAgeTimer);
        if (left <= 0) {
            this.loginGotTooOld();
            return;
        }
        this.setState({ loginTooOld: false });
        this.loginAgeTimer = setTimeout(this.loginGotTooOld, left);
    };

    /**
     * Replaces "Passkey hinzufügen" and "Authenticator-App einrichten" with the new login. When
     * one of them had the focus, the focus moves to its successor, which carries the
     * explanation as its description.
     */
    private loginGotTooOld = () => {
        const focused = (document.activeElement as HTMLElement | null)?.dataset?.focus;
        const inHere = (this.base as HTMLElement | undefined)?.contains(document.activeElement);
        if (inHere && focused === "add") {
            this.setStateAndFocus({ loginTooOld: true }, "relogin-passkey-add");
        } else if (inHere && focused === "totp-add") {
            this.setStateAndFocus({ loginTooOld: true }, "relogin-totp-add");
        } else {
            this.setState({ loginTooOld: true });
        }
    };

    /**
     * A lost session goes to the login; a change the server refused for an old login
     * (`request`) offers its new login in place of every open form; anything else is shown
     * here. Only `no_session` is a lost session: a 401 with another code (the second factor's)
     * is a refusal like any other.
     */
    private failed = (failure: AuthFailure, request: FactorRequest | null, loading = false) => {
        if (failure.code === "no_session") {
            this.props.onSessionLost();
            return;
        }
        if (failure.code === "reauth_required" && request !== null) {
            // The explanation with its button replaces the forms and the server's text.
            clearTimeout(this.loginAgeTimer);
            this.endCreation();
            this.focusNext = `relogin-${request.action}`;
            this.setState(({ totpForms }) => ({
                busy: false,
                creating: false,
                adding: null,
                renaming: null,
                deleting: null,
                openTotp: null,
                totpForms: totpForms + 1,
                loginTooOld: true,
                relogin: request,
                problem: null,
                notice: null
            }));
            return;
        }
        if (loading) {
            this.setState(({ loadFailures }) => ({
                loadProblem: failure.message,
                loadFailures: loadFailures + 1,
                busy: false
            }));
        } else {
            this.setState({ problem: failure.message, busy: false });
        }
    };

    private replacePasskey = (passkey: PasskeyInfo) =>
        this.setState(({ passkeys }) => ({
            passkeys: (passkeys ?? []).map((item) => (item.id === passkey.id ? passkey : item))
        }));

    private add = async () => {
        const client = this.props.g.qaClient;
        if (!client || this.state.adding === null || this.state.busy) return;
        const name = cleanPasskeyName(this.state.adding);
        if (name === null) {
            this.setState({ problem: INVALID_NAME_MESSAGE });
            return;
        }
        this.startBusy();
        // Counted before the server is asked: a new login meanwhile (`reauth_required` of the
        // Authenticator-App's section) closes the form, and the browser is then not asked.
        const creation = ++this.creation;
        const start = await client.passkey_register_start();
        if (this.unmounted || creation !== this.creation) return;
        if (!start.ok) return this.failed(start, { action: "passkey-add", passkey: null });
        const request = this.props.g.passkeyCeremonies.create(start.options);
        this.creationWaiting = true;
        this.setState({ creating: true });
        // Every end of a request (`endCreation`, its answer) clears this timer with it.
        this.silentTimer = setTimeout(
            () => this.setState({ notice: noPasskeyDialogOnAddText(this.offerApp()) }),
            PASSKEY_SILENT_MS
        );
        const created = await request;
        // Ended ("Abbrechen", a new login, the page left): its form is gone, whatever the
        // browser answers.
        if (this.unmounted || creation !== this.creation) return;
        this.creationWaiting = false;
        clearTimeout(this.silentTimer);
        // The browser answered: the hint for a missing dialog no longer applies.
        this.setState({ creating: false, notice: null });
        if (!created.ok) {
            // The form stays for another try. A dialog that ended without a passkey is no
            // error, but need not be the member's doing (WebKit without a recent click), so it
            // says that nothing happened.
            const { kind, message } = created;
            this.setState({
                busy: false,
                problem:
                    kind === "exists"
                        ? message
                        : kind === "failed"
                          ? passkeyAddFailedText(message, this.offerApp())
                          : null,
                notice: kind === "cancelled" ? PASSKEY_NOT_CREATED : null
            });
            return;
        }
        const result = await client.passkey_register_finish(
            start.ceremony_id,
            created.credential,
            name
        );
        if (this.unmounted) return;
        if (!result.ok) return this.failed(result, { action: "passkey-add", passkey: null });
        this.focusNext = "add";
        // The server set this session's second factor if it had none.
        this.setState(({ passkeys, secondFactor }) => ({
            busy: false,
            adding: null,
            passkeys: [result.passkey, ...(passkeys ?? [])],
            secondFactor: secondFactor ?? "Passkey"
        }));
    };

    private rename = async () => {
        const client = this.props.g.qaClient;
        const { renaming, busy } = this.state;
        if (!client || renaming === null || busy) return;
        const name = cleanPasskeyName(renaming.name);
        if (name === null) {
            this.setState({ problem: INVALID_NAME_MESSAGE });
            return;
        }
        this.startBusy();
        const result = await client.passkey_rename(renaming.id, name);
        if (this.unmounted) return;
        if (!result.ok) return this.failed(result, null);
        this.replacePasskey(result.passkey);
        this.setStateAndFocus({ busy: false, renaming: null }, `rename-${renaming.id}`);
    };

    private delete = async (id: string) => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        this.startBusy();
        const result = await client.passkey_delete(id);
        if (this.unmounted) return;
        if (!result.ok) return this.failed(result, { action: "passkey-delete", passkey: id });
        if (await this.endedWith("Passkey")) return;
        this.focusNext = "passkeys";
        this.setState(({ passkeys }) => ({
            busy: false,
            deleting: null,
            passkeys: (passkeys ?? []).filter((item) => item.id !== id)
        }));
    };

    /**
     * Whether removing a factor of `kind` ended this session, which then leaves /ich: the server
     * ends the sessions that proved the removed factor, and its answer does not say whether this
     * was one of them (for passkeys it cannot know which one this session proved).
     */
    private endedWith = async (kind: SecondFactorKind): Promise<boolean> => {
        const client = this.props.g.qaClient;
        if (!client || this.state.secondFactor !== kind) return false;
        const session = await client.auth_session();
        if (this.unmounted) return true;
        if (session.ok || session.code !== "no_session") return false;
        this.leave(loginPath(ICH_PATH));
        return true;
    };

    private totpConfirmed = (confirmedAt: number) =>
        // The server set this session's second factor if it had none.
        this.setState(({ secondFactor }) => ({
            totpConfirmedAt: confirmedAt,
            secondFactor: secondFactor ?? "Totp",
            notice: TOTP_ADDED
        }));

    /** An app set up meanwhile elsewhere (`totp_exists`): shown as it is. */
    private totpFound = (confirmedAt: number) => this.setState({ totpConfirmedAt: confirmedAt });

    private totpRemoved = async () => {
        // Busy and the app still shown, as `delete()`: a changed factor loads the logins' list
        // again, which would find this session ended and leave without the way back to the login.
        // A request of the passkeys that runs meanwhile keeps its own busy and focus.
        const mine = !this.state.busy;
        if (mine) this.startBusy();
        if (await this.endedWith("Totp")) return;
        this.setState({
            totpConfirmedAt: null,
            notice: TOTP_REMOVED,
            ...(mine ? { busy: false } : {})
        });
    };

    /**
     * Ends this session (or every one), then goes to `target`: "/" after "Abmelden", the login
     * page for a new login that comes back to the change it was for.
     */
    private logout = async (everywhere: boolean, target = "/") => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        this.startBusy();
        const result = everywhere ? await client.logout_all() : await client.logout();
        if (this.unmounted) return;
        // Without a session there is nothing left to end.
        if (!result.ok && result.code !== "no_session") return this.failed(result, null);
        this.leave(target);
    };

    /** The session ended: forgets the account and goes to `target`. */
    private leave = (target: string) => {
        // The meetings cache holds what this account may see (planned meetings, members-only
        // links); it goes before any page can show it again.
        this.props.g.qaClient?.settleMeetingsCache("");
        // Leaves /ich first: logged out there, it would send the member to the login without
        // the way back to the form.
        route(target);
        this.props.onLoggedOut();
    };

    private relogin = (request: FactorRequest) =>
        this.logout(false, loginPath(factorTarget(request)));

    private renderRelogin = (action: FactorAction, passkey: string | null = null) => (
        <LoginRelogin
            action={action}
            busy={this.state.busy}
            onRelogin={() => this.relogin({ action, passkey })}
        />
    );

    private renderPasskey = (passkey: PasskeyInfo) => {
        const { renaming, deleting, busy, relogin } = this.state;
        if (renaming?.id === passkey.id) {
            return (
                <li key={passkey.id} className="LoginPasskeyItem">
                    <Input
                        aria-label="Name des Passkeys"
                        ref={this.focusOnShow}
                        value={renaming.name}
                        disabled={busy}
                        onValueChange={(name) =>
                            this.setState({ renaming: { id: passkey.id, name } })
                        }
                        onKeyDown={(event) => {
                            if (event.key === "Enter") this.rename();
                            if (event.key === "Escape") {
                                this.setStateAndFocus({ renaming: null }, `rename-${passkey.id}`);
                            }
                        }}
                    />
                    <div className="LoginActions">
                        <Button variant="primary" size="sm" loading={busy} onClick={this.rename}>
                            Speichern
                        </Button>
                        <Button
                            size="sm"
                            disabled={busy}
                            onClick={() =>
                                this.setStateAndFocus(
                                    { renaming: null, problem: null },
                                    `rename-${passkey.id}`
                                )
                            }
                        >
                            Abbrechen
                        </Button>
                    </div>
                </li>
            );
        }
        // The question is read with the focused button ("Abbrechen" first), not only its label.
        const question = `delete-question-${passkey.id}`;
        return (
            <li key={passkey.id} className="LoginPasskeyItem">
                <b>{passkey.name}</b>
                <span>
                    eingerichtet am {formatDay(passkey.created_at)},{" "}
                    {passkey.last_used_at === null
                        ? "noch nie benutzt"
                        : `zuletzt benutzt am ${formatDay(passkey.last_used_at)}`}
                </span>
                {deleting === passkey.id ? (
                    <div>
                        <p id={question}>
                            Passkey „{passkey.name}“ wirklich löschen? Danach kannst du ihn nicht
                            mehr für den zweiten Schritt bei der Anmeldung verwenden.
                            {this.isLastFactor() && ` ${LAST_FACTOR_REMOVED}`}
                            {this.state.secondFactor === "Passkey" && ` ${DELETE_ENDS_THIS_LOGIN}`}
                        </p>
                        <div className="LoginActions">
                            <Button
                                variant="primary"
                                tone="red"
                                size="sm"
                                loading={busy}
                                aria-describedby={question}
                                onClick={() => this.delete(passkey.id)}
                            >
                                Löschen
                            </Button>
                            <Button
                                size="sm"
                                disabled={busy}
                                aria-describedby={question}
                                data-focus={`delete-cancel-${passkey.id}`}
                                onClick={() =>
                                    this.setStateAndFocus(
                                        { deleting: null },
                                        `delete-${passkey.id}`
                                    )
                                }
                            >
                                Abbrechen
                            </Button>
                        </div>
                    </div>
                ) : relogin?.action === "passkey-delete" && relogin.passkey === passkey.id ? (
                    this.renderRelogin("passkey-delete", passkey.id)
                ) : (
                    <div className="LoginActions">
                        <Button
                            size="sm"
                            disabled={busy}
                            data-focus={`rename-${passkey.id}`}
                            onClick={() =>
                                this.setState({
                                    renaming: { id: passkey.id, name: passkey.name },
                                    deleting: null,
                                    problem: null,
                                    notice: null
                                })
                            }
                        >
                            Umbenennen
                        </Button>
                        <Button
                            size="sm"
                            disabled={busy}
                            data-focus={`delete-${passkey.id}`}
                            onClick={() =>
                                // "Abbrechen" first: the safe choice for a stray Enter.
                                this.setStateAndFocus(
                                    {
                                        deleting: passkey.id,
                                        renaming: null,
                                        problem: null,
                                        notice: null
                                    },
                                    `delete-cancel-${passkey.id}`
                                )
                            }
                        >
                            Löschen
                        </Button>
                    </div>
                )}
            </li>
        );
    };

    /** Whether the account has a second factor (a passkey or a confirmed Authenticator-App). */
    private hasFactor = () =>
        (this.state.passkeys ?? []).length > 0 || this.state.totpConfirmedAt !== null;

    /** Whether the account's only second factor is a single passkey. */
    private isLastFactor = () =>
        (this.state.passkeys ?? []).length === 1 && this.state.totpConfirmedAt === null;

    private renderAdd = () => {
        const { adding, busy, loginTooOld } = this.state;
        if (!passkeysSupported()) {
            // Passkeys made elsewhere stay listed, renamed and deleted here.
            return <p>Dieser Browser kann keine Passkeys einrichten.</p>;
        }
        // An open form stays: the server decides when "Weiter" is pressed.
        if (adding === null && loginTooOld) return this.renderRelogin("passkey-add");
        if (adding === null) {
            return (
                <div className="LoginActions">
                    <Button
                        disabled={busy}
                        data-focus="add"
                        onClick={() =>
                            this.setState({
                                adding: defaultPasskeyName(navigator.userAgent, new Date()),
                                problem: null,
                                notice: null
                            })
                        }
                    >
                        Passkey hinzufügen
                    </Button>
                </div>
            );
        }
        return (
            <form
                className="LoginForm"
                noValidate
                onSubmit={(event) => {
                    event.preventDefault();
                    this.add();
                }}
            >
                {!this.hasFactor() && (
                    <Message showIcon type="warning" role="none">
                        <span id="first-factor-passkey">{firstFactorWarning("Passkey")}</span>
                    </Message>
                )}
                <label htmlFor="new-passkey-name">Name des neuen Passkeys</label>
                <Input
                    id="new-passkey-name"
                    // The focus lands here: the warning above is read with the field.
                    aria-describedby={this.hasFactor() ? undefined : "first-factor-passkey"}
                    ref={this.focusOnShow}
                    value={adding}
                    disabled={busy}
                    onValueChange={(value) => this.setState({ adding: value })}
                />
                <div className="LoginActions">
                    <Button type="submit" variant="primary" loading={busy}>
                        Weiter
                    </Button>
                    <Button
                        // Usable while the browser is asked: some never answer.
                        disabled={busy && !this.state.creating}
                        onClick={() => {
                            this.endCreation();
                            this.setStateAndFocus(
                                {
                                    adding: null,
                                    busy: false,
                                    creating: false,
                                    problem: null,
                                    notice: null
                                },
                                this.state.loginTooOld ? "relogin-passkey-add" : "add"
                            );
                        }}
                    >
                        Abbrechen
                    </Button>
                </div>
            </form>
        );
    };

    render = () => {
        const { email, passkeys, loadProblem, problem, notice, busy, confirmLogoutAll, relogin } =
            this.state;
        if (loadProblem !== null) {
            const { loadFailures } = this.state;
            return (
                <div className="LoginSecurity">
                    <h1>Anmeldung</h1>
                    {/* Keyed by the failures: a retry that fails again inserts a new alert,
                        which is announced; an unchanged one would not be. The button stays
                        outside it, so the focus can come back to it. */}
                    <Message key={loadFailures} showIcon type="error">
                        {loadFailures > 1 ? `${RETRY_FAILED} ${loadProblem}` : loadProblem}
                    </Message>
                    <div className="LoginActions">
                        <Button loading={busy} disabled={busy} onClick={this.load}>
                            Erneut versuchen
                        </Button>
                    </div>
                </div>
            );
        }
        if (passkeys === null) {
            return (
                <div className="LoginSecurity">
                    <h1>Anmeldung</h1>
                    <Loader content="Lädt…" />
                </div>
            );
        }
        return (
            <div className="LoginSecurity">
                <h1>Anmeldung</h1>
                <p>
                    {email === null ? (
                        "Angemeldet, ohne hinterlegte E-Mail-Adresse."
                    ) : (
                        <>
                            Angemeldet als <b>{email}</b>
                        </>
                    )}
                </p>
                <h2 tabIndex={-1} data-focus="passkeys">
                    Passkeys
                </h2>
                {passkeys.length === 0 ? (
                    <p>{PASSKEYS_INTRO}</p>
                ) : (
                    <ul className="LoginPasskeys">{passkeys.map(this.renderPasskey)}</ul>
                )}
                {problem && (
                    <Message showIcon type="error">
                        {problem}
                    </Message>
                )}
                {/* Always on the page: a live region inserted together with its text is not
                    reliably announced. */}
                <div role="status" className="LoginNotice">
                    {notice && (
                        <Message showIcon type="info" role="none">
                            {notice}
                        </Message>
                    )}
                </div>
                {this.renderAdd()}
                {this.state.totpAvailable && (
                    <LoginTotp
                        // A string: Preact matches a key of 0 like none, and would make the
                        // section anew whenever the passkeys' part above changes its shape.
                        key={`forms-${this.state.totpForms}`}
                        g={this.props.g}
                        confirmedAt={this.state.totpConfirmedAt}
                        firstFactor={!this.hasFactor()}
                        endsThisLogin={this.state.secondFactor === "Totp"}
                        loginTooOld={this.state.loginTooOld}
                        relogin={
                            relogin?.action === "totp-add" || relogin?.action === "totp-delete"
                                ? relogin.action
                                : null
                        }
                        reloginBusy={busy}
                        openOnMount={this.state.openTotp}
                        onRelogin={(action) => this.relogin({ action, passkey: null })}
                        onFailed={(failure, action) =>
                            this.failed(failure, { action, passkey: null })
                        }
                        onConfirmed={this.totpConfirmed}
                        onFound={this.totpFound}
                        onRemoved={this.totpRemoved}
                        lastFactor={(this.state.passkeys ?? []).length === 0}
                    />
                )}
                {/* Right above "Abmelden", which ends this page's own login. */}
                <LoginSessions
                    g={this.props.g}
                    onSessionLost={this.props.onSessionLost}
                    factors={`${passkeys.map((passkey) => passkey.id).join(" ")} ${this.state.totpConfirmedAt}`}
                />
                {/* Focusable: it takes the focus of "Erneut versuchen" when the logins' list goes
                    away (LoginSessions). */}
                <h2 tabIndex={-1}>Abmelden</h2>
                {confirmLogoutAll ? (
                    <>
                        <p id="logout-all-question">
                            Du wirst auf allen Geräten abgemeldet, auch hier.
                        </p>
                        <div className="LoginActions">
                            <Button
                                variant="primary"
                                tone="red"
                                loading={busy}
                                aria-describedby="logout-all-question"
                                onClick={() => this.logout(true)}
                            >
                                Überall abmelden
                            </Button>
                            <Button
                                disabled={busy}
                                aria-describedby="logout-all-question"
                                data-focus="logout-all-cancel"
                                onClick={() =>
                                    this.setStateAndFocus({ confirmLogoutAll: false }, "logout-all")
                                }
                            >
                                Abbrechen
                            </Button>
                        </div>
                    </>
                ) : (
                    <div className="LoginActions">
                        <Button disabled={busy} onClick={() => this.logout(false)}>
                            Abmelden
                        </Button>
                        <Button
                            disabled={busy}
                            data-focus="logout-all"
                            onClick={() =>
                                this.setStateAndFocus(
                                    { confirmLogoutAll: true, problem: null },
                                    "logout-all-cancel"
                                )
                            }
                        >
                            Überall abmelden
                        </Button>
                    </div>
                )}
            </div>
        );
    };
}
