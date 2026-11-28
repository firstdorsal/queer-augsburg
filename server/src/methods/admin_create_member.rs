use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};

use serde_valid::Validate;

use crate::{
    auth::{email::parse_login_email, now_ms},
    db::storable_value,
    extractors::AuthExtractor,
    methods::update_own_member_data::NUL_CHARACTER,
    require_capability,
    state::AppState,
    types::{AdminCreateMemberResponseBody, SubmittedMember, UserCapabilities},
};

/// Creates a member with its account, in one transaction. The contact address becomes the
/// login email, unverified, unless another account has it or it cannot receive our mail; the
/// answer says which.
#[utoipa::path(
    post,
    path = "/api/admin_create_member/",
    request_body = SubmittedMember,
    responses(
        (status = 201, description = "Member created", body = AdminCreateMemberResponseBody),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 400, description = "Bad request"),
        (status = 500, description = "Database error; nothing was created")
    ),
    tag = "members"
)]
pub async fn admin_create_member(
    State(state): State<AppState>,
    AuthExtractor(auth): AuthExtractor,
    Json(submitted_member): Json<SubmittedMember>,
) -> Response {
    require_capability!(state, auth, UserCapabilities::CreateMember);

    if let Err(e) = submitted_member.validate() {
        return (StatusCode::BAD_REQUEST, format!("Validation error: {}", e)).into_response();
    }
    // MongoDB stored a U+0000, Postgres text cannot (db::storable).
    if !storable_value(&submitted_member) {
        return (
            StatusCode::BAD_REQUEST,
            format!("Validation error: {NUL_CHARACTER}"),
        )
            .into_response();
    }

    let login_email = parse_login_email(&submitted_member.email);
    match state
        .db
        .create_member(submitted_member, login_email.as_deref(), now_ms())
        .await
    {
        Ok((user_id, login_email)) => (
            StatusCode::CREATED,
            Json(AdminCreateMemberResponseBody {
                user_id,
                login_email,
            }),
        )
            .into_response(),
        Err(e) => {
            eprintln!("admin_create_member failed: {e:#}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Datenbankfehler").into_response()
        }
    }
}
