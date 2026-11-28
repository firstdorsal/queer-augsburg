// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MEETINGS_CACHE_OWNER, meetingsCacheKey, meetingsCacheOwner, QaClient } from "./api";
import type { GetMeetingsResponseBody } from "./apiTypes/GetMeetingsResponseBody";
import type { Meeting } from "./apiTypes/Meeting";

// The meetings cache holds what the server showed its owner: planned meetings for editors,
// members-only links for members. It must not outlive a logout or serve another account.

const API = "https://api.example.org";
const ACTIVE = meetingsCacheKey("Active");
const PLANNED = meetingsCacheKey("Planned");
const OWNER = MEETINGS_CACHE_OWNER;

const meeting = (id: string) => ({ _id: id }) as unknown as Meeting;
const cache = (ids: string[], last_updated: number | null = 100) =>
    JSON.stringify({ meetings: ids.map(meeting), total_count: ids.length, last_updated });
const answer = (ids: string[], last_updated = 200): GetMeetingsResponseBody => ({
    meetings: ids.map(meeting),
    selected_total_count: ids.length,
    last_updated
});
const json = (body: unknown) =>
    new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });

const fetchMock = vi.fn<typeof fetch>();
/** Lets every pending promise of the client run. */
const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(() => {
    localStorage.clear();
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
    vi.spyOn(console, "warn").mockImplementation(() => {});
});

afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
});

/** The installed app (display-mode standalone) caches every meeting and syncs deltas. */
const installed = () =>
    vi.spyOn(window, "matchMedia").mockReturnValue({ matches: true } as MediaQueryList);

const privileged = (owner: string | null) => {
    localStorage.setItem(ACTIVE, cache(["a-with-members-link"]));
    localStorage.setItem(PLANNED, cache(["draft"]));
    if (owner !== null) localStorage.setItem(OWNER, owner);
};

describe("whose meetings cache", () => {
    it.each([
        ["a logout", "u1", ""],
        ["another account on this device", "u1", "u2"],
        ["a login after browsing logged out", "", "u1"],
        ["a cache from before the owner was recorded", null, ""]
    ])("%s drops both caches", (_name, before, after) => {
        privileged(before);
        new QaClient(API).settleMeetingsCache(after);
        expect(localStorage.getItem(ACTIVE)).toBeNull();
        expect(localStorage.getItem(PLANNED)).toBeNull();
        expect(localStorage.getItem(OWNER)).toBe(after);
    });

    it.each([
        ["the same account", "u1"],
        ["still nobody", ""]
    ])("%s keeps it", (_name, owner) => {
        privileged(owner);
        new QaClient(API).settleMeetingsCache(owner);
        expect(localStorage.getItem(ACTIVE)).not.toBeNull();
        expect(localStorage.getItem(PLANNED)).not.toBeNull();
    });

    it("keeps it when the server could not tell (offline)", () => {
        privileged("u1");
        new QaClient(API).settleMeetingsCache(null);
        expect(localStorage.getItem(ACTIVE)).not.toBeNull();
        expect(localStorage.getItem(OWNER)).toBe("u1");
    });

    it("keeps the owner record when old caches are cleaned up", async () => {
        privileged("u1");
        localStorage.setItem("meetings_cache_v3_Active", cache(["old"]));
        await new QaClient(API).init();
        expect(localStorage.getItem("meetings_cache_v3_Active")).toBeNull();
        expect(localStorage.getItem(OWNER)).toBe("u1");
        expect(localStorage.getItem(ACTIVE)).not.toBeNull();
    });
});

describe("the owner after loading the account", () => {
    it.each([
        [
            "a user",
            { state: "loggedIn", user: { _id: "u1", member: null, capabilities: null } },
            "u1"
        ],
        ["nobody", { state: "loggedOut" }, ""],
        ["no answer: unknown, the cache stays", { state: "unreachable" }, null]
    ] as const)("%s", (_name, account, owner) => {
        expect(meetingsCacheOwner(account)).toBe(owner);
    });
});

describe("get_meetings before the owner is known", () => {
    it("the installed app waits, then fetches afresh instead of serving another's cache", async () => {
        installed();
        privileged("u1");
        fetchMock.mockResolvedValue(json(answer(["public"])));
        const client = new QaClient(API);
        const meetings = client.get_meetings(0, null, "Active");
        await settled();
        expect(fetchMock).not.toHaveBeenCalled();

        client.settleMeetingsCache("");
        const result = await meetings;
        expect(result.meetings.map((m) => m._id)).toEqual(["public"]);
        expect(String(fetchMock.mock.calls[0][0])).not.toContain("since=");
        expect(JSON.parse(localStorage.getItem(ACTIVE)!).meetings).toEqual([meeting("public")]);
    });

    it("the installed app syncs its own cache by delta", async () => {
        installed();
        privileged("u1");
        fetchMock.mockResolvedValue(json(answer([], 100)));
        const client = new QaClient(API);
        client.settleMeetingsCache("u1");
        const result = await client.get_meetings(0, null, "Active");
        expect(result.meetings.map((m) => m._id)).toEqual(["a-with-members-link"]);
        expect(String(fetchMock.mock.calls[0][0])).toContain("since=100");
    });

    it("the browser offline falls back to the cache only once the owner is known", async () => {
        privileged("u1");
        fetchMock.mockRejectedValue(new TypeError("Failed to fetch"));
        const client = new QaClient(API);
        const meetings = client.get_meetings(0, null, "Active");
        let done = false;
        void meetings.then(
            () => (done = true),
            () => (done = true)
        );
        await settled();
        expect(done).toBe(false);

        // The server said nobody is logged in: the cache of u1 is gone, nothing to fall back to.
        client.settleMeetingsCache("");
        await expect(meetings).rejects.toThrow("Failed to fetch");
    });

    it("a fetch begun before a logout does not write the old state back", async () => {
        installed();
        privileged("u1");
        let answerDelta: (response: Response) => void = () => {};
        fetchMock.mockReturnValueOnce(new Promise((resolve) => (answerDelta = resolve)));
        const client = new QaClient(API);
        client.settleMeetingsCache("u1");
        const meetings = client.get_meetings(0, null, "Active");
        await settled();
        expect(String(fetchMock.mock.calls[0][0])).toContain("since=100");

        client.settleMeetingsCache("");
        answerDelta(json(answer(["changed-draft"])));
        await meetings;
        expect(localStorage.getItem(ACTIVE)).toBeNull();
    });
});
