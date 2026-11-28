import type { QaClient } from "./api";
import type { CommonMeetingTag } from "./apiTypes/CommonMeetingTag";
import type { MembershipStatus } from "./apiTypes/MembershipStatus";
import type { QueerMeetingTag } from "./apiTypes/QueerMeetingTag";
import type { User } from "./apiTypes/User";
import type { PasskeyCeremonies } from "./passkeys";

// config.json may still carry the keys of the old login (interossea*, skipInterossea); they
// stay unread until the deployment drops them.
export interface UiConfig {
    qaServerAddress: string;
    qaWebAddress: string;
}

export interface G {
    uiConfig: UiConfig | null;
    qaClient: QaClient | null;
    /** The page's one owner of browser passkey requests. */
    passkeyCeremonies: PasskeyCeremonies;
    loggedIn: boolean | null;
    account: User | null;
    ref: string | null;
    meetingId: string | null;
}

// Records instead of arrays: a tag added to the Rust enum (and thus to the ts-rs union)
// but missing here is a compile error, so the editor and the bulk-import prompt stay complete.
const commonTagRecord: Record<CommonMeetingTag, true> = {
    Kultur: true,
    Party: true,
    Orga: true,
    Sport: true,
    Education: true,
    Meet: true,
    Students: true,
    Marketing: true,
    Cinema: true,
    Talks: true,
    Open: true,
    Explores: true,
    Connect: true,
    Ostqueer: true,
    Queermas: true
};
export const commonTags = Object.keys(commonTagRecord) as CommonMeetingTag[];

const queerTagRecord: Record<QueerMeetingTag, true> = {
    Everyone: true,
    Queer: true,
    Gay: true,
    Lesbian: true,
    Trans: true,
    Bi: true,
    Asexual: true,
    Aromantic: true,
    Inter: true,
    Poly: true,
    Pan: true
};
export const queerTags = Object.keys(queerTagRecord) as QueerMeetingTag[];

export const memberShipStatuses: readonly MembershipStatus[] = [
    "Pending",
    "Approved",
    "Rejected",
    "Left",
    "Expelled"
];
