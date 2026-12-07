import { afterEach, describe, expect, it, vi } from "vitest";
import nameCases from "../../server/src/passkey_name_cases.json";
import redirectCases from "../../server/src/redirect_cases.json";
import type { AuthErrorCode } from "./apiTypes/AuthErrorCode";
import {
    AUTH_POLICY,
    cleanPasskeyName,
    DEFAULT_REDIRECT,
    defaultPasskeyName,
    factorTarget,
    forgetLinkToken,
    fragmentToken,
    INVALID_NAME_MESSAGE,
    isAuthErrorCode,
    isIosHomeScreenApp,
    isTotpCode,
    isValidRedirect,
    knownSecondFactor,
    knownSecondFactors,
    loginPath,
    minutesText,
    safeRedirect,
    storeLinkToken,
    takeFragmentToken,
    TOTP_CODE_MESSAGE,
    wantedFactorAction,
    type FactorAction
} from "./auth";

describe("minutesText", () => {
    it("names one minute in the given case and more as a number", () => {
        expect(minutesText(60_000, "eine Minute")).toBe("eine Minute");
        expect(minutesText(60_000, "einer Minute")).toBe("einer Minute");
        expect(minutesText(10 * 60_000, "eine Minute")).toBe("10 Minuten");
    });

    it.each(["magic_link_lifetime_ms", "magic_link_cooldown_ms"] as const)(
        "gets whole minutes from %s",
        (field) => {
            expect(Number.isInteger(AUTH_POLICY[field] / 60_000)).toBe(true);
        }
    );
});

describe("redirect_to (server/src/redirect_cases.json)", () => {
    it("has the server's default", () => {
        expect(DEFAULT_REDIRECT).toBe(redirectCases.default);
        expect(isValidRedirect(redirectCases.default)).toBe(true);
    });

    it.each(redirectCases.cases.map((c) => [c.name, c.value, c.valid] as const))(
        "%s",
        (_name, value, valid) => {
            expect(isValidRedirect(value)).toBe(valid);
            expect(safeRedirect(value)).toBe(valid ? value : DEFAULT_REDIRECT);
        }
    );

    it("counts the limit in UTF-8 bytes, as the server", () => {
        const limit = redirectCases.max_bytes;
        // "ü" is two bytes: 1 + 2 * 255 + 1 = 512, one more "ü" is 514.
        expect(isValidRedirect(`/${"ü".repeat(255)}a`)).toBe(true);
        expect(new TextEncoder().encode(`/${"ü".repeat(255)}a`).length).toBe(limit);
        expect(isValidRedirect(`/${"ü".repeat(256)}`)).toBe(false);
    });

    it("falls back without a value", () => {
        expect(safeRedirect(null)).toBe(DEFAULT_REDIRECT);
        expect(safeRedirect(undefined)).toBe(DEFAULT_REDIRECT);
    });
});

describe("loginPath", () => {
    it("comes back to the page", () => {
        expect(loginPath("/dokumente/Ab3")).toBe("/login?redirect_to=%2Fdokumente%2FAb3");
        expect(
            new URLSearchParams(loginPath("/termine?typ=aktiv").split("?")[1]).get("redirect_to")
        ).toBe("/termine?typ=aktiv");
    });

    it("leaves out the default and anything invalid", () => {
        expect(loginPath("/ich")).toBe("/login");
        expect(loginPath("//example.org")).toBe("/login");
        expect(loginPath("/login/verify")).toBe("/login");
    });
});

describe("the link's token", () => {
    it("is read from the fragment", () => {
        expect(fragmentToken("#token=abc-DEF_123")).toBe("abc-DEF_123");
        expect(fragmentToken("token=abc")).toBe("abc");
        expect(fragmentToken("#other=1&token=abc")).toBe("abc");
    });

    it("is missing when the link is cut off", () => {
        expect(fragmentToken("")).toBeNull();
        expect(fragmentToken("#")).toBeNull();
        expect(fragmentToken("#token=")).toBeNull();
        expect(fragmentToken("#token=%20")).toBeNull();
        expect(fragmentToken("#tok")).toBeNull();
    });

    it("leaves the address before anything else happens", () => {
        const replaceState = vi.fn();
        const token = takeFragmentToken(
            { hash: "#token=secret" },
            { replaceState },
            "/login/verify"
        );
        expect(token).toEqual({ token: "secret", kept: false });
        expect(replaceState).toHaveBeenCalledOnce();
        expect(replaceState).toHaveBeenCalledWith(null, "", "/login/verify");
        // The token appears in no argument, so not in the new history entry either.
        expect(JSON.stringify(replaceState.mock.calls)).not.toContain("secret");
    });

    it("also clears a fragment without a token", () => {
        const replaceState = vi.fn();
        expect(takeFragmentToken({ hash: "#tok" }, { replaceState }, "/login/verify")).toBeNull();
        expect(replaceState).toHaveBeenCalledOnce();
    });

    it("keeps the history as it is without a fragment", () => {
        const replaceState = vi.fn();
        expect(takeFragmentToken({ hash: "" }, { replaceState }, "/login/verify")).toBeNull();
        expect(replaceState).not.toHaveBeenCalled();
    });
});

describe("error codes", () => {
    // Every code of the ts-rs union, as a Record: a code added on the server or one this list
    // has but the union does not is a compile error (tsconfig.test.json).
    const codeRecord: Record<AuthErrorCode, true> = {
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

    it("knows every code of the server", () => {
        for (const code of Object.keys(codeRecord)) {
            expect(isAuthErrorCode(code)).toBe(true);
        }
    });

    it("knows no other codes", () => {
        for (const value of ["", "Internal", "toString", "__proto__", "constructor", 1, null]) {
            expect(isAuthErrorCode(value)).toBe(false);
        }
    });
});

describe("passkey names", () => {
    const day = new Date(2026, 10, 13, 23, 30);
    it.each([
        [
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
            "iPhone"
        ],
        [
            "Mozilla/5.0 (iPad; CPU OS 17_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.7 Mobile/15E148 Safari/604.1",
            "iPad"
        ],
        [
            "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
            "Android"
        ],
        [
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15",
            "Mac"
        ],
        [
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
            "Windows"
        ],
        [
            "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            "ChromeOS"
        ],
        ["Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0", "Linux"],
        ["", "Passkey"]
    ])("%s", (userAgent, device) => {
        const name = defaultPasskeyName(userAgent, day);
        expect(name).toBe(`${device} vom 13.11.2026`);
        expect(cleanPasskeyName(name)).toBe(name);
    });

    it("are limited as the server limits them", () => {
        expect(nameCases.max_chars).toBe(AUTH_POLICY.max_passkey_name_chars);
    });

    it("pads day and month", () => {
        expect(defaultPasskeyName("", new Date(2027, 0, 5))).toBe("Passkey vom 05.01.2027");
    });

    it.each(nameCases.cases.map((c) => [c.name, c.value, c.stored] as const))(
        "are stored as the server stores them: %s",
        (_name, value, stored) => {
            expect(cleanPasskeyName(value)).toBe(stored);
        }
    );

    it("are refused before the dialog with the server's text", () => {
        expect(INVALID_NAME_MESSAGE).toBe(nameCases.message);
    });
});

describe("iOS home-screen app", () => {
    it("is told by navigator.standalone", () => {
        const nav = (standalone?: boolean) =>
            ({ standalone }) as Navigator & { standalone?: boolean };
        expect(isIosHomeScreenApp(nav(true))).toBe(true);
        expect(isIosHomeScreenApp(nav(false))).toBe(false);
        expect(isIosHomeScreenApp(nav(undefined))).toBe(false);
    });
});

describe("a change of a second factor after a new login", () => {
    const actions: FactorAction[] = ["passkey-add", "passkey-delete", "totp-add", "totp-delete"];

    it.each(actions)(
        "comes back to /ich and to %s through the login, which the server accepts as target",
        (action) => {
            const passkey = action === "passkey-delete" ? "pk-1_a" : null;
            const target = factorTarget({ action, passkey });
            expect(isValidRedirect(target)).toBe(true);
            expect(loginPath(target)).toBe(`/login?redirect_to=${encodeURIComponent(target)}`);
            expect(new URL(target, "https://x.org").pathname).toBe("/ich");
            expect(wantedFactorAction(new URL(target, "https://x.org").search)).toEqual({
                action,
                passkey
            });
        }
    );

    it("goes on with nothing unless asked for a known change", () => {
        expect(wantedFactorAction("")).toBeNull();
        expect(wantedFactorAction("?factor=")).toBeNull();
        expect(wantedFactorAction("?factor=passkey-rename")).toBeNull();
        // The parameter of the bundle before the second factor.
        expect(wantedFactorAction("?passkey=add")).toBeNull();
        expect(wantedFactorAction("?x=1&factor=totp-add")).toEqual({
            action: "totp-add",
            passkey: null
        });
    });
});

describe("second factors of an answer", () => {
    it("keeps the kinds this bundle knows; a server from before names none", () => {
        expect(knownSecondFactors(["Passkey", "Totp"])).toEqual(["Passkey", "Totp"]);
        expect(knownSecondFactors(["Passkey", "SmartCard", "Totp"])).toEqual(["Passkey", "Totp"]);
        expect(knownSecondFactors(undefined)).toEqual([]);
        expect(knownSecondFactors(null)).toEqual([]);
        expect(knownSecondFactors("Passkey")).toEqual([]);
        expect(knownSecondFactor("Totp")).toBe("Totp");
        expect(knownSecondFactor(undefined)).toBeNull();
        expect(knownSecondFactor("SmartCard")).toBeNull();
    });
});

describe("codes of the Authenticator-App", () => {
    it("take the server's number of digits and nothing else", () => {
        expect(AUTH_POLICY.totp_digits).toBe(6);
        expect(isTotpCode("012345")).toBe(true);
        expect(isTotpCode("12345")).toBe(false);
        expect(isTotpCode("1234567")).toBe(false);
        expect(isTotpCode("123 456")).toBe(false);
        expect(isTotpCode("12345a")).toBe(false);
        // Other scripts' digits, which the server's ASCII check refuses.
        expect(isTotpCode("١٢٣٤٥٦")).toBe(false);
        expect(TOTP_CODE_MESSAGE).toContain("6-stelligen Code");
    });
});

describe("the token of an open second step", () => {
    /** A `sessionStorage` of the test (this file runs without a DOM). */
    const memoryStorage = () => {
        const items = new Map<string, string>();
        return {
            getItem: (key: string) => items.get(key) ?? null,
            setItem: (key: string, value: string) => void items.set(key, value),
            removeItem: (key: string) => void items.delete(key),
            items
        };
    };
    const take = (hash: string, now: number) =>
        takeFragmentToken({ hash }, { replaceState: vi.fn() }, "/login/verify", now)?.token ?? null;
    const NOW = 1_800_000_000_000;

    afterEach(() => {
        vi.unstubAllGlobals();
    });

    it("comes back without a fragment while the link's lifetime lasts", () => {
        const storage = memoryStorage();
        vi.stubGlobal("sessionStorage", storage);
        storeLinkToken("kept", NOW);
        expect(take("", NOW + AUTH_POLICY.magic_link_lifetime_ms - 1)).toBe("kept");
        expect(take("", NOW + AUTH_POLICY.magic_link_lifetime_ms)).toBeNull();
        // A stale one is removed.
        expect(storage.items.size).toBe(0);
    });

    it("says that it was kept: the step opened, so the link was confirmed before", () => {
        vi.stubGlobal("sessionStorage", memoryStorage());
        storeLinkToken("kept", NOW);
        const replaceState = vi.fn();
        expect(takeFragmentToken({ hash: "" }, { replaceState }, "/login/verify", NOW)).toEqual({
            token: "kept",
            kept: true
        });
        // The same link from the address again: not "kept", and it stays kept.
        expect(
            takeFragmentToken({ hash: "#token=kept" }, { replaceState }, "/login/verify", NOW)
        ).toEqual({ token: "kept", kept: false });
        expect(take("", NOW)).toBe("kept");
    });

    it("gives way to another token in the address, which is of another link", () => {
        const storage = memoryStorage();
        vi.stubGlobal("sessionStorage", storage);
        storeLinkToken("kept", NOW);
        expect(take("#token=new", NOW)).toBe("new");
        expect(storage.items.size).toBe(0);
        expect(take("", NOW)).toBeNull();
    });

    it("keeps the time of the first opening when the step opens again for the same link", () => {
        const storage = memoryStorage();
        vi.stubGlobal("sessionStorage", storage);
        storeLinkToken("kept", NOW);
        storeLinkToken("kept", NOW + 60_000);
        expect(JSON.parse(storage.items.get("login_link_token")!).expires_at).toBe(
            NOW + AUTH_POLICY.magic_link_lifetime_ms
        );
        // Another link starts its own time.
        storeLinkToken("other", NOW + 60_000);
        expect(JSON.parse(storage.items.get("login_link_token")!).expires_at).toBe(
            NOW + 60_000 + AUTH_POLICY.magic_link_lifetime_ms
        );
    });

    it("is forgotten on request", () => {
        const storage = memoryStorage();
        vi.stubGlobal("sessionStorage", storage);
        storeLinkToken("kept", NOW);
        forgetLinkToken();
        expect(take("", NOW)).toBeNull();
    });

    it("drops an entry it cannot read", () => {
        const storage = memoryStorage();
        vi.stubGlobal("sessionStorage", storage);
        for (const raw of ["no json", "null", '{"token":""}', '{"token":"t","expires_at":"x"}']) {
            storage.setItem("login_link_token", raw);
            expect(take("", NOW)).toBeNull();
            expect(storage.items.size).toBe(0);
        }
    });

    it("leaves everything working when the storage refuses (private mode)", () => {
        const refusing = {
            getItem: () => {
                throw new Error("SecurityError");
            },
            setItem: () => {
                throw new Error("QuotaExceededError");
            },
            removeItem: () => {
                throw new Error("SecurityError");
            }
        };
        vi.stubGlobal("sessionStorage", refusing);
        expect(() => storeLinkToken("t", NOW)).not.toThrow();
        expect(() => forgetLinkToken()).not.toThrow();
        expect(take("#token=a", NOW)).toBe("a");
        expect(take("", NOW)).toBeNull();
    });
});
