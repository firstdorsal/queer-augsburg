import { describe, expect, it } from "vitest";
import { isAssertionStart, isRegisterStart } from "./passkeyOptions";
import { creationOptions, requestOptions } from "./testFixtures";

const registerStart = (credentialProtectionPolicy: string) => ({
    ceremony_id: "c1",
    options: {
        ...creationOptions(),
        extensions: { credentialProtectionPolicy, enforceCredentialProtectionPolicy: false }
    }
});

describe("registration start answers", () => {
    it.each([
        "userVerificationOptional",
        "userVerificationOptionalWithCredentialIDList",
        "userVerificationRequired"
    ])("take the protection %s as the server spells it", (policy) => {
        expect(isRegisterStart(registerStart(policy))).toBe(true);
    });

    it.each(["userverificationrequired", "userverificationoptional", "toString", ""])(
        "refuse the protection %j",
        (policy) => {
            expect(isRegisterStart(registerStart(policy))).toBe(false);
        }
    );
});

describe("assertion start answers", () => {
    const options = requestOptions();

    it("take the server's options, also without the optional timeout", () => {
        expect(isAssertionStart({ ceremony_id: "c1", options })).toBe(true);
        const { timeout: _timeout, ...required } = options;
        expect(isAssertionStart({ ceremony_id: "c1", options: required })).toBe(true);
    });

    it("take a passkey with the ways to reach its authenticator, or with none named", () => {
        const withTransports = (transports: unknown) => ({
            ceremony_id: "c1",
            options: {
                ...options,
                allowCredentials: [{ type: "public-key", id: "Y3JlZGVudGlhbC1pZA", transports }]
            }
        });
        expect(isAssertionStart(withTransports(["usb", "nfc", "ble", "internal", "hybrid"]))).toBe(
            true
        );
        expect(isAssertionStart(withTransports([]))).toBe(true);
        for (const transports of [["cable"], ["usb", 7], "usb", null, ["toString"]]) {
            expect(isAssertionStart(withTransports(transports))).toBe(false);
        }
    });

    it.each([
        ["no ceremony", { options }],
        ["an empty ceremony", { ceremony_id: "", options }],
        ["no options", { ceremony_id: "c1" }],
        [
            "a challenge that is no base64url",
            { ceremony_id: "c1", options: { ...options, challenge: "a+b/c=" } }
        ],
        ["no relying party", { ceremony_id: "c1", options: { ...options, rpId: "" } }],
        [
            "no list of passkeys",
            { ceremony_id: "c1", options: { ...options, allowCredentials: null } }
        ],
        [
            "an empty list of passkeys",
            { ceremony_id: "c1", options: { ...options, allowCredentials: [] } }
        ],
        [
            "a passkey id that is no base64url",
            {
                ceremony_id: "c1",
                options: { ...options, allowCredentials: [{ type: "public-key", id: "a b" }] }
            }
        ],
        [
            "an unknown verification",
            { ceremony_id: "c1", options: { ...options, userVerification: "always" } }
        ],
        [
            "a timeout that is no number",
            { ceremony_id: "c1", options: { ...options, timeout: "300000" } }
        ],
        ["registration options", { ceremony_id: "c1", options: creationOptions() }]
    ])("refuse %s", (_name, answer) => {
        expect(isAssertionStart(answer)).toBe(false);
    });
});
