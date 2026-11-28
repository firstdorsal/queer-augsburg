import { describe, expect, it } from "vitest";
import { isRegisterStart } from "./passkeyOptions";
import { creationOptions } from "./testFixtures";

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
