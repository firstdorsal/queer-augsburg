import { describe, expect, it } from "vitest";
import imageConfig from "../server/config.yml?raw";

// The feoco config the web image ships (web/server/config.yml). Production's copy,
// deployment/templates/config/qa-web.yml, and the compose template are checked by
// deployment/tests/templates.sh (CI job test-deployment).

/** The feature policy of a feoco config as feature → allowlist, in header order. */
const permissions = (config: string): [string, string][] => {
    const match = /permissions-policy:\s*(.*)/.exec(config);
    if (!match) throw new Error("no permissions-policy in the config");
    return match[1]
        .split(",")
        .map((entry) => entry.trim())
        .filter(Boolean)
        .map((entry) => {
            const [feature, allowlist, ...rest] = entry.split("=");
            if (allowlist === undefined || rest.length > 0) throw new Error(`bad entry ${entry}`);
            return [feature, allowlist];
        });
};

// The policy before the own login. The login only opens WebAuthn to the site itself; every
// other feature must stay as it was.
const BEFORE_OWN_LOGIN =
    "accelerometer=(), ambient-light-sensor=(), autoplay=(), battery=(), camera=(), cross-origin-isolated=(), display-capture=(), document-domain=(), encrypted-media=(), execution-while-not-rendered=(), execution-while-out-of-viewport=(), fullscreen=(self), geolocation=(), gyroscope=(), keyboard-map=(), magnetometer=(), microphone=(), midi=(), navigation-override=(), payment=(), picture-in-picture=(), publickey-credentials-get=(), screen-wake-lock=(), sync-xhr=(), usb=(), web-share=(), xr-spatial-tracking=(), clipboard-read=(), clipboard-write=(self), gamepad=(), speaker-selection=(), conversion-measurement=(), focus-without-user-activation=(), hid=(), idle-detection=(), interest-cohort=(), serial=(), sync-script=(), trust-token-redemption=(), window-placement=(), vertical-scroll=()";

describe("permissions-policy of web/server/config.yml (image default)", () => {
    const policy = permissions(imageConfig);
    const features = new Map(policy);

    it("lets the site use passkeys", () => {
        expect(features.get("publickey-credentials-get")).toBe("(self)");
        expect(features.get("publickey-credentials-create")).toBe("(self)");
    });

    it("changes nothing else", () => {
        const expected = new Map(permissions(`permissions-policy: ${BEFORE_OWN_LOGIN}`));
        expected.set("publickey-credentials-get", "(self)");
        expected.set("publickey-credentials-create", "(self)");
        expect(features).toEqual(expected);
        expect(features.size).toBe(policy.length);
    });

    it("keeps the CSP: the library is bundled, forms are sent by script", () => {
        expect(imageConfig).toMatch(/script-src 'self';/);
        expect(imageConfig).toMatch(/form-action 'none';/);
    });
});
