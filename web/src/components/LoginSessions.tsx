import { Component } from "preact";
import type { AccountState } from "../api";
import type { DeviceKind } from "../apiTypes/DeviceKind";
import type { SessionDevice } from "../apiTypes/SessionDevice";
import type { SessionInfo } from "../apiTypes/SessionInfo";
import { formatDay, RETRY_FAILED } from "../auth";
import { RememberedFocus } from "../focus";
import { G } from "../types";
import { Button, Message } from "./ui";

export const SESSIONS_INTRO =
    "Hier siehst du, auf welchen Geräten du angemeldet bist. Browser und Gerät erkennen wir nur ungefähr (ein iPad etwa als Mac), bei älteren Anmeldungen gar nicht. Kennst du eine Anmeldung nicht, beende sie: Dort bist du dann abgemeldet.";

/** Marks the session of this page, right after its device. */
export const THIS_SESSION = "Diese Anmeldung, in diesem Browser.";
/** After the mark: this session has no button of its own, "Abmelden" ends it. */
export const THIS_SESSION_ENDS = "Du beendest sie unten mit „Abmelden“.";

/** Said in the status region when a session ended. */
export const SESSION_ENDED = "Anmeldung beendet.";

/** A session whose device the server does not know: from before it stored one, or unrecognised. */
export const UNKNOWN_DEVICE = "Unbekanntes Gerät";

const KIND_TEXTS: Record<DeviceKind, string> = {
    Desktop: "Computer",
    Phone: "Smartphone",
    Tablet: "Tablet"
};

/**
 * "Firefox auf Windows (Computer)", with what the server knows of it. Browser and system are
 * names of products and shown as the server gives them; a kind this page does not know (from a
 * newer server) is left out.
 */
export const deviceText = ({ browser, os, kind }: SessionDevice): string => {
    const name = browser !== null && os !== null ? `${browser} auf ${os}` : (browser ?? os);
    const kindText = kind === null ? null : (KIND_TEXTS[kind] ?? null);
    if (name === null) return kindText ?? UNKNOWN_DEVICE;
    return kindText === null ? name : `${name} (${kindText})`;
};

interface LoginSessionsProps {
    readonly g: G;
    /** The session is gone (401): reload the account, which sends the page to the login. */
    readonly onSessionLost: () => Promise<AccountState>;
    /**
     * Names the account's second factors. When it changes the list loads again: removing a
     * factor ends the sessions that proved it, and the first one ends every session without one.
     */
    readonly factors: string;
}
interface LoginSessionsState {
    /** As the server orders them; null before its first answer. */
    readonly sessions: SessionInfo[] | null;
    /** The server has no list (one of the way back): nothing is shown. */
    readonly outdated: boolean;
    /** The id of the session being ended. */
    readonly ending: string | null;
    /** Why ending a session failed. */
    readonly problem: string | null;
    /**
     * Why the list could not be loaded; shown only while there is no list, so a load the member
     * did not start (the page visible again, a changed factor) keeps a shown list silent.
     */
    readonly loadProblem: string | null;
    /** Loads that failed in a row: a new alert for each, and from the second on it says so. */
    readonly loadFailures: number;
    /** "Erneut versuchen" runs. */
    readonly retrying: boolean;
    readonly notice: string | null;
}

/** What a load was started for, said once the latest load has its answer. */
type LoadPurpose = { readonly kind: "ended"; readonly id: string } | { readonly kind: "retried" };

/**
 * "Deine Anmeldungen" on /ich: the account's logins with their devices; any but this one can be
 * ended. Nothing is pushed: the list loads again after ending one, when the second factors
 * change, and when the page becomes visible again.
 */
export default class LoginSessions extends Component<LoginSessionsProps, LoginSessionsState> {
    state: LoginSessionsState = {
        sessions: null,
        outdated: false,
        ending: null,
        problem: null,
        loadProblem: null,
        loadFailures: 0,
        retrying: false,
        notice: null
    };

    private unmounted = false;
    /** Counts the loads: only the latest one's answer is shown. */
    private loads = 0;
    /** What the running loads were started for: the latest answer says it. */
    private purpose: LoadPurpose | null = null;
    /** The heading takes the focus after the next render (see `focusHeadingIfLost`). */
    private focusHeading = false;
    /** The control that had the focus when the member started an end or a retry. */
    private focusBefore = new RememberedFocus();

    componentDidMount = () => {
        // For React's double mount, which the redesign's account area has (PLAN.md, Neighbours).
        this.unmounted = false;
        document.addEventListener("visibilitychange", this.visibilityChanged);
        void this.load();
    };

    componentDidUpdate = (previous: LoginSessionsProps, previousState: LoginSessionsState) => {
        if (previous.factors !== this.props.factors) void this.load();
        if (this.focusHeading) {
            this.focusHeading = false;
            this.focusBefore.forget();
            (this.base as HTMLElement | undefined)?.querySelector("h2")?.focus();
            return;
        }
        if (previousState.retrying && !this.state.retrying) this.focusBefore.restore();
    };

    componentWillUnmount = () => {
        this.unmounted = true;
        document.removeEventListener("visibilitychange", this.visibilityChanged);
    };

    private visibilityChanged = () => {
        if (document.visibilityState === "visible") void this.load();
    };

    /**
     * The control the member used goes away with the answer (the ended session's row,
     * "Erneut versuchen"): the heading takes the focus, unless the member moved it elsewhere.
     */
    private focusHeadingIfLost = () => {
        if (this.focusBefore.isLost()) this.focusHeading = true;
    };

    /**
     * Whether a control of this section goes away with the answer and its focus must move: for
     * a load the member started, the focus is still on its control or lost; for any other load,
     * the focus is in this section (a focus on the body is left alone, the page must not jump).
     */
    private focusGoesWith = (done: LoadPurpose | null) => {
        if (done !== null) return this.focusBefore.isLost();
        const active = document.activeElement;
        return active !== null && ((this.base as Node | undefined)?.contains(active) ?? false);
    };

    private load = async (purpose: LoadPurpose | null = null) => {
        const client = this.props.g.qaClient;
        if (!client) return;
        const run = ++this.loads;
        if (purpose !== null) this.purpose = purpose;
        const result = await client.sessions();
        if (this.unmounted || run !== this.loads) return;
        const done = this.purpose;
        this.purpose = null;
        // An end's buttons stay waiting until the load that says what became of it answers.
        const ended = done?.kind === "ended" ? { ending: null } : {};
        if (!result.ok) {
            if (result.code === "no_session") {
                this.setState(ended);
                this.props.onSessionLost();
                return;
            }
            if (result.code === "outdated") {
                // The section goes away: a focus in it goes to the next section's heading
                // ("Abmelden"), not to the page's start.
                const next = this.focusGoesWith(done)
                    ? (this.base as Element | undefined)?.nextElementSibling
                    : null;
                this.setState({ outdated: true, retrying: false, ...ended }, () => {
                    if (next instanceof HTMLElement) next.focus();
                });
                return;
            }
            if (done?.kind === "ended") {
                // The session has ended; only the list could not be loaded again.
                this.focusHeadingIfLost();
                this.setState(({ sessions }) => ({
                    sessions: (sessions ?? []).filter((session) => session.id !== done.id),
                    notice: SESSION_ENDED,
                    ending: null
                }));
                return;
            }
            // Said for the first load and for "Erneut versuchen" only: a load the member did not
            // start (the page visible again, a changed factor) neither repeats an alert nor
            // adds "Auch der erneute Versuch …", and keeps a shown list silent.
            const { sessions, loadProblem } = this.state;
            if (done?.kind !== "retried" && (sessions !== null || loadProblem !== null)) return;
            this.setState(({ loadFailures }) => ({
                loadProblem: result.message,
                loadFailures: loadFailures + 1,
                retrying: false
            }));
            return;
        }
        if (done !== null) this.focusHeadingIfLost();
        // "Erneut versuchen" goes away also when a load the member did not start brings the list.
        else if (this.state.loadProblem !== null && this.focusGoesWith(null))
            this.focusHeading = true;
        this.setState({
            sessions: result.sessions,
            outdated: false,
            loadProblem: null,
            loadFailures: 0,
            retrying: false,
            ...(done?.kind === "ended" ? { notice: SESSION_ENDED } : {}),
            ...ended
        });
    };

    private retry = () => {
        this.focusBefore.remember(this.base);
        this.setState({ retrying: true });
        void this.load({ kind: "retried" });
    };

    /**
     * Ends a session, then loads the list again; one that has ended meanwhile is no error. The
     * buttons wait until that load (or a later one that took its place) answers.
     */
    private end = async (id: string) => {
        const client = this.props.g.qaClient;
        if (!client || this.state.ending !== null) return;
        this.focusBefore.remember(this.base);
        this.setState({ ending: id, problem: null, notice: null });
        const result = await client.session_revoke(id);
        if (this.unmounted) return;
        if (!result.ok && result.code === "no_session") {
            this.props.onSessionLost();
            return;
        }
        if (!result.ok && result.code !== "session_not_found") {
            this.setState({ ending: null, problem: result.message });
            return;
        }
        await this.load({ kind: "ended", id });
    };

    // The passkey list's row classes, on purpose: /ich gets no SCSS change before the redesign.
    private renderSession = (session: SessionInfo) => {
        const { ending } = this.state;
        const device = `session-${session.id}-device`;
        const end = `session-${session.id}-end`;
        return (
            <li key={session.id} className="LoginPasskeyItem">
                <b id={device}>{deviceText(session.device)}</b>
                {session.current && (
                    <span>
                        <b>{THIS_SESSION}</b> {THIS_SESSION_ENDS}
                    </span>
                )}
                <span>
                    angemeldet am {formatDay(session.created_at)}, zuletzt aktiv am{" "}
                    {formatDay(session.last_seen_at)}
                </span>
                {!session.current && (
                    <div className="LoginActions">
                        <Button
                            id={end}
                            size="sm"
                            loading={ending === session.id}
                            disabled={ending !== null && ending !== session.id}
                            // "Beenden Firefox auf Windows (Computer)": each row's own.
                            aria-labelledby={`${end} ${device}`}
                            onClick={() => this.end(session.id)}
                        >
                            Beenden
                        </Button>
                    </div>
                )}
            </li>
        );
    };

    render = () => {
        const { sessions, outdated, problem, loadProblem, loadFailures, retrying, notice } =
            this.state;
        // Nothing until the first answer, so a server without the list never shows its heading.
        if (outdated || (sessions === null && loadProblem === null)) return null;
        return (
            <div className="LoginSessions">
                <h2 tabIndex={-1}>Deine Anmeldungen</h2>
                {sessions === null ? (
                    <>
                        {/* Keyed by the failures: a retry that fails again inserts a new
                            alert, which is announced. */}
                        <Message key={loadFailures} showIcon type="error">
                            {loadFailures > 1 ? `${RETRY_FAILED} ${loadProblem}` : loadProblem}
                        </Message>
                        <div className="LoginActions">
                            <Button loading={retrying} disabled={retrying} onClick={this.retry}>
                                Erneut versuchen
                            </Button>
                        </div>
                    </>
                ) : (
                    <>
                        <p>{SESSIONS_INTRO}</p>
                        <ul className="LoginPasskeys">{sessions.map(this.renderSession)}</ul>
                        {problem && (
                            <Message showIcon type="error">
                                {problem}
                            </Message>
                        )}
                    </>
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
            </div>
        );
    };
}
