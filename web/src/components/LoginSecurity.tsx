import { Component } from "preact";
import { route } from "preact-router";
import type { AccountState, AuthFailure } from "../api";
import type { PasskeyInfo } from "../apiTypes/PasskeyInfo";
import type { SessionMethod } from "../apiTypes/SessionMethod";
import {
    ADD_PASSKEY_TARGET,
    AUTH_POLICY,
    cleanPasskeyName,
    defaultPasskeyName,
    formatDay,
    INVALID_NAME_MESSAGE,
    loginPath,
    RETRY_FAILED,
    wantsNewPasskey
} from "../auth";
import { RememberedFocus } from "../focus";
import { PASSKEY_NOT_CREATED, passkeysSupported } from "../passkeys";
import { G } from "../types";
import { Button, Input, Loader, Message } from "./ui";

/** The explanation when the login is too old to add a passkey (the server's limit). */
export const RELOGIN_TO_ADD_PASSKEY = `Zum Einrichten eines Passkeys musst du dich in den letzten ${
    AUTH_POLICY.recent_login_ms / 60_000
} Minuten angemeldet haben. Melde dich dafür neu an, danach kannst du den Passkey gleich hinzufügen.`;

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
    /** How this session logged in; null before it loaded. */
    readonly method: SessionMethod | null;
    readonly passkeys: PasskeyInfo[] | null;
    readonly loadProblem: string | null;
    /** Loads that failed in a row: from the second on, the message says so. */
    readonly loadFailures: number;
    /** The passkey being renamed and the name typed so far. */
    readonly renaming: { readonly id: string; readonly name: string } | null;
    /** The passkey whose deletion waits for confirmation. */
    readonly deleting: string | null;
    /** The name typed for a new passkey; set, the form for it shows. */
    readonly adding: string | null;
    /** The login is too old to add a passkey (`reauth_required`): a new login comes first. */
    readonly loginTooOld: boolean;
    readonly confirmLogoutAll: boolean;
    readonly busy: boolean;
    readonly problem: string | null;
    /** A hint that is no error: the passkey dialog ended without a passkey. */
    readonly notice: string | null;
}

/** Added to the question before a passkey is deleted when this session is a passkey login:
 * the server ends the sessions of the passkey's logins with it. */
export const DELETE_ENDS_THIS_LOGIN =
    "Hast du dich hier mit diesem Passkey angemeldet, wirst du dabei abgemeldet.";

/** "Anmeldung" on /ich: the login email, the passkeys and the logout buttons. */
export default class LoginSecurity extends Component<LoginSecurityProps, LoginSecurityState> {
    state: LoginSecurityState = {
        email: null,
        method: null,
        passkeys: null,
        loadProblem: null,
        loadFailures: 0,
        renaming: null,
        deleting: null,
        adding: null,
        loginTooOld: false,
        confirmLogoutAll: false,
        busy: false,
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
    /** Came back from "Neu anmelden und Passkey hinzufügen": the form opens at once. */
    private openAddForm = false;
    /** Shows the new login when the current one gets too old while the page is open. */
    private loginAgeTimer: ReturnType<typeof setTimeout> | undefined;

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
        if (wantsNewPasskey(window.location.search)) {
            // Once: a reload or a bookmark of /ich does not open it again.
            this.openAddForm = true;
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
    };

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
     * Loads the login email and the passkeys. After a failed load, "Erneut versuchen" runs it
     * again with the message and the button left in place (the button only disabled), so a
     * repeated failure gives the focus back to the button; a load that works moves a lost
     * focus to the passkeys, since the button is gone then.
     */
    private load = async () => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        const again = this.state.loadProblem !== null;
        if (again) this.startBusy();
        const [session, passkeys] = await Promise.all([client.auth_session(), client.passkeys()]);
        if (this.unmounted) return;
        if (!session.ok) return this.failed(session, true);
        if (!passkeys.ok) return this.failed(passkeys, true);
        const openForm = this.openAddForm && passkeysSupported();
        this.openAddForm = false;
        this.watchLoginAge(session.session.recent_login_left_ms);
        // An opened form takes the focus itself (its name field).
        if (again && !openForm && this.focusBeforeBusy.isLost()) this.focusNext = "passkeys";
        this.setState({
            busy: false,
            loadProblem: null,
            loadFailures: 0,
            email: session.session.email,
            method: session.session.method,
            passkeys: passkeys.passkeys,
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
     * Replaces "Passkey hinzufügen" with the new login. When that button had the focus, the
     * focus moves to its successor, which carries the explanation as its description.
     */
    private loginGotTooOld = () => {
        const add = (this.base as HTMLElement | undefined)?.querySelector('[data-focus="add"]');
        if (add && add === document.activeElement) {
            this.setStateAndFocus({ loginTooOld: true }, "relogin");
        } else {
            this.setState({ loginTooOld: true });
        }
    };

    /** A lost session goes to the login; anything else is shown here. */
    private failed = (failure: AuthFailure, loading = false) => {
        if (failure.code === "no_session") {
            this.props.onSessionLost();
            return;
        }
        if (failure.code === "reauth_required") {
            // The explanation with its button replaces the form and the server's text.
            clearTimeout(this.loginAgeTimer);
            this.setStateAndFocus(
                { busy: false, adding: null, loginTooOld: true, problem: null },
                "relogin"
            );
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
        const start = await client.passkey_register_start();
        if (this.unmounted) return;
        if (!start.ok) return this.failed(start);
        const created = await this.props.g.passkeyCeremonies.create(start.options);
        if (this.unmounted) return;
        if (!created.ok) {
            // The form stays for another try. A dialog that ended without a passkey is no
            // error, but need not be the member's doing (WebKit without a recent click), so it
            // says that nothing happened.
            const { kind, message } = created;
            this.setState({
                busy: false,
                problem: kind === "exists" || kind === "failed" ? message : null,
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
        if (!result.ok) return this.failed(result);
        this.focusNext = "add";
        this.setState(({ passkeys }) => ({
            busy: false,
            adding: null,
            passkeys: [result.passkey, ...(passkeys ?? [])]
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
        if (!result.ok) return this.failed(result);
        this.replacePasskey(result.passkey);
        this.setStateAndFocus({ busy: false, renaming: null }, `rename-${renaming.id}`);
    };

    private delete = async (id: string) => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        this.startBusy();
        const result = await client.passkey_delete(id);
        if (this.unmounted) return;
        if (!result.ok) return this.failed(result);
        if (this.state.method === "Passkey") {
            // The server ended this session with the passkey if it logged in with it, and the
            // answer does not say which passkey that was: the session itself does.
            const session = await client.auth_session();
            if (this.unmounted) return;
            if (!session.ok && session.code === "no_session") {
                this.leave(loginPath("/ich"));
                return;
            }
        }
        this.focusNext = "passkeys";
        this.setState(({ passkeys }) => ({
            busy: false,
            deleting: null,
            passkeys: (passkeys ?? []).filter((item) => item.id !== id)
        }));
    };

    /**
     * Ends this session (or every one), then goes to `target`: "/" after "Abmelden", the login
     * page for a new login that comes back to the form for a new passkey.
     */
    private logout = async (everywhere: boolean, target = "/") => {
        const client = this.props.g.qaClient;
        if (!client || this.state.busy) return;
        this.startBusy();
        const result = everywhere ? await client.logout_all() : await client.logout();
        if (this.unmounted) return;
        // Without a session there is nothing left to end.
        if (!result.ok && result.code !== "no_session") return this.failed(result);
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

    private relogin = () => this.logout(false, loginPath(ADD_PASSKEY_TARGET));

    private renderPasskey = (passkey: PasskeyInfo) => {
        const { renaming, deleting, busy } = this.state;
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
                            Passkey „{passkey.name}“ wirklich löschen? Danach kannst du dich damit
                            nicht mehr anmelden.
                            {this.state.method === "Passkey" && ` ${DELETE_ENDS_THIS_LOGIN}`}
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

    private renderAdd = () => {
        const { adding, busy, loginTooOld } = this.state;
        if (!passkeysSupported()) {
            // Passkeys made elsewhere stay listed, renamed and deleted here.
            return (
                <p>
                    Dieser Browser kann keine Passkeys einrichten. Du kannst dich weiter mit einem
                    Link per E-Mail anmelden.
                </p>
            );
        }
        if (adding === null && loginTooOld) {
            // An open form stays: the server decides when "Weiter" is pressed.
            return (
                <>
                    {/* No alert: when it replaces the form, the focus goes to the button, which
                        carries the text as its description. */}
                    <Message showIcon type="info" role="none" className="LoginRelogin">
                        <span id="relogin-reason">{RELOGIN_TO_ADD_PASSKEY}</span>
                    </Message>
                    <div className="LoginActions">
                        <Button
                            loading={busy}
                            disabled={busy}
                            aria-describedby="relogin-reason"
                            data-focus="relogin"
                            onClick={this.relogin}
                        >
                            Neu anmelden und Passkey hinzufügen
                        </Button>
                    </div>
                </>
            );
        }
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
                <label htmlFor="new-passkey-name">Name des neuen Passkeys</label>
                <Input
                    id="new-passkey-name"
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
                        disabled={busy}
                        onClick={() =>
                            this.setStateAndFocus(
                                { adding: null, problem: null, notice: null },
                                this.state.loginTooOld ? "relogin" : "add"
                            )
                        }
                    >
                        Abbrechen
                    </Button>
                </div>
            </form>
        );
    };

    render = () => {
        const { email, passkeys, loadProblem, problem, notice, busy, confirmLogoutAll } =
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
                    <p>
                        Mit einem Passkey meldest du dich ohne E-Mail an, mit Fingerabdruck, Gesicht
                        oder PIN deines Geräts.
                    </p>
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
                <h2>Abmelden</h2>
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
