use core::fmt;

use serde::{Deserialize, Serialize};
use serde_valid::Validate;
use ts_rs::TS;
use url::Url;
use utoipa::{IntoParams, ToSchema};

// Timestamps are `i64` milliseconds. ts-rs exports `i64` as `bigint`, but serde writes a
// plain JSON number and `JSON.parse` returns a `number`, so every such field carries
// `#[ts(type = "number")]` (or `"number | null"`).

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct Meeting {
    pub _id: String,
    pub title: String,
    pub authority: String,
    pub age_restriction: Vec<u8>,
    /// Start time as UTC timestamp in milliseconds; `None` for some old imported meetings.
    #[ts(type = "number | null")]
    pub time: Option<i64>,
    /// Copy of the place (`place_id`) for display and the iCal feed; `None` for meetings
    /// without a place (online only, or place to be announced).
    pub location: Option<MeetingLocation>,
    /// The stored place the meeting takes place at (id from `GET /api/places/`); the
    /// server derives `location` from it on save. Meetings imported before places
    /// existed may have only a `location`.
    pub place_id: Option<String>,
    /// Set for online and hybrid meetings (hybrid: also a place or `place_to_be_announced`).
    pub online: Option<OnlineMeeting>,
    /// The place is not fixed yet ("Ort wird noch bekanntgegeben"), so there is no place;
    /// the meeting may still be online too. Missing in meetings stored before it existed.
    #[serde(default)]
    pub place_to_be_announced: bool,
    pub description: String,
    pub price: Vec<f32>,
    pub trigger_warning: Option<String>,
    pub attendance: Option<u16>,
    pub rating: Option<f32>,
    pub accessibility: Option<String>,
    pub tags: MeetingTags,
    pub status: MeetingStatus,
    pub changed: Option<Vec<ChangedMeeting>>,
    pub cancelled: Option<bool>,
    /// Timestamp (ms) when the meeting was soft-deleted. None means not deleted.
    #[ts(type = "number | null")]
    pub deleted_at: Option<i64>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct ChangedMeeting {
    pub by: String,
    /// UTC timestamp in milliseconds. The first entry is the creation.
    #[ts(type = "number")]
    pub at: i64,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone, Copy)]
// The enums stored in the database are Postgres enums with the same labels
// (migrations-sql/0001_initial.sql), so `sqlx::Type` maps them without renaming.
#[derive(sqlx::Type)]
#[sqlx(type_name = "meeting_status")]
pub enum MeetingStatus {
    Planned,
    Active,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct MeetingLocation {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct OnlineMeeting {
    /// E.g. "Zoom"; may be empty.
    pub platform: String,
    /// Link to join. A members-only link is never sent in meeting lists, save responses or
    /// the iCal feed — not even to members; they fetch it from `GET /api/meeting_link/`.
    pub url: Option<String>,
    /// The link is only shown to verified members (and editors), never publicly.
    pub members_only: bool,
    /// Set by the server when `url` was withheld (never stored). Sending it back with
    /// `url: null` keeps the stored link; `url: ""` removes it.
    #[serde(default)]
    pub url_hidden: bool,
}

/// Online details of a meeting created in bulk: only what the author may set (the
/// hidden-link handshake of `OnlineMeeting` belongs to editing existing meetings).
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct NewOnlineMeeting {
    /// E.g. "Zoom"; may be empty.
    pub platform: String,
    /// Link to join, if known.
    pub url: Option<String>,
    /// The link is only shown to verified members (and editors), never publicly.
    pub members_only: bool,
}

impl From<NewOnlineMeeting> for OnlineMeeting {
    fn from(online: NewOnlineMeeting) -> Self {
        OnlineMeeting {
            platform: online.platform,
            url: online.url,
            members_only: online.members_only,
            url_hidden: false,
        }
    }
}

impl Meeting {
    /// The meeting as it may be sent in lists and the iCal feed: members-only links removed.
    pub fn without_private_link(mut self) -> Self {
        if let Some(online) = &mut self.online {
            if online.members_only && online.url.is_some() {
                online.url = None;
                online.url_hidden = true;
            }
        }
        self
    }

    /// Where the meeting takes place. The stored fields allow combinations the save rules
    /// refuse (`place_rules::finish_venue`); this is the one reading every reader uses.
    pub fn venue(&self) -> Venue<'_> {
        let in_person = if self.place_to_be_announced {
            InPerson::ToBeAnnounced
        } else if let Some(location) = &self.location {
            InPerson::Place(location)
        } else {
            InPerson::NoPlace
        };
        Venue {
            in_person,
            online: self.online.as_ref(),
        }
    }

    /// The meeting's page on the website (`ui_origin` is checked in `config::read_config`).
    pub fn page_url(&self, ui_origin: &Url) -> Url {
        let mut url = ui_origin.clone();
        url.set_path("/");
        url.query_pairs_mut().clear().append_pair("m", &self._id);
        url
    }
}

/// See `Meeting::venue`. Online and in person (a place or one to be announced): a hybrid
/// meeting. Neither: a meeting imported before places and online meetings existed.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Venue<'a> {
    pub in_person: InPerson<'a>,
    pub online: Option<&'a OnlineMeeting>,
}

impl Venue<'_> {
    pub fn is_hybrid(&self) -> bool {
        self.online.is_some() && self.in_person != InPerson::NoPlace
    }
}

/// The in-person part of a `Venue`.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum InPerson<'a> {
    Place(&'a MeetingLocation),
    /// "Ort wird noch bekanntgegeben"; a location left over from before is not shown.
    ToBeAnnounced,
    /// Online only, or an old meeting without a place.
    NoPlace,
}

/// A place meetings can take place at.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct Place {
    pub _id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

impl Place {
    /// The copy stored in `Meeting.location`. Renaming or moving a place later must
    /// rewrite these copies (and push a `changed` entry so delta sync delivers them).
    pub fn as_location(&self) -> MeetingLocation {
        MeetingLocation {
            name: self.name.clone(),
            lat: self.lat,
            lon: self.lon,
        }
    }
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct CreatePlaceRequestBody {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct CreatePlaceResponseBody {
    pub place: Place,
    /// false: a place with the same name (ignoring case, spacing and apostrophe style)
    /// already existed and is returned instead.
    pub created: bool,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct GetPlacesResponseBody {
    pub places: Vec<Place>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct MeetingLinkResponseBody {
    pub url: Option<String>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct MeetingTags {
    pub freeform: Vec<String>,
    pub common: Vec<CommonMeetingTag>,
    pub queer: Vec<QueerMeetingTag>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Hash, Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "common_meeting_tag")]
pub enum CommonMeetingTag {
    Kultur,
    Party,
    Orga,
    Sport,
    Education,
    Meet,
    Students,
    Marketing,
    Cinema,
    Talks,
    Open,
    Explores,
    Connect,
    Ostqueer,
    Queermas,
}

impl fmt::Display for CommonMeetingTag {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Hash, Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "queer_meeting_tag")]
pub enum QueerMeetingTag {
    Everyone,
    Queer,
    Gay,
    Lesbian,
    Trans,
    Bi,
    Asexual,
    Aromantic,
    Inter,
    Poly,
    Pan,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct User {
    #[serde(rename = "_id")]
    pub id: String,
    pub member: Option<InternalMember>,
    pub capabilities: Option<Vec<UserCapabilities>>,
}

impl User {
    pub fn has_capability(&self, capability: &UserCapabilities) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|capabilities| capabilities.contains(capability))
    }

    /// Verified members (membership approved by the board) and editors may see
    /// members-only links of online meetings.
    pub fn may_see_members_only_links(&self) -> bool {
        self.has_capability(&UserCapabilities::UpdateMeetings)
            || self
                .member
                .as_ref()
                .is_some_and(|member| member.status == Some(MembershipStatus::Approved))
    }

    /// The internal documents are for verified members, editors and those who maintain them.
    pub fn may_read_documents(&self) -> bool {
        self.has_capability(&UserCapabilities::UpdateDocuments) || self.may_see_members_only_links()
    }
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone, sqlx::Type)]
#[sqlx(type_name = "user_capability")]
pub enum UserCapabilities {
    UpdateMeetings,
    GetUsers,
    UpdateMemberStatus,
    CreateMember,
    SendMassEmail,
    UpdateDocuments,
}

/// An internal document. `title` is derived from `content` (`document_rules::derive_title`).
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct WikiDocument {
    pub _id: String,
    pub title: String,
    /// Markdown.
    pub content: String,
    pub group_ids: Vec<String>,
    /// Someone has it open in the editor, so `content` may be a few seconds behind.
    #[serde(default)]
    pub editing: bool,
}

/// An automatically kept earlier text of a document.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct WikiDocumentVersion {
    pub _id: String,
    /// Markdown.
    pub content: String,
    /// Display names of those who changed the text since the version before.
    pub editors: Vec<String>,
    #[ts(type = "number")]
    pub saved_at: i64,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct GetDocumentVersionsResponseBody {
    /// Newest first.
    pub versions: Vec<WikiDocumentVersion>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct WikiDocumentSummary {
    pub _id: String,
    pub title: String,
}

/// A group with its documents in display order.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct WikiDocumentGroup {
    pub _id: String,
    pub name: String,
    pub document_ids: Vec<String>,
}

/// Groups in display order; `documents` holds every document once, for the titles.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct GetDocumentsResponseBody {
    pub groups: Vec<WikiDocumentGroup>,
    pub documents: Vec<WikiDocumentSummary>,
    /// Documents in no group, alphabetical.
    pub ungrouped_ids: Vec<String>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct WikiDocumentHit {
    pub _id: String,
    pub title: String,
    /// The text around the first hit; empty when only the title matched.
    pub snippet: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct SearchDocumentsResponseBody {
    pub hits: Vec<WikiDocumentHit>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct CreateDocumentRequestBody {
    pub title: String,
    /// Markdown below the title; the title becomes the first heading.
    pub content: String,
    pub group_ids: Vec<String>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct SetDocumentGroupsRequestBody {
    pub document_id: String,
    pub group_ids: Vec<String>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct DeleteDocumentRequestBody {
    pub document_id: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct CreateDocumentGroupRequestBody {
    pub name: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct RenameDocumentGroupRequestBody {
    pub group_id: String,
    pub name: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct DeleteDocumentGroupRequestBody {
    pub group_id: String,
}

/// The wanted order. Ids that are gone are skipped; groups left out follow by name.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct OrderDocumentGroupsRequestBody {
    pub group_ids: Vec<String>,
}

/// The wanted order inside a group. Ids not in the group are skipped; documents left out
/// follow by title.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct OrderGroupDocumentsRequestBody {
    pub group_id: String,
    pub document_ids: Vec<String>,
}

#[derive(TS, ToSchema, Validate)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct SubmittedMember {
    #[serde(rename = "type")]
    pub _type: MemberType,
    pub natural_person: bool,
    #[validate]
    pub name: Option<Name>,
    #[validate(max_length = 100)]
    pub institution: Option<String>,
    #[validate(max_length = 20)]
    pub pronouns: Option<String>,
    #[validate]
    pub address: Address,
    #[validate(pattern = r"^[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}$")]
    pub email: String,
    pub phone: Option<String>,
    #[validate(max_length = 500)]
    pub user_notes: Option<String>,
    #[validate(max_length = 100)]
    pub reference: Option<String>,
    pub approved_charter: bool,
    pub approved_privacy: bool,
    pub above_18: bool,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct InternalMember {
    #[serde(rename = "type")]
    pub _type: MemberType,
    pub natural_person: bool,
    pub name: Option<Name>,
    pub institution: Option<String>,
    pub pronouns: Option<String>,
    pub address: Address,
    pub email: String,
    pub phone: Option<String>,
    #[ts(type = "number")]
    pub start_time_ms: i64,
    #[ts(type = "number | null")]
    pub end_time_ms: Option<i64>,
    pub status: Option<MembershipStatus>,
    pub user_notes: Option<String>,
    pub admin_notes: Option<String>,
    pub reference: Option<String>,
    pub approved_charter: bool,
    pub approved_privacy: bool,
    pub above_18: bool,
    pub honorary: bool,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone, sqlx::Type)]
#[sqlx(type_name = "membership_status")]
pub enum MembershipStatus {
    Approved,
    Rejected,
    Pending,
    Left,
    Expelled,
}

#[derive(TS, ToSchema, Validate)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct Name {
    /// Voller Name wie er im Pass oder Personaldokument steht
    #[validate(min_length = 1)]
    #[validate(max_length = 100)]
    pub passport: String,
    #[validate(min_length = 1)]
    #[validate(max_length = 100)]
    pub first_name: String,
    #[validate(min_length = 1)]
    #[validate(max_length = 100)]
    pub last_name: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "member_type")]
pub enum MemberType {
    Active,
    Supporting,
}

#[derive(TS, ToSchema, Validate)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
pub struct Address {
    #[validate(min_length = 1)]
    #[validate(max_length = 50)]
    pub street: String,
    #[validate(min_length = 1)]
    #[validate(max_length = 10)]
    pub number: String,
    #[validate(max_length = 50)]
    pub addition: Option<String>,
    #[validate(min_length = 5)]
    #[validate(max_length = 5)]
    pub zip: String,
    #[validate(min_length = 1)]
    #[validate(max_length = 50)]
    pub city: String,
    #[validate(min_length = 1)]
    #[validate(max_length = 50)]
    pub country: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct UpdateMeetingRequestBody {
    pub meeting: Meeting,
    pub delete: Option<bool>,
}

/// The author-supplied content of a new meeting. Server-owned fields (`_id`,
/// `changed`, `deleted_at`, `attendance`, `rating`, `cancelled`, `location`, `status`)
/// are deliberately absent, and sending them is rejected, so a client cannot set them.
/// New meetings are always `Planned`: an editor publishes each one by hand.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct NewMeeting {
    pub title: String,
    pub authority: String,
    pub age_restriction: Vec<u8>,
    /// Start time as UTC timestamp in milliseconds.
    #[ts(type = "number")]
    pub time: i64,
    /// A stored place (the server copies its name and coordinates). A meeting takes place
    /// at a stored place (`place_id`) or at a place to be announced
    /// (`place_to_be_announced: true`), not both; online (`online`); or hybrid: online and
    /// at one of the two. This is the venue rule the other docs refer to.
    pub place_id: Option<String>,
    pub online: Option<NewOnlineMeeting>,
    /// The place is not fixed yet ("Ort wird noch bekanntgegeben").
    #[serde(default)]
    pub place_to_be_announced: bool,
    pub description: String,
    pub price: Vec<f32>,
    pub trigger_warning: Option<String>,
    pub accessibility: Option<String>,
    pub tags: MeetingTags,
}

impl NewMeeting {
    /// The meeting to store, before `place_rules::finish_venue` resolves its place and the
    /// database assigns `_id` and `changed`.
    pub fn into_meeting(self) -> Meeting {
        Meeting {
            _id: String::new(),
            title: self.title,
            authority: self.authority,
            age_restriction: self.age_restriction,
            time: Some(self.time),
            location: None,
            place_id: self.place_id,
            online: self.online.map(OnlineMeeting::from),
            place_to_be_announced: self.place_to_be_announced,
            description: self.description,
            price: self.price,
            trigger_warning: self.trigger_warning,
            attendance: None,
            rating: None,
            accessibility: self.accessibility,
            tags: self.tags,
            status: MeetingStatus::Planned,
            changed: None,
            cancelled: Some(false),
            deleted_at: None,
        }
    }
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct CreateMeetingsRequestBody {
    pub meetings: Vec<NewMeeting>,
}

/// The created meetings with their server-assigned `_id`, in request order. All are
/// `Planned`: not public until an editor sets them to `Active` via `update_meeting`.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct CreateMeetingsResponseBody {
    pub meetings: Vec<Meeting>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
pub enum CreateMeetingsErrorCode {
    /// The body is not valid JSON or does not match `CreateMeetingsRequestBody`. Nothing was created.
    InvalidBody,
    /// At least one meeting failed validation (see `index`). Nothing was created.
    InvalidMeeting,
    /// The database failed before the batch was committed. Nothing was created.
    Internal,
    /// The database did not confirm the commit: the meetings may exist.
    PartiallyCreated,
}

/// Error body of `POST /api/create_meetings/`. `message` is German and meant for the member.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct CreateMeetingsErrorBody {
    pub code: CreateMeetingsErrorCode,
    /// Zero-based index of the offending meeting for `InvalidMeeting`.
    pub index: Option<u32>,
    pub message: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct GetMeetingsResponseBody {
    pub meetings: Vec<Meeting>,
    pub selected_total_count: u32,
    /// Latest `changed[].at` or `deleted_at` (ms) of the meetings selected by the query
    /// (all of the type, or those changed since `since`); `None` if there are none.
    #[ts(type = "number | null")]
    pub last_updated: Option<i64>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct GetUsersResponseBody {
    pub users: Vec<User>,
    pub total_count: u32,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone, Copy)]
pub enum MeetingTypeQuery {
    Active,
    Planned,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct SetOwnMemberDataRequestBody {
    pub member: SubmittedMember,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct UpdateMemberStatusRequestBody {
    pub user_id: String,
    pub new_status: MembershipStatus,
    pub send_mail: bool,
    pub update_reason: Option<String>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct EmailAttachment {
    pub filename: String,
    pub content_type: String,
    /// base64 encoded data
    pub data: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct SendEmailPreviewRequestBody {
    pub subject: String,
    pub body: String,
    pub attachments: Vec<EmailAttachment>,
    pub reply_to: Option<String>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct SendEmailPreviewResponseBody {
    pub preview_id: String,
    pub recipient_count: u32,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct ConfirmSendEmailRequestBody {
    pub preview_id: String,
    pub verification_code: String,
    pub testing_mode: Option<bool>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct ConfirmSendEmailResponseBody {
    pub sent_count: u32,
    pub failed_count: u32,
}

#[derive(Deserialize, Debug, Serialize, Clone, PartialEq, sqlx::Type)]
#[sqlx(type_name = "draft_status")]
pub enum DraftStatus {
    Pending,
    Processing,
}

#[derive(Deserialize, Debug, Serialize, Clone)]
pub struct EmailDraft {
    pub _id: String,
    pub sender_id: String,
    pub sender_email: String,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<EmailAttachment>,
    pub verification_code: String,
    pub created_at: i64,
    pub recipient_count: u32,
    pub status: DraftStatus,
    pub reply_to: Option<String>,
}

#[derive(Deserialize, Debug, Serialize, Clone)]
pub struct SentEmailLog {
    pub _id: String,
    pub sender_id: String,
    pub sender_email: String,
    pub subject: String,
    pub body: String,
    pub attachment_names: Vec<String>,
    pub sent_at: i64,
    pub successful_count: u32,
    pub failed_count: u32,
    pub failed_emails: Vec<String>,
    pub reply_to: Option<String>,
}

/// Query parameters for get_meetings endpoint
#[derive(Debug, Deserialize, ToSchema)]
pub struct GetMeetingsQuery {
    /// Meeting type: "Active" or "Planned"
    pub t: String,
    /// Limit number of results
    pub l: Option<i64>,
    /// From index (pagination offset)
    pub i: Option<i64>,
    /// Only return meetings updated/deleted since this timestamp (ms). Used for delta sync.
    pub since: Option<i64>,
    /// Only return meetings starting at or after this timestamp (ms), e.g. the upcoming
    /// ones for the duplicate check of the bulk import. Not combinable with `since`.
    pub from: Option<i64>,
}

/// Query parameters of `GET /api/meetings_overview/`. Dates, unlike the millisecond
/// timestamps of `get_meetings`.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
pub struct MeetingsOverviewQuery {
    /// First day (YYYY-MM-DD, Berlin time); default today.
    pub from: Option<String>,
    /// Last day (YYYY-MM-DD, Berlin time, inclusive); default: no end.
    pub to: Option<String>,
}

/// Published meetings for AI assistants and other tools (`GET /api/meetings_overview/`).
/// Fields are only ever added, never renamed or retyped: tools outside this repository
/// read them.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Serialize, Debug)]
pub struct MeetingsOverview {
    /// Always "Europe/Berlin": the zone of `start` and of the `from`/`to` days.
    pub time_zone: String,
    /// Sorted by start; at most 500, the earliest ones.
    pub meetings: Vec<MeetingSummary>,
    /// More meetings are in the range than were returned: ask again with a shorter one.
    pub truncated: bool,
}

/// One published meeting in `MeetingsOverview`: no description and no links to online
/// meetings. `place` and `place_to_be_announced` never come together; `online` may come with
/// either (`hybrid`). An old meeting may have none of them.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Serialize, Debug, PartialEq)]
pub struct MeetingSummary {
    pub id: String,
    /// Start in Berlin time, e.g. "2026-10-27T19:00".
    pub start: String,
    pub title: String,
    /// Name of the place; null for online-only meetings, places to be announced and old
    /// meetings without a place.
    pub place: Option<String>,
    /// The meeting is online (only, or hybrid); its link is not part of the overview.
    pub online: bool,
    /// Platform of an online meeting, e.g. "Zoom"; null if not online or unknown.
    pub platform: Option<String>,
    pub place_to_be_announced: bool,
    /// Online and in person, at `place` or at a place to be announced. Added 2026-10;
    /// before, `online` never came together with a place.
    pub hybrid: bool,
    pub cancelled: bool,
    /// The meeting's page on the website.
    pub url: String,
}

/// Query parameters for get_users endpoint
#[derive(Debug, Deserialize, ToSchema)]
pub struct GetUsersQuery {
    /// Limit number of results
    pub l: Option<i64>,
    /// From index (pagination offset)
    pub i: Option<i64>,
    /// Search term
    pub s: Option<String>,
    /// Sort by field
    pub sb: Option<String>,
    /// Sort order ("asc" or "desc")
    pub so: Option<String>,
}

/// A meeting as stored before places, online meetings and "to be announced" existed (no
/// `place_id`, `online` or `place_to_be_announced` in the document) and without a
/// location. Tests set what they need.
#[cfg(test)]
pub(crate) fn stored_test_meeting() -> Meeting {
    serde_json::from_value(serde_json::json!({
        "_id": "abcde", "title": "A", "authority": "", "age_restriction": [0],
        "time": 1_793_124_000_000_i64, "location": null,
        "description": "", "price": [0.0], "trigger_warning": null, "attendance": null,
        "rating": null, "accessibility": null,
        "tags": {"freeform": [], "common": [], "queer": []}, "status": "Active",
        "changed": null, "cancelled": false, "deleted_at": null
    }))
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The web checks the passkey options against these generated types, so a type that
    /// spells a value differently from serde refuses every real answer.
    #[test]
    fn the_web_types_of_the_passkey_values_are_what_the_server_sends() {
        fn sent_as_typed<T: TS + Serialize>(values: &[T]) {
            let declaration = T::decl();
            for value in values {
                let sent = serde_json::to_string(value).unwrap();
                assert!(declaration.contains(&sent), "{declaration} lacks {sent}");
            }
            assert_eq!(
                declaration.matches('"').count(),
                2 * values.len(),
                "{declaration} has other values"
            );
        }
        sent_as_typed(&[
            PasskeyCredentialProtection::UserVerificationOptional,
            PasskeyCredentialProtection::UserVerificationOptionalWithCredentialIdList,
            PasskeyCredentialProtection::UserVerificationRequired,
        ]);
        sent_as_typed(&[
            PasskeyUserVerification::Required,
            PasskeyUserVerification::Preferred,
            PasskeyUserVerification::Discouraged,
        ]);
        sent_as_typed(&[
            PasskeyResidentKey::Discouraged,
            PasskeyResidentKey::Preferred,
            PasskeyResidentKey::Required,
        ]);
        sent_as_typed(&[
            PasskeyAttestation::None,
            PasskeyAttestation::Indirect,
            PasskeyAttestation::Direct,
        ]);
        sent_as_typed(&[PasskeyCredentialType::PublicKey]);
        sent_as_typed(&[
            PasskeyTransport::Usb,
            PasskeyTransport::Nfc,
            PasskeyTransport::Ble,
            PasskeyTransport::Internal,
            PasskeyTransport::Hybrid,
        ]);
    }

    /// ts-rs writes the file of every exported type and removes none: the file of a type
    /// that is gone would stay for the website to import. Every file of the directory is the
    /// export of a type in this crate's source, or the policy's copy.
    #[test]
    fn every_file_of_the_web_types_is_an_export() {
        use std::collections::BTreeSet;
        use std::path::Path;
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let web_copy = Path::new(crate::auth::policy::WEB_COPY);
        let mut exported =
            BTreeSet::from([web_copy.file_name().unwrap().to_str().unwrap().to_string()]);
        let mut sources = vec![manifest.join("src")];
        while let Some(path) = sources.pop() {
            if path.is_dir() {
                for entry in std::fs::read_dir(&path).unwrap() {
                    sources.push(entry.unwrap().path());
                }
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            let mut lines = source.lines();
            while let Some(line) = lines.next() {
                // An export is recognised by its attribute, which starts its line (after the
                // indentation); the same text inside a line, as in this test, is none.
                if !line.trim_start().starts_with("#[ts(export") {
                    continue;
                }
                // The attribute stands above its type, with other attributes in between.
                let name = lines
                    .by_ref()
                    .find_map(|line| {
                        let line = line.trim_start();
                        line.strip_prefix("pub struct ")
                            .or_else(|| line.strip_prefix("pub enum "))
                    })
                    .unwrap_or_else(|| panic!("{}: an export without a type", path.display()));
                let name: String = name
                    .chars()
                    .take_while(|character| character.is_alphanumeric() || *character == '_')
                    .collect();
                exported.insert(format!("{name}.ts"));
            }
        }
        let directory = manifest.join(web_copy.parent().unwrap());
        let files: BTreeSet<String> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        let strays: Vec<&String> = files.difference(&exported).collect();
        assert!(
            strays.is_empty(),
            "{} is generated by ts-rs only and has files no type exports: {strays:?}. Delete \
             the file, or export its type from the server",
            directory.display()
        );
    }

    #[test]
    fn stored_meetings_without_the_new_field_are_saved_with_it() {
        let meeting = stored_test_meeting();
        assert!(!meeting.place_to_be_announced);
        let saved = serde_json::to_value(&meeting).unwrap();
        assert_eq!(saved["place_to_be_announced"], serde_json::json!(false));
    }

    #[test]
    fn venue_reads_the_in_person_and_the_online_part_separately() {
        let location = MeetingLocation {
            name: "Café Neruda".to_string(),
            lat: 48.37,
            lon: 10.89,
        };
        let online = OnlineMeeting {
            platform: "Zoom".to_string(),
            url: None,
            members_only: true,
            url_hidden: false,
        };
        let meeting = |with_location: bool, with_online: bool, to_be_announced: bool| {
            let mut meeting = stored_test_meeting();
            meeting.location = with_location.then(|| location.clone());
            meeting.online = with_online.then(|| online.clone());
            meeting.place_to_be_announced = to_be_announced;
            meeting
        };
        let venue = |in_person, online| Venue { in_person, online };
        let place = InPerson::Place(&location);

        assert_eq!(meeting(true, false, false).venue(), venue(place, None));
        assert_eq!(
            meeting(true, true, false).venue(),
            venue(place, Some(&online))
        );
        assert_eq!(
            meeting(false, true, false).venue(),
            venue(InPerson::NoPlace, Some(&online))
        );
        assert_eq!(
            meeting(false, false, false).venue(),
            venue(InPerson::NoPlace, None)
        );
        // A location left over next to "to be announced" is not shown.
        assert_eq!(
            meeting(true, false, true).venue(),
            venue(InPerson::ToBeAnnounced, None)
        );
        assert_eq!(
            meeting(true, true, true).venue(),
            venue(InPerson::ToBeAnnounced, Some(&online))
        );

        let hybrid = |with_location, with_online, to_be_announced| {
            meeting(with_location, with_online, to_be_announced)
                .venue()
                .is_hybrid()
        };
        assert!(hybrid(true, true, false) && hybrid(false, true, true));
        assert!(!hybrid(true, false, false) && !hybrid(false, true, false));
        assert!(!hybrid(false, false, true) && !hybrid(false, false, false));
    }

    #[test]
    fn meeting_page_urls_are_built_from_the_origin() {
        let mut meeting = stored_test_meeting();
        meeting._id = "a b&c".to_string();
        for origin in ["https://queer-augsburg.de", "https://queer-augsburg.de/"] {
            assert_eq!(
                meeting.page_url(&Url::parse(origin).unwrap()).as_str(),
                "https://queer-augsburg.de/?m=a+b%26c"
            );
        }
    }

    #[test]
    fn into_meeting_sets_server_owned_fields() {
        let new_meeting = NewMeeting {
            title: "Stammtisch".to_string(),
            authority: "Paul".to_string(),
            age_restriction: vec![18],
            time: 1_793_124_000_000,
            place_id: Some("p1".to_string()),
            online: None,
            place_to_be_announced: false,
            description: "Beschreibung".to_string(),
            price: vec![5.0],
            trigger_warning: Some("Laut".to_string()),
            accessibility: None,
            tags: MeetingTags {
                freeform: vec!["Tanz".to_string()],
                common: vec![CommonMeetingTag::Meet],
                queer: vec![QueerMeetingTag::Everyone],
            },
        };

        let meeting = new_meeting.clone().into_meeting();

        assert_eq!(meeting._id, "");
        assert_eq!(meeting.changed, None);
        assert_eq!(meeting.time, Some(new_meeting.time));
        assert_eq!(meeting.attendance, None);
        assert_eq!(meeting.rating, None);
        assert_eq!(meeting.cancelled, Some(false));
        assert_eq!(meeting.deleted_at, None);
        assert_eq!(meeting.title, new_meeting.title);
        assert_eq!(
            meeting.location, None,
            "the server copies it from the place"
        );
        assert_eq!(meeting.place_id.as_deref(), Some("p1"));
        assert_eq!(meeting.tags, new_meeting.tags);
        assert_eq!(meeting.status, MeetingStatus::Planned);
    }

    #[test]
    fn new_meeting_rejects_server_owned_fields() {
        let json = r#"{"title":"A","authority":"","age_restriction":[0],"time":1793124000000,
            "place_id":"p1","online":null,"description":"","price":[0],
            "trigger_warning":null,"accessibility":null,
            "tags":{"freeform":[],"common":[],"queer":[]},"rating":5}"#;
        let err = serde_json::from_str::<NewMeeting>(json).unwrap_err();
        assert!(err.to_string().contains("unknown field `rating`"), "{err}");
        let with_status = json.replace(r#""rating":5"#, r#""status":"Active""#);
        let err = serde_json::from_str::<NewMeeting>(&with_status).unwrap_err();
        assert!(err.to_string().contains("unknown field `status`"), "{err}");
        // Coordinates never come from the client.
        let with_location = json.replace(r#","rating":5"#, "").replace(
            r#""place_id":"p1""#,
            r#""location":{"name":"X","lat":1,"lon":1}"#,
        );
        let err = serde_json::from_str::<NewMeeting>(&with_location).unwrap_err();
        assert!(
            err.to_string().contains("unknown field `location`"),
            "{err}"
        );
        // The hidden-link handshake is for editing stored meetings only.
        let with_hidden_link = json.replace(r#","rating":5"#, "").replace(
            r#""online":null"#,
            r#""online":{"platform":"Zoom","url":null,"members_only":true,"url_hidden":true}"#,
        );
        let err = serde_json::from_str::<NewMeeting>(&with_hidden_link).unwrap_err();
        assert!(
            err.to_string().contains("unknown field `url_hidden`"),
            "{err}"
        );
    }
}

// The own login: bodies of the routes under /api/auth/. ---------------------------------------

/// What went wrong in a route under `/api/auth/` or at the origin guard. The web handles some
/// codes itself and shows `message` for the others.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum AuthErrorCode {
    NoSession,
    InvalidEmail,
    InvalidRedirect,
    RateLimited,
    LinkInvalid,
    LinkExpired,
    LinkUsed,
    CeremonyInvalid,
    PasskeyRejected,
    PasskeyExists,
    TooManyPasskeys,
    InvalidName,
    NotFound,
    OriginRejected,
    Internal,
    /// Adding or removing a second factor needs a full login of the last 15 minutes: the
    /// mailed link, and the second factor if the account has one.
    ReauthRequired,
    /// The link's address is the contact address of a member whose account has no login
    /// email: the board sets it, a new empty account would split the member.
    AccountNeedsBoard,
    /// The request is not one of the route: no JSON body of the route's shape, or no such
    /// route. A page of an older or newer web than the server sends it.
    InvalidRequest,
    /// The link's account has a second factor, and the request proved none: the page asks
    /// for the passkey or the code and sends the link again with it. The link stays usable.
    SecondFactorRequired,
    /// The passkey's answer or the code given with the link was not accepted. The link
    /// stays usable until it has been refused too often (`link_void`).
    SecondFactorRejected,
    /// The link was given a wrong second factor too often and logs nobody in any more.
    LinkVoid,
    /// `POST /api/auth/session_revoke/`: the id names none of the caller's logins. It is
    /// unknown, another account's, or of a session that has ended or is no login.
    SessionNotFound,
    /// The account has an Authenticator-App that a code confirmed: one per account, so a new
    /// one is set up only after it is removed.
    TotpExists,
}

/// Error body of every route under `/api/auth/` and of the origin guard. `message` is German
/// and meant for the member. A 429 also carries `Retry-After` in seconds.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct AuthErrorBody {
    pub code: AuthErrorCode,
    pub message: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct MagicLinkRequestBody {
    pub email: String,
    /// A path of the website to go to after the login; `null` is `/ich`.
    pub redirect_to: Option<String>,
}

/// The token from the link's fragment (`#token=…`), for looking at the link and for starting
/// its passkey step.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct MagicLinkTokenBody {
    pub token: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct MagicLinkInspectResponseBody {
    /// The login email the link was sent to, lower case.
    pub email: String,
    /// `false`: opening the link creates the account.
    pub account_exists: bool,
    /// What the account can prove after the link, one of which a login must: empty for an
    /// account without a second factor, which the link alone logs in.
    pub second_factors: Vec<SecondFactorKind>,
}

/// The link's token, and with it the second factor of an account that has one.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct MagicLinkVerifyRequestBody {
    pub token: String,
    /// Left out, or `null`, by an account without a second factor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_factor: Option<SecondFactorBody>,
}

/// The second factor a login gives, exactly one of the two.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
#[serde(rename_all = "snake_case")]
pub enum SecondFactorBody {
    /// The code the Authenticator-App shows: six digits, spaces are ignored.
    Totp(String),
    Passkey(PasskeyAnswerBody),
}

/// A passkey's answer to the ceremony `POST /api/auth/passkey_second_factor_start/` started
/// for the same link.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct PasskeyAnswerBody {
    pub ceremony_id: String,
    /// `AuthenticationResponseJSON` of `@simplewebauthn/browser`.
    #[ts(type = "unknown")]
    #[schema(value_type = Object)]
    pub credential: serde_json::Value,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct MagicLinkVerifyResponseBody {
    /// The path the link was requested for.
    pub redirect_to: String,
    /// The account was created by this login.
    pub created: bool,
}

/// The start of the passkey step of a login: the ceremony the passkey's answer is sent back
/// with (`PasskeyAnswerBody`), and the `publicKey` member of the WebAuthn request options, as
/// `@simplewebauthn/browser` takes it (`optionsJSON`).
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeySecondFactorStartResponseBody {
    pub ceremony_id: String,
    pub options: PasskeyRequestOptions,
}

/// The start of a passkey registration: the ceremony to finish, and the `publicKey` member of
/// the WebAuthn creation options, as `@simplewebauthn/browser` takes it (`optionsJSON`).
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeyRegisterStartResponseBody {
    pub ceremony_id: String,
    pub options: PasskeyCreationOptions,
}

/// `PublicKeyCredentialRequestOptionsJSON`, the members an assertion by one of an account's
/// passkeys uses, as `@simplewebauthn/browser` takes them (`optionsJSON`). Byte strings are
/// base64url without padding.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyRequestOptions {
    pub challenge: String,
    /// Milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u32>,
    pub rp_id: String,
    /// The account's passkeys.
    pub allow_credentials: Vec<PasskeyDescriptor>,
    pub user_verification: PasskeyUserVerification,
}

/// `PublicKeyCredentialCreationOptionsJSON`, the members a passkey registration uses.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyCreationOptions {
    pub rp: PasskeyRelyingParty,
    pub user: PasskeyUser,
    pub challenge: String,
    pub pub_key_cred_params: Vec<PasskeyAlgorithm>,
    /// Milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u32>,
    /// The passkeys the account has already, which the authenticator must not make again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_credentials: Option<Vec<PasskeyDescriptor>>,
    pub authenticator_selection: PasskeyAuthenticatorSelection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attestation: Option<PasskeyAttestation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<PasskeyRegistrationExtensions>,
}

/// A credential named in a ceremony: its type and its id, and in an assertion the ways its
/// authenticator can be reached, if the stored passkey has any (most have none: they are kept
/// only from a registration whose attestation is checked).
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeyDescriptor {
    #[serde(rename = "type")]
    pub type_: PasskeyCredentialType,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transports: Option<Vec<PasskeyTransport>>,
}

/// How an authenticator is reached (WebAuthn's `AuthenticatorTransport`), a hint for the
/// browser. The website refuses a start whose passkeys name a value it does not know, so a
/// value added here breaks the passkey step in every bundle from before it.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum PasskeyTransport {
    Usb,
    Nfc,
    Ble,
    Internal,
    Hybrid,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
pub enum PasskeyCredentialType {
    #[serde(rename = "public-key")]
    PublicKey,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum PasskeyUserVerification {
    Required,
    Preferred,
    Discouraged,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeyRelyingParty {
    pub name: String,
    pub id: String,
}

/// The account as the authenticator keeps it: the user handle (base64url) and the login
/// email as name and display name.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyUser {
    pub id: String,
    pub name: String,
    pub display_name: String,
}

/// A signature algorithm the server takes, by its COSE number.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeyAlgorithm {
    #[serde(rename = "type")]
    pub type_: PasskeyCredentialType,
    #[ts(type = "number")]
    pub alg: i64,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyAuthenticatorSelection {
    pub resident_key: PasskeyResidentKey,
    pub require_resident_key: bool,
    pub user_verification: PasskeyUserVerification,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum PasskeyResidentKey {
    Discouraged,
    Preferred,
    Required,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum PasskeyAttestation {
    None,
    Indirect,
    Direct,
}

/// The registration extensions webauthn-rs asks for (`credProtect`, `uvm`, `credProps`).
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyRegistrationExtensions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_protection_policy: Option<PasskeyCredentialProtection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforce_credential_protection_policy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uvm: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cred_props: Option<bool>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
// Each value is spelled out: ts-rs 7 lower-cases variants under `rename_all = "camelCase"`,
// so the web type would not match what serde sends.
pub enum PasskeyCredentialProtection {
    #[serde(rename = "userVerificationOptional")]
    UserVerificationOptional,
    #[serde(rename = "userVerificationOptionalWithCredentialIDList")]
    UserVerificationOptionalWithCredentialIdList,
    #[serde(rename = "userVerificationRequired")]
    UserVerificationRequired,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Clone)]
pub struct PasskeyRegisterFinishRequestBody {
    pub ceremony_id: String,
    /// `RegistrationResponseJSON` of `@simplewebauthn/browser`.
    #[ts(type = "unknown")]
    #[schema(value_type = Object)]
    pub credential: serde_json::Value,
    /// 1 to 64 characters after trimming, no control characters.
    pub name: String,
}

/// How a session was made. Labels are the Postgres enum `session_method`'s: a row keeps the
/// label it was written with, also `Passkey`, which only a release with a login by passkey
/// alone writes.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Hash, Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "session_method")]
pub enum SessionMethod {
    MagicLink,
    Passkey,
    /// `POST /api/auth/dev_login/`, only on a server with `dev.enabled`.
    Dev,
}

/// What an account proves after the mailed link, if it has one. Labels are the Postgres enum
/// `session_second_factor`'s.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Hash, Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "session_second_factor")]
pub enum SecondFactorKind {
    /// One of the account's passkeys.
    Passkey,
    /// A code of the account's Authenticator-App (RFC 6238).
    Totp,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct SessionResponseBody {
    pub user_id: String,
    /// The login email; `null` only if it was removed by hand after the login.
    pub email: Option<String>,
    pub method: SessionMethod,
    /// What the session proved after the mailbox, at its login or later by registering a
    /// passkey or confirming the Authenticator-App; `null`: nothing, which is a login while
    /// the account has no second factor, and for the dev login.
    pub second_factor: Option<SecondFactorKind>,
    #[ts(type = "number")]
    pub created_at: i64,
    /// When the session ends unless used before (sliding), never after its absolute end.
    #[ts(type = "number")]
    pub expires_at: i64,
    /// How much longer the login counts as recent, by the server's clock: until then, steps
    /// that need a recent login (adding or removing a second factor) work without logging in
    /// again. 0 once it does not.
    #[ts(type = "number")]
    pub recent_login_left_ms: i64,
}

/// The kind of device a login was made on, as far as its browser said.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Hash, Clone, Copy)]
pub enum DeviceKind {
    Desktop,
    Phone,
    Tablet,
}

/// The device a login was made on, reduced from the `User-Agent` header of the request that
/// made the session (`auth::device`); the header itself is not kept. Approximate: a browser
/// built on another's engine reads as that one (Brave, Vivaldi, DuckDuckGo: `Chrome` or
/// `Safari`), the view an app opens a link in as the engine's browser or as none, an iPad in
/// Safari's default desktop mode as `macOS` and `Desktop`, and an Android device that asks
/// for the desktop site as `Linux` and `Desktop`. All three are `null` for a session from
/// before the device was kept, for a request without the header, and for a header that
/// names nothing the server knows.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct SessionDevice {
    /// One of `Firefox`, `Chrome`, `Safari`, `Edge`, `Opera`, `Samsung Internet`. A later
    /// server may name more: a page shows a value it does not know as it is.
    pub browser: Option<String>,
    /// One of `Windows`, `macOS`, `Linux`, `Android`, `iOS`, `iPadOS`, `ChromeOS`; as with
    /// `browser`, a later server may name more.
    pub os: Option<String>,
    pub kind: Option<DeviceKind>,
}

/// One of the caller's logins (`GET /api/auth/sessions/`).
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct SessionInfo {
    /// A random id of the session (a UUID), which `POST /api/auth/session_revoke/` takes.
    pub id: String,
    /// `true` for the session of this request: exactly one of the list.
    pub current: bool,
    /// When the login was made.
    #[ts(type = "number")]
    pub created_at: i64,
    /// The session's last activity, written at most once a minute: by a request of the
    /// session, and by an open document editor, which checks its session every 30 seconds.
    /// An editor left open in a tab keeps a session active.
    #[ts(type = "number")]
    pub last_seen_at: i64,
    /// `Passkey` only on a session from before the second factor.
    pub method: SessionMethod,
    /// What the session proved after the mailbox, at its login or later by registering a
    /// passkey or confirming the Authenticator-App; `null`: nothing, which is a login while
    /// the account has no second factor, and for the dev login.
    pub second_factor: Option<SecondFactorKind>,
    pub device: SessionDevice,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct SessionsResponseBody {
    /// Most recent activity first, of equally recent ones the newest login first; at most
    /// 100, of which one is the session of this request.
    pub sessions: Vec<SessionInfo>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct SessionRevokeRequestBody {
    /// The `id` of one of the caller's logins, as `GET /api/auth/sessions/` gives it.
    pub id: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeyInfo {
    pub id: String,
    pub name: String,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub last_used_at: Option<i64>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeysResponseBody {
    /// Newest first.
    pub passkeys: Vec<PasskeyInfo>,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeyResponseBody {
    pub passkey: PasskeyInfo,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeyRenameRequestBody {
    pub id: String,
    /// 1 to 64 characters after trimming, no control characters.
    pub name: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct PasskeyDeleteRequestBody {
    pub id: String,
}

/// `GET /api/auth/totp/`: the account's Authenticator-App.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct TotpResponseBody {
    /// When a code confirmed its setup; `null` without one that is confirmed (a setup that
    /// waits for its code is none).
    #[ts(type = "number | null")]
    pub confirmed_at: Option<i64>,
}

/// The start of the setup of an Authenticator-App: its secret, which a code from the app
/// confirms (`POST /api/auth/totp_register_finish/`) within 15 minutes. The one answer of
/// the server that holds a secret, so it derives no `Debug`: nothing prints it.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Serialize)]
pub struct TotpRegisterStartResponseBody {
    /// The key as a member types it into an app: base32 (RFC 4648), 32 characters, without
    /// padding.
    pub secret: String,
    /// `otpauth://totp/…`, for the QR code: the same key, the site's name as issuer and the
    /// login email as the account's name.
    pub otpauth_url: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct TotpRegisterFinishRequestBody {
    /// The code the app shows: six digits, spaces are ignored.
    pub code: String,
}

#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct DevLoginRequestBody {
    pub email: String,
}

/// What became of the login email of a member the board created.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone, Copy)]
pub enum AdminCreateMemberLoginEmail {
    /// The contact address is the login email now, unverified until a link to it is opened.
    Set,
    /// Another account has the contact address as login email; the member has none.
    Taken,
    /// The contact address cannot receive our mail; the member has no login email.
    Unusable,
}

/// `POST /api/admin_create_member/`: the new member, and what became of its login email.
#[derive(TS, ToSchema)]
#[ts(export, export_to = "../web/src/apiTypes/")]
#[derive(Deserialize, Debug, Serialize, PartialEq, Eq, Clone)]
pub struct AdminCreateMemberResponseBody {
    pub user_id: String,
    pub login_email: AdminCreateMemberLoginEmail,
}
