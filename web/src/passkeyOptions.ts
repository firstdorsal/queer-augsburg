// The start answers of the passkey ceremonies, checked before they reach the browser's
// WebAuthn API (through @simplewebauthn/browser): these checks say that an answer is what the
// browser can take. The generated types describe the options and the start answers of both
// ceremonies.
import type { PasskeyAlgorithm } from "./apiTypes/PasskeyAlgorithm";
import type { PasskeyAttestation } from "./apiTypes/PasskeyAttestation";
import type { PasskeyCreationOptions } from "./apiTypes/PasskeyCreationOptions";
import type { PasskeyCredentialProtection } from "./apiTypes/PasskeyCredentialProtection";
import type { PasskeyDescriptor } from "./apiTypes/PasskeyDescriptor";
import type { PasskeyRegisterStartResponseBody } from "./apiTypes/PasskeyRegisterStartResponseBody";
import type { PasskeyRequestOptions } from "./apiTypes/PasskeyRequestOptions";
import type { PasskeyResidentKey } from "./apiTypes/PasskeyResidentKey";
import type { PasskeySecondFactorStartResponseBody } from "./apiTypes/PasskeySecondFactorStartResponseBody";
import type { PasskeyTransport } from "./apiTypes/PasskeyTransport";
import type { PasskeyUserVerification } from "./apiTypes/PasskeyUserVerification";

type Fields = Record<string, unknown>;

const isObject = (value: unknown): value is Fields =>
    typeof value === "object" && value !== null && !Array.isArray(value);

const isString = (value: unknown): value is string => typeof value === "string";

/** Base64url without padding, as the browser API decodes challenges, ids and user handles. */
const isBase64Url = (value: unknown): value is string =>
    isString(value) && /^[A-Za-z0-9_-]+$/.test(value);

/** Every value of a generated union, as the keys of `values`: tsc refuses a missing or extra one. */
const isOneOf =
    <T extends string>(values: Record<T, true>) =>
    (value: unknown): value is T =>
        typeof value === "string" && Object.prototype.hasOwnProperty.call(values, value);

const isUserVerification = isOneOf<PasskeyUserVerification>({
    required: true,
    preferred: true,
    discouraged: true
});
const isResidentKey = isOneOf<PasskeyResidentKey>({
    discouraged: true,
    preferred: true,
    required: true
});
const isAttestation = isOneOf<PasskeyAttestation>({ none: true, indirect: true, direct: true });
const isProtection = isOneOf<PasskeyCredentialProtection>({
    userVerificationOptional: true,
    userVerificationOptionalWithCredentialIDList: true,
    userVerificationRequired: true
});

const isOptional = <T>(value: unknown, check: (value: unknown) => value is T): boolean =>
    value === undefined || check(value);

const isTimeout = (value: unknown): value is number =>
    typeof value === "number" && Number.isInteger(value) && value > 0;

const isBoolean = (value: unknown): value is boolean => typeof value === "boolean";

const isTransport = isOneOf<PasskeyTransport>({
    usb: true,
    nfc: true,
    ble: true,
    internal: true,
    hybrid: true
});

const isTransports = (value: unknown): value is PasskeyTransport[] =>
    Array.isArray(value) && value.every(isTransport);

const isDescriptor = (value: unknown): value is PasskeyDescriptor =>
    isObject(value) &&
    value.type === "public-key" &&
    isBase64Url(value.id) &&
    isOptional(value.transports, isTransports);

const isDescriptors = (value: unknown): value is PasskeyDescriptor[] =>
    Array.isArray(value) && value.every(isDescriptor);

const isAlgorithm = (value: unknown): value is PasskeyAlgorithm =>
    isObject(value) && value.type === "public-key" && Number.isInteger(value.alg);

export const isRequestOptions = (value: unknown): value is PasskeyRequestOptions =>
    isObject(value) &&
    isBase64Url(value.challenge) &&
    isOptional(value.timeout, isTimeout) &&
    isString(value.rpId) &&
    value.rpId !== "" &&
    isDescriptors(value.allowCredentials) &&
    isUserVerification(value.userVerification);

const isExtensions = (value: unknown): boolean =>
    isObject(value) &&
    isOptional(value.credentialProtectionPolicy, isProtection) &&
    isOptional(value.enforceCredentialProtectionPolicy, isBoolean) &&
    isOptional(value.uvm, isBoolean) &&
    isOptional(value.credProps, isBoolean);

export const isCreationOptions = (value: unknown): value is PasskeyCreationOptions => {
    if (!isObject(value)) return false;
    const { rp, user, authenticatorSelection: selection } = value;
    return (
        isObject(rp) &&
        isString(rp.name) &&
        isString(rp.id) &&
        rp.id !== "" &&
        isObject(user) &&
        isBase64Url(user.id) &&
        isString(user.name) &&
        isString(user.displayName) &&
        isBase64Url(value.challenge) &&
        Array.isArray(value.pubKeyCredParams) &&
        value.pubKeyCredParams.length > 0 &&
        value.pubKeyCredParams.every(isAlgorithm) &&
        isOptional(value.timeout, isTimeout) &&
        isOptional(value.excludeCredentials, isDescriptors) &&
        isObject(selection) &&
        isResidentKey(selection.residentKey) &&
        isBoolean(selection.requireResidentKey) &&
        isUserVerification(selection.userVerification) &&
        isOptional(value.attestation, isAttestation) &&
        (value.extensions === undefined || isExtensions(value.extensions))
    );
};

const isCeremonyId = (value: unknown): value is string => isString(value) && value !== "";

/**
 * The start of an assertion: the ceremony to finish, and the options the browser gets, which
 * name at least one passkey (a request that names none would let the browser offer every
 * passkey of the site). No page calls it: none starts the passkey step of a login.
 */
export const isAssertionStart = (body: unknown): body is PasskeySecondFactorStartResponseBody =>
    isObject(body) &&
    isCeremonyId(body.ceremony_id) &&
    isRequestOptions(body.options) &&
    body.options.allowCredentials.length > 0;

export const isRegisterStart = (body: unknown): body is PasskeyRegisterStartResponseBody =>
    isObject(body) && isCeremonyId(body.ceremony_id) && isCreationOptions(body.options);
