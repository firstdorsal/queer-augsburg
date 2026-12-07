// The own login (magic links and passkeys): pure helpers shared by the login pages, the
// "Anmeldung" section on /ich and the API client. Server side: server/src/auth/.
import type { AuthFailure } from "./api";
import type { AuthErrorCode } from "./apiTypes/AuthErrorCode";
import type { AuthPolicy } from "./apiTypes/AuthPolicy";
import authPolicy from "./apiTypes/authPolicy.json";
import type { SecondFactorKind } from "./apiTypes/SecondFactorKind";

/**
 * The server's rules of the login: lifetimes, limits and waits (server/src/auth/policy.rs,
 * generated). The website states and follows these, never copies of them.
 */
export const AUTH_POLICY: AuthPolicy = authPolicy;

/**
 * A policy time in whole minutes as German text: `one` for a single minute ("eine Minute" as
 * a duration, "einer Minute" after "nach" or "von"), "N Minuten" otherwise.
 */
export const minutesText = (ms: number, one: "eine Minute" | "einer Minute"): string =>
    ms === 60_000 ? one : `${ms / 60_000} Minuten`;

/** The member's own page: "Anmeldung" and "Mitgliedschaft". */
export const ICH_PATH = "/ich";

/** Where a login lands when no (valid) target was requested. */
export const DEFAULT_REDIRECT = ICH_PATH;

/**
 * Whether `value` is a key of `record`. The records list every value of a generated union, so
 * a value the server adds is a compile error until the website knows it.
 */
const isKeyOf = <T extends string>(record: Record<T, true>, value: unknown): value is T =>
    typeof value === "string" && Object.prototype.hasOwnProperty.call(record, value);

/** The longest `redirect_to` the server accepts, in UTF-8 bytes. */
const MAX_REDIRECT_BYTES = 512;

/** Any origin does as the base a path is resolved against: only whether the result stays on
 * it and which path it has count. */
const REDIRECT_BASE = "https://website.invalid/";

/** Every `%XX` of a parsed URL's path (ASCII only: the parser escapes everything else) as
 * its byte, read as UTF-8. */
const percentDecoded = (path: string): string => {
    const bytes: number[] = [];
    for (let at = 0; at < path.length; ) {
        const hex = path.slice(at + 1, at + 3);
        if (path[at] === "%" && /^[0-9A-Fa-f]{2}$/.test(hex)) {
            bytes.push(parseInt(hex, 16));
            at += 3;
        } else {
            bytes.push(path.charCodeAt(at));
            at += 1;
        }
    }
    return new TextDecoder().decode(new Uint8Array(bytes));
};

const isLoginPage = (path: string): boolean => /^\/login(?:\/|$)/.test(path);

/**
 * A same-origin path to go to after the login. Mirrors `valid_redirect` in
 * server/src/auth/redirect.rs, both pinned by server/src/redirect_cases.json: a path starting
 * with a single "/", at most 512 bytes, no backslash, no control character, and, resolved as
 * a browser resolves it, on the website and not under /login (that would loop), also not
 * through dot segments or percent escapes. Anything else gives the default, so a crafted link
 * can never send a fresh session to another site.
 */
export const isValidRedirect = (raw: string): boolean => {
    if (!raw.startsWith("/") || raw.startsWith("//")) return false;
    if (new TextEncoder().encode(raw).length > MAX_REDIRECT_BYTES) return false;
    // Unicode "Cc" is what Rust's char::is_control() tests.
    if (raw.includes("\\") || /\p{Cc}/u.test(raw)) return false;
    let target: URL;
    try {
        target = new URL(raw, REDIRECT_BASE);
    } catch {
        return false;
    }
    return (
        target.origin === new URL(REDIRECT_BASE).origin &&
        !isLoginPage(percentDecoded(target.pathname))
    );
};

export const safeRedirect = (raw: string | null | undefined): string =>
    raw !== null && raw !== undefined && isValidRedirect(raw) ? raw : DEFAULT_REDIRECT;

/** The login page that comes back to `path` afterwards. */
export const loginPath = (path: string): string =>
    isValidRedirect(path) && path !== DEFAULT_REDIRECT
        ? `/login?redirect_to=${encodeURIComponent(path)}`
        : "/login";

/**
 * The magic-link token from the address's fragment ("#token=…", as the server mails it).
 * The fragment never reaches a server, and the verify page removes it before its first request.
 */
export const fragmentToken = (hash: string): string | null => {
    const token = new URLSearchParams(hash.replace(/^#/, "")).get("token")?.trim();
    return token ? token : null;
};

/** Where the token of a link waits while its second step is open (`sessionStorage`). */
const LINK_TOKEN_KEY = "login_link_token";

/**
 * Keeps the token of the link whose second step opened. A phone that reloads the tab while the
 * member reads a code in another app would otherwise lose it: the address no longer has it.
 * It is kept for a link's lifetime from the step's first opening (the link was mailed before,
 * so it ends no later); opening the step again for the same link keeps that time. A storage
 * that refuses (private mode) leaves the page working without it.
 */
export const storeLinkToken = (token: string, now = Date.now()): void => {
    if (keptLinkToken(now) === token) return;
    try {
        sessionStorage.setItem(
            LINK_TOKEN_KEY,
            JSON.stringify({ token, expires_at: now + AUTH_POLICY.magic_link_lifetime_ms })
        );
    } catch {
        // The page works without it; only a reload loses the link.
    }
};

/** Forgets the kept token: the login succeeded, the link is dead, or the page was left. */
export const forgetLinkToken = (): void => {
    try {
        sessionStorage.removeItem(LINK_TOKEN_KEY);
    } catch {
        // Nothing could be kept either.
    }
};

/** The kept token while its time lasts; a stale or unreadable entry is removed. */
const keptLinkToken = (now: number): string | null => {
    let raw: string | null;
    try {
        raw = sessionStorage.getItem(LINK_TOKEN_KEY);
    } catch {
        return null;
    }
    if (raw === null) return null;
    let kept: { token?: unknown; expires_at?: unknown } | null = null;
    try {
        kept = JSON.parse(raw);
    } catch {
        // Unreadable: removed below.
    }
    if (
        typeof kept?.token === "string" &&
        kept.token !== "" &&
        typeof kept.expires_at === "number" &&
        kept.expires_at > now
    ) {
        return kept.token;
    }
    forgetLinkToken();
    return null;
};

/** A link's token, and whether it was kept for an open second step (`storeLinkToken`). */
export interface LinkToken {
    readonly token: string;
    /** Kept: the member confirmed the link before, the step opened. */
    readonly kept: boolean;
}

/**
 * Reads the token and replaces the address with `cleanPath` at once, so the token stays
 * neither in the history nor in the address bar while the page asks the server about it.
 * Without a token in the address, the one kept for an open second step; another token in the
 * address replaces a kept one, which is of another link.
 */
export const takeFragmentToken = (
    location: Pick<Location, "hash">,
    history: Pick<History, "replaceState">,
    cleanPath: string,
    now = Date.now()
): LinkToken | null => {
    const token = fragmentToken(location.hash);
    if (location.hash !== "") history.replaceState(null, "", cleanPath);
    const kept = keptLinkToken(now);
    if (token === null) return kept === null ? null : { token: kept, kept: true };
    if (kept !== null && kept !== token) forgetLinkToken();
    return { token, kept: false };
};

/**
 * Answers after which a link logs in no more, whatever is tried with it: only a new one helps.
 */
export const DEAD_LINK_CODES: ReadonlyArray<AuthFailure["code"]> = [
    "link_invalid",
    "link_expired",
    "link_used",
    "link_void"
];

/**
 * The address is the contact address of a member without login email (409): neither another
 * try nor a new link to it can log in until the board sets the login email.
 */
export const NEEDS_BOARD_CODE: AuthFailure["code"] = "account_needs_board";

const SECOND_FACTOR_KINDS: Record<SecondFactorKind, true> = { Passkey: true, Totp: true };

const isSecondFactorKind = (kind: unknown): kind is SecondFactorKind =>
    isKeyOf(SECOND_FACTOR_KINDS, kind);

/**
 * The second factors an answer names, of the kinds this bundle knows. A server from before the
 * second factor sends none (absent is none), a newer one may send kinds this bundle cannot
 * ask for.
 */
export const knownSecondFactors = (kinds: unknown): SecondFactorKind[] =>
    Array.isArray(kinds) ? kinds.filter(isSecondFactorKind) : [];

/** The second factor a session proved; null for none, also when an older server names none. */
export const knownSecondFactor = (kind: unknown): SecondFactorKind | null =>
    isSecondFactorKind(kind) ? kind : null;

/** A code of the Authenticator-App as the server takes it: the app's digits, nothing else (the
 * field already removed spaces). */
export const isTotpCode = (code: string): boolean =>
    new RegExp(`^[0-9]{${AUTH_POLICY.totp_digits}}$`).test(code);

/** A code that is not the app's number of digits, before anything is sent. */
export const TOTP_CODE_MESSAGE = `Bitte gib den ${AUTH_POLICY.totp_digits}-stelligen Code aus deiner Authenticator-App ein.`;

const AUTH_ERROR_CODES: Record<AuthErrorCode, true> = {
    no_session: true,
    invalid_email: true,
    invalid_redirect: true,
    rate_limited: true,
    link_invalid: true,
    link_expired: true,
    link_used: true,
    ceremony_invalid: true,
    passkey_rejected: true,
    passkey_exists: true,
    too_many_passkeys: true,
    invalid_name: true,
    not_found: true,
    origin_rejected: true,
    internal: true,
    reauth_required: true,
    account_needs_board: true,
    invalid_request: true,
    second_factor_required: true,
    second_factor_rejected: true,
    link_void: true,
    session_not_found: true,
    totp_exists: true
};

export const isAuthErrorCode = (code: unknown): code is AuthErrorCode =>
    isKeyOf(AUTH_ERROR_CODES, code);

// The server's `message` is the text of every error it answers. The texts below are for what
// the website finds out before or without an answer.

/** An empty email field, before anything is sent. */
export const INVALID_EMAIL_MESSAGE = "Bitte gib eine gültige E-Mail-Adresse ein.";

/** A passkey name the server would refuse, before the passkey dialog: the server's own
 * `invalid_name` text (pinned by server/src/passkey_name_cases.json). */
export const INVALID_NAME_MESSAGE = `Der Name muss 1 bis ${AUTH_POLICY.max_passkey_name_chars} Zeichen lang sein.`;

export const NETWORK_MESSAGE = "Keine Verbindung zum Server. Bitte versuche es später noch einmal.";

/**
 * A request to /api/auth/ that the server does not know (a plain 404 instead of an
 * `AuthErrorBody`): this bundle is newer than the server, e.g. a service worker that still
 * serves it after the server went back to the version before the own login.
 */
export const OUTDATED_MESSAGE = "Die Seite ist veraltet. Bitte lade sie neu.";

/** What a new login on /ich is for (the server asks for a recent one before each). */
export type FactorAction = "passkey-add" | "passkey-delete" | "totp-add" | "totp-delete";

const FACTOR_ACTIONS: Record<FactorAction, true> = {
    "passkey-add": true,
    "passkey-delete": true,
    "totp-add": true,
    "totp-delete": true
};

/** The action a new login is for, with the passkey to delete. */
export interface FactorRequest {
    readonly action: FactorAction;
    /** The id of the passkey, for `passkey-delete`. */
    readonly passkey: string | null;
}

/** Where a new login for `request` comes back to: /ich, which then goes on with it. */
export const factorTarget = ({ action, passkey }: FactorRequest): string => {
    const query = new URLSearchParams({ factor: action });
    if (passkey !== null) query.set("passkey", passkey);
    return `${ICH_PATH}?${query}`;
};

/** The action `search` (the address's query) asks /ich to go on with, if any. */
export const wantedFactorAction = (search: string): FactorRequest | null => {
    const query = new URLSearchParams(search);
    const action = query.get("factor");
    return isKeyOf(FACTOR_ACTIONS, action) ? { action, passkey: query.get("passkey") } : null;
};

/**
 * The server accepted the login, but the account does not load: `loggedOut` means the browser
 * did not keep the session cookie (cookies blocked), `unreachable` that the server did not
 * answer the next request. The mailed link is used up by then, so a new one is needed.
 */
export const loginNotLoadedMessage = (state: "loggedOut" | "unreachable"): string =>
    state === "loggedOut"
        ? "Die Anmeldung war erfolgreich, aber dein Browser hat sie nicht gespeichert. Erlaube Cookies für diese Website und fordere einen neuen Link an."
        : "Die Anmeldung war erfolgreich, aber dein Konto konnte gerade nicht geladen werden. Bitte versuche es gleich noch einmal.";

/**
 * Put before a failure that "Erneut versuchen" ran into again. The same text again would look
 * like nothing happened; the alert carrying it is also inserted anew, so it is announced.
 */
export const RETRY_FAILED = "Auch der erneute Versuch hat nicht geklappt.";

/** Unicode White_Space, what Rust's `str::trim` removes (`String.prototype.trim` also removes
 * U+FEFF, and keeps U+0085). */
const AROUND_WHITE_SPACE = /^\p{White_Space}+|\p{White_Space}+$/gu;

/** A passkey name as the server stores it (`auth::passkey_name`: trimmed, 1 to
 * `max_passkey_name_chars` characters, no control characters), or null when the server would
 * refuse it with `invalid_name`. Pinned by server/src/passkey_name_cases.json. */
export const cleanPasskeyName = (raw: string): string | null => {
    const name = raw.replace(AROUND_WHITE_SPACE, "");
    const length = [...name].length;
    return length >= 1 && length <= AUTH_POLICY.max_passkey_name_chars && !/\p{Cc}/u.test(name)
        ? name
        : null;
};

/** The device's kind from its user agent, e.g. "iPhone"; "Passkey" when unknown. */
const deviceName = (userAgent: string): string => {
    // Order matters: Android agents also say "Linux", iOS agents "like Mac OS X".
    if (/iPhone/.test(userAgent)) return "iPhone";
    if (/iPad/.test(userAgent)) return "iPad";
    if (/Android/.test(userAgent)) return "Android";
    if (/Macintosh|Mac OS X/.test(userAgent)) return "Mac";
    if (/Windows/.test(userAgent)) return "Windows";
    if (/CrOS/.test(userAgent)) return "ChromeOS";
    if (/Linux/.test(userAgent)) return "Linux";
    return "Passkey";
};

/** A proposal the member can change before the passkey is made: "iPhone vom 13.11.2026". */
export const defaultPasskeyName = (userAgent: string, date: Date): string => {
    const day = String(date.getDate()).padStart(2, "0");
    const month = String(date.getMonth() + 1).padStart(2, "0");
    return `${deviceName(userAgent)} vom ${day}.${month}.${date.getFullYear()}`;
};

/** A date of the passkey list, "13.11.2026" (the member's own time zone). */
export const formatDay = (ms: number): string =>
    new Date(ms).toLocaleDateString("de-DE", {
        day: "2-digit",
        month: "2-digit",
        year: "numeric"
    });

/**
 * Whether the page runs as an app added to an iOS home screen. Such an app has its own cookie
 * jar, and a mailed link opens in Safari, so the app itself cannot log in.
 */
export const isIosHomeScreenApp = (
    browserNavigator: Navigator & { standalone?: boolean } = navigator
): boolean => browserNavigator.standalone === true;
