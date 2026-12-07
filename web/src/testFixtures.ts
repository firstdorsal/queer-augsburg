// Test data shared by the *.test.ts files (not used by the app).

import type { Meeting } from "./apiTypes/Meeting";
import type { PasskeyCreationOptions } from "./apiTypes/PasskeyCreationOptions";
import type { PasskeyRequestOptions } from "./apiTypes/PasskeyRequestOptions";
import type { Place } from "./apiTypes/Place";
import type { SessionInfo } from "./apiTypes/SessionInfo";
import { defaultMeetingContent } from "./meetingDefaults";

export const testPlaces: Place[] = [
    { _id: "p1", name: "Café Neruda", lat: 48.3705, lon: 10.8978 },
    { _id: "p2", name: "Kulturpark West", lat: 48.3601, lon: 10.8701 },
    { _id: "p3", name: "Straßenfest Platz", lat: 48.37, lon: 10.9 }
];

/** An active meeting at Café Neruda on Tuesday 27.10.2026, 19:00 Berlin time. */
export const storedMeeting = (overrides: Partial<Meeting> = {}): Meeting => ({
    ...defaultMeetingContent(),
    _id: "m1",
    title: "Stammtisch",
    time: Date.UTC(2026, 9, 27, 18, 0),
    place_id: "p1",
    location: { name: "Café Neruda", lat: 48.3705, lon: 10.8978 },
    online: null,
    place_to_be_announced: false,
    attendance: null,
    rating: null,
    status: "Active",
    cancelled: false,
    changed: null,
    deleted_at: null,
    ...overrides
});

export const zoom = { platform: "Zoom", url: null, members_only: true, url_hidden: false };

/** Assertion options as the server sends them for an account with one passkey. */
export const requestOptions = (): PasskeyRequestOptions => ({
    challenge: "Y2hhbGxlbmdlLW9mLTMyLWJ5dGVzLWZvci10aGUtbG9naW4",
    timeout: 300000,
    rpId: "queer-augsburg.de",
    allowCredentials: [{ type: "public-key", id: "Y3JlZGVudGlhbC1pZA" }],
    userVerification: "required"
});

/** Registration options as the server sends them. */
export const creationOptions = (): PasskeyCreationOptions => ({
    rp: { name: "Queer Augsburg", id: "queer-augsburg.de" },
    user: {
        id: "3q2-7wAAQACAAAAAAAAAAA",
        name: "a@example.org",
        displayName: "a@example.org"
    },
    challenge: "Y2hhbGxlbmdlLW9mLTMyLWJ5dGVzLWZvci10aGUtcGFzc2tleQ",
    pubKeyCredParams: [
        { type: "public-key", alg: -7 },
        { type: "public-key", alg: -257 }
    ],
    timeout: 300000,
    excludeCredentials: [{ type: "public-key", id: "Y3JlZGVudGlhbC1pZA" }],
    authenticatorSelection: {
        residentKey: "required",
        requireResidentKey: true,
        userVerification: "required"
    },
    attestation: "none",
    extensions: {
        credentialProtectionPolicy: "userVerificationOptionalWithCredentialIDList",
        credProps: true
    }
});

/** The session of the page as `GET /api/auth/sessions/` lists it: Firefox on Windows. */
export const currentSession = (overrides: Partial<SessionInfo> = {}): SessionInfo => ({
    id: "0b6f1c1e-3c55-4e0a-9d4b-6a4f1f0c2a11",
    current: true,
    created_at: Date.UTC(2026, 11, 1, 9, 0),
    last_seen_at: Date.UTC(2026, 11, 5, 9, 0),
    method: "MagicLink",
    second_factor: null,
    device: { browser: "Firefox", os: "Windows", kind: "Desktop" },
    ...overrides
});
