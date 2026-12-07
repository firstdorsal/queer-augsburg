import type { RegistrationResponseJSON } from "@simplewebauthn/browser";
import type { AdminCreateMemberResponseBody } from "./apiTypes/AdminCreateMemberResponseBody";
import type { AuthErrorBody } from "./apiTypes/AuthErrorBody";
import type { AuthErrorCode } from "./apiTypes/AuthErrorCode";
import { ConfirmSendEmailResponseBody } from "./apiTypes/ConfirmSendEmailResponseBody";
import type { CreateDocumentGroupRequestBody } from "./apiTypes/CreateDocumentGroupRequestBody";
import type { CreateDocumentRequestBody } from "./apiTypes/CreateDocumentRequestBody";
import type { CreateMeetingsErrorBody } from "./apiTypes/CreateMeetingsErrorBody";
import type { CreateMeetingsRequestBody } from "./apiTypes/CreateMeetingsRequestBody";
import type { CreateMeetingsResponseBody } from "./apiTypes/CreateMeetingsResponseBody";
import type { CreatePlaceRequestBody } from "./apiTypes/CreatePlaceRequestBody";
import type { CreatePlaceResponseBody } from "./apiTypes/CreatePlaceResponseBody";
import type { DeleteDocumentGroupRequestBody } from "./apiTypes/DeleteDocumentGroupRequestBody";
import type { DeleteDocumentRequestBody } from "./apiTypes/DeleteDocumentRequestBody";
import { EmailAttachment } from "./apiTypes/EmailAttachment";
import type { GetDocumentVersionsResponseBody } from "./apiTypes/GetDocumentVersionsResponseBody";
import type { GetDocumentsResponseBody } from "./apiTypes/GetDocumentsResponseBody";
import { GetMeetingsResponseBody } from "./apiTypes/GetMeetingsResponseBody";
import type { GetPlacesResponseBody } from "./apiTypes/GetPlacesResponseBody";
import { GetUsersResponseBody } from "./apiTypes/GetUsersResponseBody";
import type { MagicLinkInspectResponseBody } from "./apiTypes/MagicLinkInspectResponseBody";
import type { MagicLinkRequestBody } from "./apiTypes/MagicLinkRequestBody";
import type { MagicLinkTokenBody } from "./apiTypes/MagicLinkTokenBody";
import type { MagicLinkVerifyRequestBody } from "./apiTypes/MagicLinkVerifyRequestBody";
import type { MagicLinkVerifyResponseBody } from "./apiTypes/MagicLinkVerifyResponseBody";
import { Meeting } from "./apiTypes/Meeting";
import type { MeetingLinkResponseBody } from "./apiTypes/MeetingLinkResponseBody";
import { MeetingTypeQuery } from "./apiTypes/MeetingTypeQuery";
import { MembershipStatus } from "./apiTypes/MembershipStatus";
import type { NewMeeting } from "./apiTypes/NewMeeting";
import type { OrderDocumentGroupsRequestBody } from "./apiTypes/OrderDocumentGroupsRequestBody";
import type { OrderGroupDocumentsRequestBody } from "./apiTypes/OrderGroupDocumentsRequestBody";
import type { PasskeyDeleteRequestBody } from "./apiTypes/PasskeyDeleteRequestBody";
import type { PasskeyInfo } from "./apiTypes/PasskeyInfo";
import type { PasskeyRegisterFinishRequestBody } from "./apiTypes/PasskeyRegisterFinishRequestBody";
import type { PasskeyRegisterStartResponseBody } from "./apiTypes/PasskeyRegisterStartResponseBody";
import type { PasskeyRenameRequestBody } from "./apiTypes/PasskeyRenameRequestBody";
import type { PasskeyResponseBody } from "./apiTypes/PasskeyResponseBody";
import type { PasskeySecondFactorStartResponseBody } from "./apiTypes/PasskeySecondFactorStartResponseBody";
import type { PasskeysResponseBody } from "./apiTypes/PasskeysResponseBody";
import type { Place } from "./apiTypes/Place";
import type { RenameDocumentGroupRequestBody } from "./apiTypes/RenameDocumentGroupRequestBody";
import type { SearchDocumentsResponseBody } from "./apiTypes/SearchDocumentsResponseBody";
import type { SecondFactorBody } from "./apiTypes/SecondFactorBody";
import { SendEmailPreviewResponseBody } from "./apiTypes/SendEmailPreviewResponseBody";
import type { SessionResponseBody } from "./apiTypes/SessionResponseBody";
import type { SessionRevokeRequestBody } from "./apiTypes/SessionRevokeRequestBody";
import type { SessionsResponseBody } from "./apiTypes/SessionsResponseBody";
import type { SetDocumentGroupsRequestBody } from "./apiTypes/SetDocumentGroupsRequestBody";
import { SubmittedMember } from "./apiTypes/SubmittedMember";
import type { TotpRegisterFinishRequestBody } from "./apiTypes/TotpRegisterFinishRequestBody";
import type { TotpRegisterStartResponseBody } from "./apiTypes/TotpRegisterStartResponseBody";
import type { TotpResponseBody } from "./apiTypes/TotpResponseBody";
import { User } from "./apiTypes/User";
import type { WikiDocument } from "./apiTypes/WikiDocument";
import { isAuthErrorCode, NETWORK_MESSAGE, OUTDATED_MESSAGE } from "./auth";
import { isAssertionStart, isRegisterStart } from "./passkeyOptions";

/** Whose meetings the cache holds: a user id, or "" for nobody logged in. */
export const MEETINGS_CACHE_OWNER = "meetings_cache_owner";

/** The localStorage key of the meetings cache of one type. */
export const meetingsCacheKey = (meeting_type: MeetingTypeQuery): string =>
    // v4: meetings have place_to_be_announced (v3: place_id/online, optional location).
    `meetings_cache_v4_${meeting_type}`;

/** How long the editor waits for the session check before it counts as unanswered. */
const SESSION_CHECK_TIMEOUT_MS = 3_000;

interface MeetingsCache {
    meetings: Meeting[];
    total_count: number;
    /** Server's last_updated timestamp - use this for delta sync, not client time */
    last_updated: number | null;
}

/**
 * Check if the app is running as an installed PWA
 */
function isPwaInstalled(): boolean {
    return (
        window.matchMedia("(display-mode: standalone)").matches ||
        (window.navigator as Navigator & { standalone?: boolean }).standalone === true ||
        document.referrer.includes("android-app://")
    );
}

export type CreateMeetingsResult =
    | { readonly ok: true; readonly meetings: Meeting[] }
    | {
          readonly ok: false;
          /** rejected/failed: nothing was created. unknown: some meetings may exist. */
          readonly kind: "rejected" | "failed" | "unknown";
          /** Zero-based index of the offending meeting, if the server named one. */
          readonly index: number | null;
          /** German text for the member. */
          readonly message: string;
      };

/**
 * `network`: no answer at all. `outdated`: the server does not know the route (a plain 404),
 * so this bundle is newer than the server. `unexpected`: an answer without a known error code.
 */
export type AuthFailure = {
    readonly ok: false;
    readonly code: AuthErrorCode | "network" | "outdated" | "unexpected";
    /** 0 without an answer. */
    readonly status: number;
    /** German text for the member. */
    readonly message: string;
    /** Seconds from `Retry-After` of a 429. */
    readonly retryAfter: number | null;
};

export type AuthResult<T> = ({ readonly ok: true } & T) | AuthFailure;

/**
 * Who is logged in. `loggedOut` only when the server says so; `unreachable` when it gave no
 * usable answer (offline, a restart), which says nothing about the session.
 */
export type OwnAccount =
    | { readonly state: "loggedIn"; readonly user: User }
    | { readonly state: "loggedOut" }
    | { readonly state: "unreachable" };
export type AccountState = OwnAccount["state"];

/**
 * The session as the editor's check sees it: `loggedOut` only when the server says so
 * (`no_session`); `unreachable` for no or another answer, e.g. during a server restart.
 */
export type SessionCheck = "live" | "loggedOut" | "unreachable";

/** Whose the meetings cache is after `account` (see `QaClient.settleMeetingsCache`). */
export const meetingsCacheOwner = (account: OwnAccount): string | null =>
    account.state === "loggedIn" ? account.user._id : account.state === "loggedOut" ? "" : null;

const authFailure = (
    code: AuthFailure["code"],
    status: number,
    message: string,
    retryAfter: number | null = null
): AuthFailure => ({ ok: false, code, status, message, retryAfter });

const unexpectedMessage = (status: number) =>
    `Unerwartete Antwort vom Server (Fehler ${status}). Bitte versuche es später noch einmal.`;

/**
 * The failure of a GET without a body: 400 `invalid_request` is `outdated`, the answer of the way
 * back's server to a route of the login it does not know (a plain 404 is `outdated` already).
 */
const wayBackRoute = (failure: AuthFailure): AuthFailure =>
    failure.code === "invalid_request" && failure.status === 400
        ? authFailure("outdated", failure.status, OUTDATED_MESSAGE)
        : failure;

/**
 * A success whose body is not what the route answers. Logged by what is wrong, never with the
 * body, which may hold a secret (the Authenticator-App's key).
 */
const malformedAnswer = (
    path: string,
    answer: { readonly status: number },
    wrong: string
): AuthFailure => {
    console.error(`/api/auth/${path}/ answered something else: ${wrong}`);
    return authFailure("unexpected", answer.status, unexpectedMessage(answer.status));
};

/**
 * Asks the browser to look for a new service worker at once. A bundle that the server does not
 * fit is served by the active service worker; the one of the server's own version takes over
 * only after the browser checked for it and installed its precache, so checking now makes the
 * reload that `OUTDATED_MESSAGE` asks for load the right bundle sooner. Never throws.
 */
export const checkForNewServiceWorker = async (
    container: Pick<ServiceWorkerContainer, "getRegistration"> | undefined = typeof navigator ===
    "undefined"
        ? undefined
        : navigator.serviceWorker
): Promise<void> => {
    try {
        await (await container?.getRegistration())?.update();
    } catch (error) {
        console.error("Checking for a new service worker failed:", error);
    }
};

const retryAfterSeconds = (res: Response): number | null => {
    const value = res.headers.get("Retry-After");
    return value !== null && /^\d+$/.test(value.trim()) ? Number(value.trim()) : null;
};

export class QaClient {
    qaEndpoint: string;

    /** Bumped whenever the meetings cache is dropped, so a fetch begun before does not write
     * the old state back. */
    private meetingsCacheGeneration = 0;
    private meetingsCacheSettled: () => void = () => {};
    /** Resolves at the first `settleMeetingsCache`: until then nobody knows whose cache it is,
     * so `get_meetings` does not read it. */
    private meetingsCacheOwnerKnown = new Promise<void>((resolve) => {
        this.meetingsCacheSettled = resolve;
    });

    constructor(qaEndpoint: string) {
        this.qaEndpoint = qaEndpoint;
    }

    init = async () => {
        // Caches of older versions have an older meeting shape.
        const current = [
            meetingsCacheKey("Active"),
            meetingsCacheKey("Planned"),
            MEETINGS_CACHE_OWNER
        ];
        Object.keys(localStorage)
            .filter((key) => key.startsWith("meetings_cache_") && !current.includes(key))
            .forEach((key) => localStorage.removeItem(key));
    };

    /**
     * Get cached meetings for a type, or null if not cached
     */
    private getCachedMeetings = (meeting_type: MeetingTypeQuery): MeetingsCache | null => {
        const cached = localStorage.getItem(meetingsCacheKey(meeting_type));
        if (!cached) return null;
        try {
            return JSON.parse(cached) as MeetingsCache;
        } catch {
            return null;
        }
    };

    /**
     * Save meetings to cache
     */
    private setCachedMeetings = (
        meeting_type: MeetingTypeQuery,
        meetings: Meeting[],
        total_count: number,
        last_updated: number | null,
        generation: number
    ): void => {
        // Dropped since this fetch began (logout, another account, a change): stays dropped.
        if (generation !== this.meetingsCacheGeneration) return;
        const cacheKey = meetingsCacheKey(meeting_type);
        const cache: MeetingsCache = {
            meetings,
            total_count,
            last_updated
        };
        try {
            localStorage.setItem(cacheKey, JSON.stringify(cache));
        } catch (e) {
            // localStorage might be full, log and continue
            console.warn("Failed to cache meetings:", e);
        }
    };

    /**
     * Invalidate the meetings cache for a specific type or all types
     */
    invalidateMeetingsCache = (meeting_type?: MeetingTypeQuery): void => {
        this.meetingsCacheGeneration++;
        if (meeting_type) {
            localStorage.removeItem(meetingsCacheKey(meeting_type));
        } else {
            localStorage.removeItem(meetingsCacheKey("Active"));
            localStorage.removeItem(meetingsCacheKey("Planned"));
        }
    };

    /**
     * Says whose meetings the cache may serve: `owner` is the logged-in user's id, "" for
     * nobody, null when the server could not tell (offline: the cache stays as it is). The
     * cache holds what the server showed its owner (planned meetings for editors,
     * members-only links for members), so the cache of anyone else is dropped: after a
     * logout, an expired session or another login on this device.
     */
    settleMeetingsCache = (owner: string | null): void => {
        try {
            if (owner !== null && localStorage.getItem(MEETINGS_CACHE_OWNER) !== owner) {
                this.invalidateMeetingsCache();
                localStorage.setItem(MEETINGS_CACHE_OWNER, owner);
            }
        } catch (error) {
            // Without storage there is no cache to protect either.
            console.warn("Meetings cache unavailable:", error);
        } finally {
            this.meetingsCacheSettled();
        }
    };

    /** The public iCal feed (published meetings only). */
    icalFeedUrl = (): string => `${this.qaEndpoint}/api/ical_feed/`;

    /** Published meetings as small JSON, for AI assistants (named in the bulk prompt). */
    meetingsOverviewUrl = (): string => `${this.qaEndpoint}/api/meetings_overview/`;

    /**
     * Meetings starting at `from` (ms) or later, straight from the server: never from the
     * offline cache, and failures are thrown. For checks that must not run on stale data,
     * like the duplicate check of the bulk import.
     */
    get_upcoming_meetings = async (
        meeting_type: MeetingTypeQuery,
        from: number
    ): Promise<Meeting[]> => {
        const res = await fetch(
            `${this.qaEndpoint}/api/get_meetings/?t=${meeting_type}&from=${Math.floor(from)}`,
            { credentials: "include" }
        );
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const body: GetMeetingsResponseBody = await res.json();
        return body.meetings;
    };

    /**
     * Fetch meetings from API
     */
    private fetchMeetings = async (
        meeting_type: MeetingTypeQuery,
        from_index?: number,
        limit?: number | null,
        since?: number
    ): Promise<GetMeetingsResponseBody> => {
        let url = `${this.qaEndpoint}/api/get_meetings/?t=${meeting_type}`;

        if (from_index !== undefined && from_index > 0) {
            url += `&i=${from_index}`;
        }
        if (limit !== undefined && limit !== null) {
            url += `&l=${limit}`;
        }
        if (since !== undefined) {
            url += `&since=${since}`;
        }

        const res = await fetch(url, {
            credentials: "include"
        });

        if (!res.ok) {
            throw new Error(`HTTP ${res.status}`);
        }

        return res.json();
    };

    /**
     * Merge delta updates into cached meetings
     */
    private mergeDeltaUpdates = (
        cached: MeetingsCache,
        updates: Meeting[],
        newTotalCount: number,
        serverLastUpdated: number | null
    ): MeetingsCache => {
        const meetingsMap = new Map<string, Meeting>();

        // Add all cached meetings
        for (const meeting of cached.meetings) {
            meetingsMap.set(meeting._id, meeting);
        }

        // Apply updates (add/update/remove deleted)
        for (const meeting of updates) {
            if (meeting.deleted_at) {
                // Remove deleted meetings
                meetingsMap.delete(meeting._id);
            } else {
                // Add or update meeting
                meetingsMap.set(meeting._id, meeting);
            }
        }

        return {
            meetings: Array.from(meetingsMap.values()),
            total_count: newTotalCount,
            // Use server's last_updated if available, otherwise keep existing
            last_updated: serverLastUpdated ?? cached.last_updated
        };
    };

    /**
     * Get meetings - behavior depends on whether app is installed as PWA:
     * - PWA: Cache all meetings locally, use delta sync
     * - Browser: Fetch paginated data on demand
     *
     * Note: Delta sync has a limitation with status-changed meetings.
     * If a meeting's status changes (e.g., Active to Planned), it won't
     * appear in delta sync because the server filters by status first.
     * The count mismatch check partially handles this by triggering a
     * full refresh when counts don't match. However, if meetings move
     * between statuses symmetrically (one Active->Planned, one Planned->Active),
     * the count stays the same but caches may be stale. User-initiated changes
     * clear the cache via invalidateMeetingsCache().
     */
    get_meetings = async (
        from_index: number,
        limit: number | null,
        meeting_type: MeetingTypeQuery = "Active"
    ): Promise<GetMeetingsResponseBody> => {
        const isPwa = isPwaInstalled();

        if (!isPwa) {
            // Guest/browser mode: fetch paginated data directly from API
            // No caching to minimize storage, load only what's needed
            try {
                return await this.fetchMeetings(meeting_type, from_index, limit);
            } catch (error) {
                // Try to return cached data if available (offline support)
                await this.meetingsCacheOwnerKnown;
                const cached = this.getCachedMeetings(meeting_type);
                if (cached) {
                    const startIdx = from_index;
                    const endIdx = limit === null ? undefined : from_index + limit;
                    const paginatedMeetings = cached.meetings
                        .filter((m) => !m.deleted_at)
                        .slice(startIdx, endIdx);

                    console.warn("Using cached meetings (offline):", error);
                    return {
                        meetings: paginatedMeetings,
                        selected_total_count: cached.total_count,
                        last_updated: cached.last_updated
                    };
                }
                throw error;
            }
        }

        // PWA mode: cache all meetings and use delta sync. The cache is read once its owner is
        // known (one request to get_own_user, made by App at the same time).
        await this.meetingsCacheOwnerKnown;
        const generation = this.meetingsCacheGeneration;
        const cached = this.getCachedMeetings(meeting_type);

        try {
            if (cached && cached.last_updated !== null) {
                // Try delta sync - fetch only meetings changed since last sync
                const deltaResponse = await this.fetchMeetings(
                    meeting_type,
                    undefined,
                    undefined,
                    cached.last_updated
                );

                let updatedCache: MeetingsCache;

                if (deltaResponse.meetings.length > 0) {
                    // Merge updates into cache
                    const serverLastUpdated = deltaResponse.last_updated;
                    updatedCache = this.mergeDeltaUpdates(
                        cached,
                        deltaResponse.meetings,
                        deltaResponse.selected_total_count,
                        serverLastUpdated
                    );
                    this.setCachedMeetings(
                        meeting_type,
                        updatedCache.meetings,
                        updatedCache.total_count,
                        updatedCache.last_updated,
                        generation
                    );
                } else if (deltaResponse.selected_total_count !== cached.total_count) {
                    // Count mismatch but no updates - something's wrong, do full refresh
                    const fullResponse = await this.fetchMeetings(meeting_type);
                    const fullLastUpdated = fullResponse.last_updated;
                    this.setCachedMeetings(
                        meeting_type,
                        fullResponse.meetings,
                        fullResponse.selected_total_count,
                        fullLastUpdated,
                        generation
                    );
                    updatedCache = {
                        meetings: fullResponse.meetings,
                        total_count: fullResponse.selected_total_count,
                        last_updated: fullLastUpdated
                    };
                } else {
                    // No changes, use existing cache
                    updatedCache = cached;
                }

                // Return paginated results from cache
                const startIdx = from_index;
                const endIdx = limit === null ? undefined : from_index + limit;
                const paginatedMeetings = updatedCache.meetings
                    .filter((m) => !m.deleted_at)
                    .slice(startIdx, endIdx);

                return {
                    meetings: paginatedMeetings,
                    selected_total_count: updatedCache.total_count,
                    last_updated: updatedCache.last_updated
                };
            } else {
                // No cache or no last_updated - fetch all meetings
                const response = await this.fetchMeetings(meeting_type);
                const responseLastUpdated = response.last_updated;
                this.setCachedMeetings(
                    meeting_type,
                    response.meetings,
                    response.selected_total_count,
                    responseLastUpdated,
                    generation
                );

                // Return paginated results
                const startIdx = from_index;
                const endIdx = limit === null ? undefined : from_index + limit;
                const paginatedMeetings = response.meetings
                    .filter((m) => !m.deleted_at)
                    .slice(startIdx, endIdx);

                return {
                    meetings: paginatedMeetings,
                    selected_total_count: response.selected_total_count,
                    last_updated: response.last_updated
                };
            }
        } catch (error) {
            // Offline or error - use cache if available
            if (cached) {
                const startIdx = from_index;
                const endIdx = limit === null ? undefined : from_index + limit;
                const paginatedMeetings = cached.meetings
                    .filter((m) => !m.deleted_at)
                    .slice(startIdx, endIdx);

                console.warn("Using cached meetings (offline/error):", error);
                return {
                    meetings: paginatedMeetings,
                    selected_total_count: cached.total_count,
                    last_updated: cached.last_updated
                };
            }
            throw error;
        }
    };

    get_users = async (
        from_index: number,
        limit: number | null,
        search?: string | null,
        sort_by?: string | null,
        sort_order?: string | null
    ) => {
        let url = `${this.qaEndpoint}/api/get_users/?i=${from_index}${
            limit === null ? "" : "&l=" + limit
        }`;

        if (search && search.trim()) {
            url += `&s=${encodeURIComponent(search)}`;
        }

        if (sort_by) {
            url += `&sb=${encodeURIComponent(sort_by)}`;
        }

        if (sort_order) {
            url += `&so=${encodeURIComponent(sort_order)}`;
        }

        const res = await fetch(url, {
            credentials: "include"
        });
        const users: GetUsersResponseBody = await res.json();
        return users;
    };

    /** Saves a meeting. Never throws; on rejection the server explains why (German text). */
    update_meeting = async (
        meeting: Meeting
    ): Promise<{ ok: true; meeting: Meeting } | { ok: false; message: string }> => {
        const result = await this.sendJson(`${this.qaEndpoint}/api/update_meeting/`, {
            meeting
        });
        // Invalidate cache since meeting data may have changed
        this.invalidateMeetingsCache();
        if (!result.ok) return result;
        return { ok: true, meeting: result.body as Meeting };
    };

    get_places = async (): Promise<Place[]> => {
        const res = await fetch(`${this.qaEndpoint}/api/places/`, { credentials: "include" });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const body: GetPlacesResponseBody = await res.json();
        return body.places;
    };

    /** Creates a place, or returns the existing one with the same name (`created: false`). */
    create_place = async (
        place: CreatePlaceRequestBody
    ): Promise<({ ok: true } & CreatePlaceResponseBody) | { ok: false; message: string }> => {
        const result = await this.sendJson(`${this.qaEndpoint}/api/create_place/`, place);
        if (!result.ok) return result;
        return { ok: true, ...(result.body as CreatePlaceResponseBody) };
    };

    /** The join link of an online meeting incl. members-only links (verified members only).
     * Never throws; `status` 0 means no answer from the server. */
    get_meeting_link = async (
        meeting_id: string
    ): Promise<{ ok: true; url: string | null } | { ok: false; status: number }> => {
        try {
            const res = await fetch(
                `${this.qaEndpoint}/api/meeting_link/?m=${encodeURIComponent(meeting_id)}`,
                { credentials: "include" }
            );
            if (!res.ok) return { ok: false, status: res.status };
            const body: MeetingLinkResponseBody = await res.json();
            return { ok: true, url: body.url };
        } catch (error) {
            console.error("get_meeting_link failed:", error);
            return { ok: false, status: 0 };
        }
    };

    /** GETs JSON with the session. Never throws; `status` 0 means no answer from the server. */
    private getJson = async <T>(
        url: string
    ): Promise<{ ok: true; body: T } | { ok: false; status: number; message: string }> => {
        try {
            const res = await fetch(url, { credentials: "include" });
            if (!res.ok) {
                const message = await res.text().catch(() => "");
                return { ok: false, status: res.status, message };
            }
            return { ok: true, body: (await res.json()) as T };
        } catch (error) {
            console.error(`GET ${url} failed:`, error);
            return { ok: false, status: 0, message: "Keine Antwort vom Server." };
        }
    };

    /** Groups and documents in display order, without the text. */
    get_documents = async () => {
        const result = await this.getJson<GetDocumentsResponseBody>(
            `${this.qaEndpoint}/api/documents/`
        );
        return result.ok ? { ok: true as const, list: result.body } : result;
    };

    get_document = async (document_id: string) => {
        const result = await this.getJson<WikiDocument>(
            `${this.qaEndpoint}/api/document/?d=${encodeURIComponent(document_id)}`
        );
        return result.ok ? { ok: true as const, document: result.body } : result;
    };

    search_documents = async (query: string) => {
        const result = await this.getJson<SearchDocumentsResponseBody>(
            `${this.qaEndpoint}/api/search_documents/?q=${encodeURIComponent(query)}`
        );
        return result.ok ? { ok: true as const, hits: result.body.hits } : result;
    };

    create_document = async (body: CreateDocumentRequestBody) => {
        const result = await this.sendJson(`${this.qaEndpoint}/api/create_document/`, body);
        return result.ok ? { ok: true as const, document: result.body as WikiDocument } : result;
    };

    get_document_versions = async (document_id: string) => {
        const result = await this.getJson<GetDocumentVersionsResponseBody>(
            `${this.qaEndpoint}/api/document_versions/?d=${encodeURIComponent(document_id)}`
        );
        return result.ok ? { ok: true as const, versions: result.body.versions } : result;
    };

    /** POSTs a change that answers with the new list. */
    private changeDocuments = async <T>(endpoint: string, body: T) => {
        const result = await this.sendJson(`${this.qaEndpoint}/api/${endpoint}/`, body);
        return result.ok
            ? { ok: true as const, list: result.body as GetDocumentsResponseBody }
            : result;
    };

    set_document_groups = (document_id: string, group_ids: string[]) =>
        this.changeDocuments<SetDocumentGroupsRequestBody>("set_document_groups", {
            document_id,
            group_ids
        });

    delete_document = (document_id: string) =>
        this.changeDocuments<DeleteDocumentRequestBody>("delete_document", { document_id });

    create_document_group = (name: string) =>
        this.changeDocuments<CreateDocumentGroupRequestBody>("create_document_group", { name });

    rename_document_group = (group_id: string, name: string) =>
        this.changeDocuments<RenameDocumentGroupRequestBody>("rename_document_group", {
            group_id,
            name
        });

    delete_document_group = (group_id: string) =>
        this.changeDocuments<DeleteDocumentGroupRequestBody>("delete_document_group", {
            group_id
        });

    order_document_groups = (group_ids: string[]) =>
        this.changeDocuments<OrderDocumentGroupsRequestBody>("order_document_groups", {
            group_ids
        });

    order_group_documents = (group_id: string, document_ids: string[]) =>
        this.changeDocuments<OrderGroupDocumentsRequestBody>("order_group_documents", {
            group_id,
            document_ids
        });

    /** POSTs JSON; error bodies are German plain text from the server. Never throws. */
    private sendJson = async (
        url: string,
        body: unknown
    ): Promise<{ ok: true; body: unknown } | { ok: false; message: string }> => {
        try {
            const res = await fetch(url, {
                method: "POST",
                credentials: "include",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(body)
            });
            if (!res.ok) {
                const text = await res.text().catch(() => "");
                return { ok: false, message: text || `Fehler ${res.status}` };
            }
            return { ok: true, body: await res.json() };
        } catch (error) {
            console.error(`POST ${url} failed:`, error);
            return { ok: false, message: "Keine oder ungültige Antwort vom Server." };
        }
    };

    /**
     * Creates meetings in one batch. `rejected` and `failed` guarantee that nothing was
     * created; after `unknown` some meetings may exist, so the list must be checked.
     */
    create_meetings = async (meetings: NewMeeting[]): Promise<CreateMeetingsResult> => {
        const body: CreateMeetingsRequestBody = { meetings };
        let res: Response;
        try {
            res = await fetch(`${this.qaEndpoint}/api/create_meetings/`, {
                method: "POST",
                credentials: "include",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(body)
            });
        } catch (error) {
            console.error("create_meetings request failed:", error);
            return {
                ok: false,
                kind: "unknown",
                index: null,
                message:
                    "Keine Antwort vom Server. Es ist unklar, ob die Treffen angelegt wurden, bitte unter „Geplante Treffen“ prüfen."
            };
        }
        // Any write may have happened from here on, so the cache must go even on errors.
        this.invalidateMeetingsCache();

        if (res.ok) {
            try {
                const created: CreateMeetingsResponseBody = await res.json();
                return { ok: true, meetings: created.meetings };
            } catch (error) {
                console.error("create_meetings returned an unreadable body:", error);
                return {
                    ok: false,
                    kind: "unknown",
                    index: null,
                    message:
                        "Unerwartete Antwort vom Server, bitte unter „Geplante Treffen“ prüfen."
                };
            }
        }

        if (res.status === 401 || res.status === 403 || res.status === 404) {
            return {
                ok: false,
                kind: "rejected",
                index: null,
                message: "Keine Berechtigung, Treffen anzulegen. Bitte neu anmelden."
            };
        }
        const errorBody = await res
            .json()
            .then((value: CreateMeetingsErrorBody) => value)
            .catch(() => null);
        if (errorBody === null) {
            // E.g. a proxy error page: the request may or may not have reached the server.
            return {
                ok: false,
                kind: "unknown",
                index: null,
                message: `Serverfehler (HTTP ${res.status}). Es ist unklar, ob die Treffen angelegt wurden, bitte unter „Geplante Treffen“ prüfen.`
            };
        }
        const kind =
            errorBody.code === "PartiallyCreated"
                ? "unknown"
                : errorBody.code === "Internal"
                  ? "failed"
                  : "rejected";
        return { ok: false, kind, index: errorBody.index, message: errorBody.message };
    };

    delete_meeting = async (meeting: Meeting) => {
        const res = await fetch(`${this.qaEndpoint}/api/update_meeting/`, {
            method: "POST",
            credentials: "include",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ meeting, delete: true })
        });
        const success = res.status === 200;
        if (success) {
            // Invalidate cache since meeting data has changed
            this.invalidateMeetingsCache();
        }
        return success;
    };

    /**
     * Creates a member from the board's JSON. 201 says what became of the login email; any
     * other answer created nothing and carries the server's text (or none).
     */
    admin_create_member = async (
        newMember: string
    ): Promise<
        | ({ readonly ok: true } & AdminCreateMemberResponseBody)
        | { readonly ok: false; readonly message: string }
    > => {
        let res: Response;
        try {
            res = await fetch(`${this.qaEndpoint}/api/admin_create_member/`, {
                method: "POST",
                credentials: "include",
                headers: { "Content-Type": "application/json" },
                body: newMember
            });
        } catch (error) {
            console.error("POST /api/admin_create_member/ failed:", error);
            return { ok: false, message: "Keine Antwort vom Server." };
        }
        if (res.status !== 201) {
            const text = await res.text().catch(() => "");
            return { ok: false, message: text || `Fehler ${res.status}` };
        }
        const body = (await res.json().catch(() => null)) as AdminCreateMemberResponseBody | null;
        if (
            typeof body?.user_id !== "string" ||
            !["Set", "Taken", "Unusable"].includes(body.login_email)
        ) {
            return {
                ok: false,
                message:
                    "Das Mitglied wurde angelegt, aber die Antwort des Servers nennt nicht, was aus seiner Anmelde-E-Mail-Adresse wurde."
            };
        }
        return { ok: true, user_id: body.user_id, login_email: body.login_email };
    };

    /**
     * The logged-in user. Only the server's own "nobody" is `loggedOut`: 401, or 404 for a
     * session whose user is gone. No answer, an error or an unreadable body is `unreachable`.
     */
    own_account = async (): Promise<OwnAccount> => {
        let res: Response;
        try {
            res = await fetch(`${this.qaEndpoint}/api/get_own_user/`, { credentials: "include" });
        } catch (error) {
            console.error("GET /api/get_own_user/ failed:", error);
            return { state: "unreachable" };
        }
        if (res.status === 401 || res.status === 404) return { state: "loggedOut" };
        if (!res.ok) return { state: "unreachable" };
        const user = (await res.json().catch(() => null)) as User | null;
        return typeof user?._id === "string"
            ? { state: "loggedIn", user }
            : { state: "unreachable" };
    };

    update_own_member_data = async (submitted_member: SubmittedMember) => {
        const res = await fetch(`${this.qaEndpoint}/api/update_own_member_data/`, {
            method: "POST",
            credentials: "include",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ member: submitted_member })
        });
        return res;
    };

    update_member_status = async (
        user_id: string,
        new_status: MembershipStatus,
        send_mail: boolean,
        update_reason?: string
    ) => {
        return fetch(`${this.qaEndpoint}/api/update_member_status/`, {
            method: "POST",
            credentials: "include",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
                user_id,
                new_status,
                send_mail,
                update_reason: update_reason?.length ? update_reason : null
            })
        });
    };

    send_email_preview = async (
        subject: string,
        body: string,
        attachments: EmailAttachment[],
        reply_to?: string
    ): Promise<SendEmailPreviewResponseBody> => {
        const res = await fetch(`${this.qaEndpoint}/api/send_email_preview/`, {
            method: "POST",
            credentials: "include",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ subject, body, attachments, reply_to: reply_to || null })
        });
        if (!res.ok) {
            const errorText = await res.text();
            throw new Error(errorText || `HTTP ${res.status}`);
        }
        return res.json();
    };

    confirm_send_email = async (
        preview_id: string,
        verification_code: string,
        testing_mode?: boolean
    ): Promise<ConfirmSendEmailResponseBody> => {
        const res = await fetch(`${this.qaEndpoint}/api/confirm_send_email/`, {
            method: "POST",
            credentials: "include",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ preview_id, verification_code, testing_mode })
        });
        if (!res.ok) {
            const errorText = await res.text();
            throw new Error(errorText || `HTTP ${res.status}`);
        }
        return res.json();
    };

    /**
     * A request to /api/auth/. Never throws: every failure comes back with a code and a German
     * text, the server's `message`. A code this bundle does not know (a newer server) is
     * `unexpected` with that text.
     */
    private authRequest = async <T>(
        method: "GET" | "POST",
        path: string,
        body?: unknown,
        signal?: AbortSignal
    ): Promise<AuthResult<{ body: T; status: number }>> => {
        let res: Response;
        try {
            res = await fetch(`${this.qaEndpoint}/api/auth/${path}/`, {
                method,
                credentials: "include",
                ...(signal === undefined ? {} : { signal }),
                ...(body === undefined
                    ? {}
                    : {
                          headers: { "Content-Type": "application/json" },
                          body: JSON.stringify(body)
                      })
            });
        } catch (error) {
            console.error(`${method} /api/auth/${path}/ failed:`, error);
            return authFailure("network", 0, NETWORK_MESSAGE);
        }
        if (res.ok) {
            if (res.status === 204) return { ok: true, body: undefined as T, status: res.status };
            try {
                return { ok: true, body: (await res.json()) as T, status: res.status };
            } catch {
                return authFailure("unexpected", res.status, unexpectedMessage(res.status));
            }
        }
        const error = (await res.json().catch(() => null)) as Partial<AuthErrorBody> | null;
        if (res.status === 404 && error === null) {
            // Every 404 of the own login is JSON (`not_found`, `session_not_found`); a plain one
            // is a server from before it, e.g. after going back, while the service worker still
            // serves this bundle.
            void checkForNewServiceWorker();
            return authFailure("outdated", res.status, OUTDATED_MESSAGE);
        }
        const retryAfter = res.status === 429 ? retryAfterSeconds(res) : null;
        const message =
            typeof error?.message === "string" && error.message !== ""
                ? error.message
                : unexpectedMessage(res.status);
        const code = isAuthErrorCode(error?.code) ? error.code : "unexpected";
        return authFailure(code, res.status, message, retryAfter);
    };

    /** The current session with the login email; `no_session` when logged out. */
    auth_session = async (
        signal?: AbortSignal
    ): Promise<AuthResult<{ session: SessionResponseBody }>> => {
        const result = await this.authRequest<SessionResponseBody>(
            "GET",
            "session",
            undefined,
            signal
        );
        return result.ok ? { ok: true, session: result.body } : result;
    };

    /**
     * Whether the session still lives. The editor asks when its socket closed in a way that
     * may mean the session ended: a refused handshake looks like a lost network.
     */
    check_session = async (): Promise<SessionCheck> => {
        const result = await this.auth_session(AbortSignal.timeout(SESSION_CHECK_TIMEOUT_MS));
        if (result.ok) return "live";
        return result.code === "no_session" ? "loggedOut" : "unreachable";
    };

    /** Mails a login link. Succeeds for every valid address, with or without an account. */
    request_magic_link = async (
        email: string,
        redirect_to: string | null
    ): Promise<AuthResult<{}>> => {
        const body: MagicLinkRequestBody = { email, redirect_to };
        const result = await this.authRequest<unknown>("POST", "magic_link_request", body);
        return result.ok ? { ok: true } : result;
    };

    /** Who a link logs in, without using it up. */
    inspect_magic_link = async (
        token: string
    ): Promise<AuthResult<MagicLinkInspectResponseBody>> => {
        const body: MagicLinkTokenBody = { token };
        const result = await this.authRequest<MagicLinkInspectResponseBody>(
            "POST",
            "magic_link_inspect",
            body
        );
        return result.ok ? { ok: true, ...result.body } : result;
    };

    /**
     * Uses the link up and logs in (the server sets the session cookie). An account with a
     * second factor needs `second_factor`: a code of its Authenticator-App or a passkey's answer.
     */
    verify_magic_link = async (
        token: string,
        second_factor?: SecondFactorBody
    ): Promise<AuthResult<MagicLinkVerifyResponseBody>> => {
        const body: MagicLinkVerifyRequestBody =
            second_factor === undefined ? { token } : { token, second_factor };
        const result = await this.authRequest<MagicLinkVerifyResponseBody>(
            "POST",
            "magic_link_verify",
            body
        );
        return result.ok ? { ok: true, ...result.body } : result;
    };

    /** The own passkeys, newest first. */
    passkeys = async (): Promise<AuthResult<{ passkeys: PasskeyInfo[] }>> => {
        const result = await this.authRequest<PasskeysResponseBody>("GET", "passkeys");
        return result.ok ? { ok: true, passkeys: result.body.passkeys } : result;
    };

    /** Options the browser API could not take are `unexpected`, before the browser sees them. */
    passkey_register_start = async (): Promise<AuthResult<PasskeyRegisterStartResponseBody>> => {
        const result = await this.authRequest<unknown>("POST", "passkey_register_start", {});
        if (!result.ok) return result;
        if (!isRegisterStart(result.body)) {
            return malformedAnswer(
                "passkey_register_start",
                result,
                "no ceremony with options the browser can take"
            );
        }
        return { ok: true, ceremony_id: result.body.ceremony_id, options: result.body.options };
    };

    passkey_register_finish = async (
        ceremony_id: string,
        credential: RegistrationResponseJSON,
        name: string
    ): Promise<AuthResult<{ passkey: PasskeyInfo }>> => {
        const body: PasskeyRegisterFinishRequestBody = { ceremony_id, credential, name };
        const result = await this.authRequest<PasskeyResponseBody>(
            "POST",
            "passkey_register_finish",
            body
        );
        return result.ok ? { ok: true, passkey: result.body.passkey } : result;
    };

    passkey_rename = async (
        id: string,
        name: string
    ): Promise<AuthResult<{ passkey: PasskeyInfo }>> => {
        const body: PasskeyRenameRequestBody = { id, name };
        const result = await this.authRequest<PasskeyResponseBody>("POST", "passkey_rename", body);
        return result.ok ? { ok: true, passkey: result.body.passkey } : result;
    };

    passkey_delete = async (id: string): Promise<AuthResult<{}>> => {
        const body: PasskeyDeleteRequestBody = { id };
        const result = await this.authRequest<unknown>("POST", "passkey_delete", body);
        return result.ok ? { ok: true } : result;
    };

    /** Ends this session; succeeds also without one. */
    logout = async (): Promise<AuthResult<{}>> => {
        const result = await this.authRequest<unknown>("POST", "logout", {});
        return result.ok ? { ok: true } : result;
    };

    /** Ends every session of the account, this one included. */
    logout_all = async (): Promise<AuthResult<{}>> => {
        const result = await this.authRequest<unknown>("POST", "logout_all", {});
        return result.ok ? { ok: true } : result;
    };

    // The second factor: the passkey step of a link, and the Authenticator-App.

    /**
     * The passkey step of a link whose account has passkeys: the ceremony for
     * `verify_magic_link`. Options the browser API could not take are `unexpected`.
     */
    passkey_second_factor_start = async (
        token: string
    ): Promise<AuthResult<PasskeySecondFactorStartResponseBody>> => {
        const body: MagicLinkTokenBody = { token };
        const result = await this.authRequest<unknown>("POST", "passkey_second_factor_start", body);
        if (!result.ok) return result;
        if (!isAssertionStart(result.body)) {
            return malformedAnswer(
                "passkey_second_factor_start",
                result,
                "no ceremony with options the browser can take that name a passkey"
            );
        }
        return { ok: true, ceremony_id: result.body.ceremony_id, options: result.body.options };
    };

    /**
     * When a code confirmed the own Authenticator-App; null without one. A server that does not
     * know the route is `outdated` (`wayBackRoute`).
     */
    totp = async (): Promise<AuthResult<TotpResponseBody>> => {
        const result = await this.authRequest<Partial<TotpResponseBody> | null>("GET", "totp");
        if (!result.ok) return wayBackRoute(result);
        const confirmed_at = result.body?.confirmed_at;
        return { ok: true, confirmed_at: typeof confirmed_at === "number" ? confirmed_at : null };
    };

    /** A new key for the Authenticator-App, as text and as the URL of its QR code. */
    totp_register_start = async (): Promise<AuthResult<TotpRegisterStartResponseBody>> => {
        const result = await this.authRequest<Partial<TotpRegisterStartResponseBody> | null>(
            "POST",
            "totp_register_start",
            {}
        );
        if (!result.ok) return result;
        const { secret, otpauth_url } = result.body ?? {};
        if (typeof secret !== "string" || typeof otpauth_url !== "string") {
            const missing = [
                typeof secret === "string" ? null : "secret",
                typeof otpauth_url === "string" ? null : "otpauth_url"
            ].filter((field) => field !== null);
            return malformedAnswer("totp_register_start", result, `no text ${missing.join(", ")}`);
        }
        return { ok: true, secret, otpauth_url };
    };

    /** Confirms the Authenticator-App with a code it shows. */
    totp_register_finish = async (code: string): Promise<AuthResult<{ confirmed_at: number }>> => {
        const body: TotpRegisterFinishRequestBody = { code };
        const result = await this.authRequest<Partial<TotpResponseBody> | null>(
            "POST",
            "totp_register_finish",
            body
        );
        if (!result.ok) return result;
        const confirmed_at = result.body?.confirmed_at;
        if (typeof confirmed_at !== "number")
            return malformedAnswer("totp_register_finish", result, "no number confirmed_at");
        return { ok: true, confirmed_at };
    };

    /** Removes the Authenticator-App; ends this session too if it proved the app. */
    totp_delete = async (): Promise<AuthResult<{}>> => {
        const result = await this.authRequest<unknown>("POST", "totp_delete", {});
        return result.ok ? { ok: true } : result;
    };

    // The own logins: the list on /ich, and ending one of them.

    /**
     * The account's logins, most recent activity first, with the one of this request marked
     * `current`. A server that does not know the route is `outdated` (`wayBackRoute`).
     */
    sessions = async (): Promise<AuthResult<SessionsResponseBody>> => {
        const result = await this.authRequest<SessionsResponseBody>("GET", "sessions");
        return result.ok ? { ok: true, sessions: result.body.sessions } : wayBackRoute(result);
    };

    /** Ends one of the account's logins by its `id`; `session_not_found` when it has ended. */
    session_revoke = async (id: string): Promise<AuthResult<{}>> => {
        const body: SessionRevokeRequestBody = { id };
        const result = await this.authRequest<unknown>("POST", "session_revoke", body);
        return result.ok ? { ok: true } : result;
    };
}
