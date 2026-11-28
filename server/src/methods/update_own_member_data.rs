use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_valid::Validate;
use std::net::SocketAddr;

use crate::{
    auth::mail::{send_in_background, Mail},
    db::storable_value,
    extractors::AuthExtractor,
    state::AppState,
    types::{SetOwnMemberDataRequestBody, SubmittedMember},
};

/// Saves the account's member data. A mail confirms it to the account's login email, never to
/// an address from the request (the route needs only a session, which anyone with a mailbox
/// can have), in the background, and at most `auth.limits.memberMailsPerHour` per account and
/// per client: past that the data is saved without a mail.
#[utoipa::path(
    post,
    path = "/api/update_own_member_data/",
    request_body = SetOwnMemberDataRequestBody,
    responses(
        (status = 200, description = "Member data updated; a confirmation mail goes to the login email unless the account or the client had too many this hour"),
        (status = 401, description = "Unauthorized"),
        (status = 400, description = "Validation error")
    ),
    tag = "members"
)]
pub async fn update_own_member_data(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AuthExtractor(auth): AuthExtractor,
    Json(body): Json<SetOwnMemberDataRequestBody>,
) -> Response {
    let user_id = match auth.user_id() {
        Some(user_id) => user_id,
        None => return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response(),
    };

    if let Err(e) = body.member.validate() {
        return (StatusCode::BAD_REQUEST, e.to_string()).into_response();
    }

    if let Err(e) = validate_submitted_member(&body.member) {
        return (StatusCode::BAD_REQUEST, e.to_string()).into_response();
    }

    // MongoDB stored a U+0000, Postgres text cannot (db::storable).
    if !storable_value(&body.member) {
        return (StatusCode::BAD_REQUEST, NUL_CHARACTER).into_response();
    }

    let first_time = match state.db.update_member_data(user_id, body.member).await {
        Ok(first_time) => first_time,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let login_email = match state.db.login_email_of(user_id).await {
        Ok(email) => email.flatten(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    if let Some(to) = login_email {
        let client = state.auth.client_key(peer.ip(), &headers);
        if state.auth.limits().take_member_mail(client, user_id) {
            let subject = if first_time {
                "Dein Mitgliedsantrag bei Queer Augsburg wurde eingereicht!"
            } else {
                "Deine Mitgliedsdaten bei Queer Augsburg wurden aktualisiert!"
            };
            let mail = Mail {
                to,
                subject: subject.to_string(),
                text: subject.to_string(),
                html: subject.to_string(),
            };
            send_in_background(&*state.member_mailer, mail, "member data");
        }
    }

    (StatusCode::OK, "Ok").into_response()
}

pub const NUL_CHARACTER: &str = "Text fields cannot contain the character U+0000";

pub fn validate_submitted_member(sm: &SubmittedMember) -> anyhow::Result<()> {
    use anyhow::bail;

    // accept all policies
    if !(sm.above_18 && sm.approved_charter && sm.approved_privacy) {
        bail!("You must be above 18 and approve the charter and privacy policy to become a member")
    }

    // provide either name or institution
    if sm.natural_person {
        if sm.name.is_none() {
            bail!("You must provide a name")
        }
    } else if sm.institution.is_none() {
        bail!("You must provide an institution")
    }

    Ok(())
}
