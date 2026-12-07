//! The server's routes, built in one place so the tests drive the same router as `main`.

use axum::http::request::Parts;
use axum::{
    extract::DefaultBodyLimit,
    http::{header, HeaderValue, Method, StatusCode},
    middleware,
    response::{Html, IntoResponse},
    routing::{get, post, MethodRouter},
    Json, Router,
};
use std::sync::Arc;
use tower_http::cors::{AllowCredentials, AllowOrigin, Any, CorsLayer};
use utoipa::OpenApi;
use utoipa_scalar::{Scalar, Servable};

use crate::auth::error::AuthError;
use crate::auth::http::{rate_limit, Limited};
use crate::auth::origin_guard::origin_guard;
use crate::auth::rate_limit::Limit;
use crate::auth::AuthContext;
use crate::meeting_validation::MAX_BATCH_BODY_BYTES;
use crate::methods::admin_create_member::admin_create_member;
use crate::methods::auth_dev::dev_login;
use crate::methods::auth_legacy::{
    create_own_user, get_assertion_validity_seconds, get_session_cookie,
};
use crate::methods::auth_magic_link::{
    magic_link_inspect, magic_link_request, magic_link_verify, passkey_second_factor_start,
};
use crate::methods::auth_passkeys::{
    passkey_delete, passkey_register_finish, passkey_register_start, passkey_rename, passkeys,
};
use crate::methods::auth_session::{logout, logout_all, session, session_revoke, sessions};
use crate::methods::auth_totp::{totp, totp_delete, totp_register_finish, totp_register_start};
use crate::methods::confirm_send_email::confirm_send_email;
use crate::methods::create_meetings::create_meetings;
use crate::methods::document_groups::{
    create_document_group, delete_document_group, order_document_groups, order_group_documents,
    rename_document_group,
};
use crate::methods::document_sync::document_sync;
use crate::methods::documents::{
    create_document, delete_document, get_document, get_document_versions, get_documents,
    search_documents, set_document_groups,
};
use crate::methods::get_meeting_link::get_meeting_link;
use crate::methods::get_meetings::get_meetings;
use crate::methods::get_own_user::get_own_user;
use crate::methods::get_users::get_users;
use crate::methods::ical::ical_feed;
use crate::methods::meetings_overview::meetings_overview;
use crate::methods::places::{create_place, get_places};
use crate::methods::send_email_preview::send_email_preview;
use crate::methods::update_meeting::update_meeting;
use crate::methods::update_member_status::update_member_status;
use crate::methods::update_own_member_data::update_own_member_data;
use crate::state::AppState;
use crate::types::AuthErrorCode;

#[derive(OpenApi)]
#[openapi(
    paths(
        crate::methods::get_meetings::get_meetings,
        crate::methods::get_meeting_link::get_meeting_link,
        crate::methods::places::get_places,
        crate::methods::places::create_place,
        crate::methods::ical::ical_feed,
        crate::methods::meetings_overview::meetings_overview,
        crate::methods::get_users::get_users,
        crate::methods::update_meeting::update_meeting,
        crate::methods::create_meetings::create_meetings,
        crate::methods::get_own_user::get_own_user,
        crate::methods::admin_create_member::admin_create_member,
        crate::methods::update_member_status::update_member_status,
        crate::methods::update_own_member_data::update_own_member_data,
        crate::methods::send_email_preview::send_email_preview,
        crate::methods::confirm_send_email::confirm_send_email,
        crate::methods::documents::get_documents,
        crate::methods::documents::get_document,
        crate::methods::documents::search_documents,
        crate::methods::documents::get_document_versions,
        crate::methods::documents::create_document,
        crate::methods::documents::set_document_groups,
        crate::methods::documents::delete_document,
        crate::methods::document_groups::create_document_group,
        crate::methods::document_groups::rename_document_group,
        crate::methods::document_groups::delete_document_group,
        crate::methods::document_groups::order_document_groups,
        crate::methods::document_groups::order_group_documents,
        crate::methods::auth_magic_link::magic_link_request,
        crate::methods::auth_magic_link::magic_link_inspect,
        crate::methods::auth_magic_link::magic_link_verify,
        crate::methods::auth_magic_link::passkey_second_factor_start,
        crate::methods::auth_passkeys::passkeys,
        crate::methods::auth_passkeys::passkey_register_start,
        crate::methods::auth_passkeys::passkey_register_finish,
        crate::methods::auth_passkeys::passkey_rename,
        crate::methods::auth_passkeys::passkey_delete,
        crate::methods::auth_totp::totp,
        crate::methods::auth_totp::totp_register_start,
        crate::methods::auth_totp::totp_register_finish,
        crate::methods::auth_totp::totp_delete,
        crate::methods::auth_session::session,
        crate::methods::auth_session::logout,
        crate::methods::auth_session::logout_all,
        crate::methods::auth_session::sessions,
        crate::methods::auth_session::session_revoke,
        crate::methods::auth_dev::dev_login,
        crate::methods::auth_legacy::get_assertion_validity_seconds,
        crate::methods::auth_legacy::get_session_cookie,
        crate::methods::auth_legacy::create_own_user,
    ),
    components(schemas(
        crate::types::MeetingsOverview,
        crate::types::MeetingSummary,
        crate::types::Meeting,
        crate::types::MeetingLocation,
        crate::types::OnlineMeeting,
        crate::types::Place,
        crate::types::CreatePlaceRequestBody,
        crate::types::CreatePlaceResponseBody,
        crate::types::GetPlacesResponseBody,
        crate::types::MeetingLinkResponseBody,
        crate::types::MeetingTags,
        crate::types::MeetingStatus,
        crate::types::CommonMeetingTag,
        crate::types::QueerMeetingTag,
        crate::types::ChangedMeeting,
        crate::types::User,
        crate::types::UserCapabilities,
        crate::types::InternalMember,
        crate::types::SubmittedMember,
        crate::types::MembershipStatus,
        crate::types::MemberType,
        crate::types::Name,
        crate::types::Address,
        crate::types::UpdateMeetingRequestBody,
        crate::types::NewMeeting,
        crate::types::CreateMeetingsRequestBody,
        crate::types::CreateMeetingsErrorBody,
        crate::types::CreateMeetingsErrorCode,
        crate::types::CreateMeetingsResponseBody,
        crate::types::GetMeetingsResponseBody,
        crate::types::GetUsersResponseBody,
        crate::types::MeetingTypeQuery,
        crate::types::SetOwnMemberDataRequestBody,
        crate::types::UpdateMemberStatusRequestBody,
        crate::types::EmailAttachment,
        crate::types::SendEmailPreviewRequestBody,
        crate::types::SendEmailPreviewResponseBody,
        crate::types::ConfirmSendEmailRequestBody,
        crate::types::ConfirmSendEmailResponseBody,
        crate::types::WikiDocument,
        crate::types::WikiDocumentSummary,
        crate::types::WikiDocumentGroup,
        crate::types::WikiDocumentHit,
        crate::types::WikiDocumentVersion,
        crate::types::GetDocumentVersionsResponseBody,
        crate::types::GetDocumentsResponseBody,
        crate::types::SearchDocumentsResponseBody,
        crate::types::CreateDocumentRequestBody,
        crate::types::SetDocumentGroupsRequestBody,
        crate::types::DeleteDocumentRequestBody,
        crate::types::CreateDocumentGroupRequestBody,
        crate::types::RenameDocumentGroupRequestBody,
        crate::types::DeleteDocumentGroupRequestBody,
        crate::types::OrderDocumentGroupsRequestBody,
        crate::types::OrderGroupDocumentsRequestBody,
        crate::types::AuthErrorCode,
        crate::types::AuthErrorBody,
        crate::types::MagicLinkRequestBody,
        crate::types::MagicLinkTokenBody,
        crate::types::MagicLinkInspectResponseBody,
        crate::types::MagicLinkVerifyRequestBody,
        crate::types::SecondFactorBody,
        crate::types::PasskeyAnswerBody,
        crate::types::MagicLinkVerifyResponseBody,
        crate::types::PasskeySecondFactorStartResponseBody,
        crate::types::PasskeyRegisterStartResponseBody,
        crate::types::PasskeyRequestOptions,
        crate::types::PasskeyCreationOptions,
        crate::types::PasskeyDescriptor,
        crate::types::PasskeyTransport,
        crate::types::PasskeyCredentialType,
        crate::types::PasskeyUserVerification,
        crate::types::PasskeyRelyingParty,
        crate::types::PasskeyUser,
        crate::types::PasskeyAlgorithm,
        crate::types::PasskeyAuthenticatorSelection,
        crate::types::PasskeyResidentKey,
        crate::types::PasskeyAttestation,
        crate::types::PasskeyRegistrationExtensions,
        crate::types::PasskeyCredentialProtection,
        crate::types::PasskeyRegisterFinishRequestBody,
        crate::types::SessionMethod,
        crate::types::SecondFactorKind,
        crate::types::SessionResponseBody,
        crate::types::DeviceKind,
        crate::types::SessionDevice,
        crate::types::SessionInfo,
        crate::types::SessionsResponseBody,
        crate::types::SessionRevokeRequestBody,
        crate::types::PasskeyInfo,
        crate::types::PasskeysResponseBody,
        crate::types::PasskeyResponseBody,
        crate::types::PasskeyRenameRequestBody,
        crate::types::PasskeyDeleteRequestBody,
        crate::types::TotpResponseBody,
        crate::types::TotpRegisterStartResponseBody,
        crate::types::TotpRegisterFinishRequestBody,
        crate::types::DevLoginRequestBody,
        crate::types::AdminCreateMemberLoginEmail,
        crate::types::AdminCreateMemberResponseBody,
    )),
    tags(
        (name = "meetings", description = "Meeting management endpoints"),
        (name = "places", description = "Places meetings take place at"),
        (name = "users", description = "User management endpoints"),
        (name = "members", description = "Member management endpoints"),
        (name = "email", description = "Email sending endpoints"),
        (name = "documents", description = "Internal documents for members"),
        (name = "auth", description = "Login by mailed link and second factor, sessions, passkeys, Authenticator-App"),
    )
)]
pub struct ApiDoc;

/// Every route of the server. The rate limits and the handlers that rate-limit read the
/// client's address from `ConnectInfo<SocketAddr>`, so the router is served with
/// `into_make_service_with_connect_info` (tests add `ConnectInfo`).
///
/// Which origins may make credentialed requests is `AuthContext::origins`, for CORS here and
/// for the origin guard and the editor's WebSocket alike. `/docs` (the API reference, which
/// loads its script from a CDN on the API's own origin, where the session cookie lives) is
/// routed only on a development server (`dev.enabled`), as is the dev login. The Interossea
/// login's leftover routes are routed only with `auth.interosseaLegacyRoutes`.
pub fn build(state: AppState) -> Router {
    let auth = state.auth.clone();
    let mut allowed_headers = vec![
        header::CONTENT_TYPE,
        header::HeaderName::from_static("request"),
    ];
    if auth.legacy_routes() {
        // Sent by web bundles from before the own login.
        allowed_headers.push(header::HeaderName::from_static("interosseauserassertion"));
    }
    // Both answers name only an allowed origin: another origin gets neither
    // `Access-Control-Allow-Origin` nor `Access-Control-Allow-Credentials`.
    let allowed = |auth: Arc<AuthContext>| {
        move |origin: &HeaderValue, _: &Parts| {
            origin
                .to_str()
                .is_ok_and(|origin| auth.origin_allowed(origin))
        }
    };
    let cors = CorsLayer::new()
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers(allowed_headers)
        .allow_credentials(AllowCredentials::predicate(allowed(auth.clone())))
        // Not CORS-safelisted: without it, the website (another origin than the API) reads
        // no `Retry-After` of a 429 and cannot count down. With credentials the list must be
        // explicit.
        .expose_headers([header::RETRY_AFTER])
        .allow_origin(AllowOrigin::predicate(allowed(auth.clone())));

    let limited = |route: MethodRouter<AppState>, limit: Limit| {
        route.route_layer(middleware::from_fn_with_state(
            Limited {
                auth: auth.clone(),
                limit,
            },
            rate_limit,
        ))
    };
    let mut auth_routes = Router::new()
        .route(
            "/magic_link_request/",
            limited(post(magic_link_request), Limit::LinkRequest),
        )
        .route(
            "/magic_link_inspect/",
            limited(post(magic_link_inspect), Limit::LinkUse),
        )
        .route(
            "/magic_link_verify/",
            limited(post(magic_link_verify), Limit::LinkUse),
        )
        .route(
            "/passkey_second_factor_start/",
            limited(post(passkey_second_factor_start), Limit::LinkUse),
        )
        .route("/session/", get(session))
        .route("/logout/", post(logout))
        .route("/logout_all/", post(logout_all))
        .route("/sessions/", get(sessions))
        .route("/session_revoke/", post(session_revoke))
        .route("/passkeys/", get(passkeys))
        .route(
            "/passkey_register_start/",
            limited(post(passkey_register_start), Limit::PasskeyStep),
        )
        .route(
            "/passkey_register_finish/",
            limited(post(passkey_register_finish), Limit::PasskeyStep),
        )
        .route(
            "/passkey_rename/",
            limited(post(passkey_rename), Limit::PasskeyStep),
        )
        .route(
            "/passkey_delete/",
            limited(post(passkey_delete), Limit::PasskeyStep),
        )
        .route("/totp/", get(totp))
        .route(
            "/totp_register_start/",
            limited(post(totp_register_start), Limit::PasskeyStep),
        )
        .route(
            "/totp_register_finish/",
            limited(post(totp_register_finish), Limit::PasskeyStep),
        )
        .route(
            "/totp_delete/",
            limited(post(totp_delete), Limit::PasskeyStep),
        );
    if auth.dev_enabled() {
        auth_routes = auth_routes.route("/dev_login/", post(dev_login));
    }
    // A path or method no route of the login has is answered like any other refusal of the
    // login: `{"code", "message"}`.
    let auth_routes = auth_routes
        .fallback(not_an_auth_route)
        .method_not_allowed_fallback(not_an_auth_route);

    let mut api_routes = Router::new()
        .route("/get_meetings/", get(get_meetings))
        .route("/ical_feed/", get(ical_feed))
        .route("/get_users/", get(get_users))
        .route("/update_meeting/", post(update_meeting))
        .route("/meeting_link/", get(get_meeting_link))
        .route("/places/", get(get_places))
        .route("/create_place/", post(create_place))
        .route(
            "/create_meetings/",
            post(create_meetings).layer(DefaultBodyLimit::max(MAX_BATCH_BODY_BYTES)),
        )
        .route("/get_own_user/", get(get_own_user))
        .route("/admin_create_member/", post(admin_create_member))
        .route("/update_member_status/", post(update_member_status))
        .route("/update_own_member_data/", post(update_own_member_data))
        .route("/send_email_preview/", post(send_email_preview))
        .route("/confirm_send_email/", post(confirm_send_email))
        .route("/documents/", get(get_documents))
        .route("/document/", get(get_document))
        .route("/search_documents/", get(search_documents))
        .route("/document_versions/", get(get_document_versions))
        .route("/document_sync/{document_id}", get(document_sync))
        .route("/create_document/", post(create_document))
        .route("/set_document_groups/", post(set_document_groups))
        .route("/delete_document/", post(delete_document))
        .route("/create_document_group/", post(create_document_group))
        .route("/rename_document_group/", post(rename_document_group))
        .route("/delete_document_group/", post(delete_document_group))
        .route("/order_document_groups/", post(order_document_groups))
        .route("/order_group_documents/", post(order_group_documents));
    if auth.legacy_routes() {
        api_routes = api_routes
            .route(
                "/get_assertion_validity_seconds/",
                get(get_assertion_validity_seconds),
            )
            .route("/get_session_cookie/", post(get_session_cookie))
            .route("/create_own_user/", post(create_own_user));
    }
    let api_routes = api_routes
        .nest("/auth", auth_routes)
        .fallback(handle_not_found)
        .layer(middleware::from_fn_with_state(auth.clone(), origin_guard));

    // Public data without credentials: any website or browser-based tool may read it.
    // Merged after `.layer(cors)`, which only wraps the routes added before it.
    let public_routes = Router::new()
        .route("/api/meetings_overview/", get(meetings_overview))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods([Method::GET]),
        );

    let mut router = Router::new()
        .nest("/api", api_routes)
        .route("/openapi.json", get(serve_openapi));
    if auth.dev_enabled() {
        router = router.route("/docs", get(serve_scalar));
    }
    router.layer(cors).merge(public_routes).with_state(state)
}

async fn not_an_auth_route() -> AuthError {
    AuthErrorCode::InvalidRequest.into()
}

async fn handle_not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, "Not found")
}

async fn serve_scalar() -> Html<String> {
    Html(Scalar::with_url("/openapi.json", ApiDoc::openapi()).to_html())
}

async fn serve_openapi() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overview_is_documented() {
        let api = ApiDoc::openapi();
        assert!(api.paths.paths.contains_key("/api/meetings_overview/"));
        let schemas = api.components.unwrap().schemas;
        assert!(schemas.contains_key("MeetingsOverview") && schemas.contains_key("MeetingSummary"));
    }

    #[test]
    fn the_auth_routes_are_documented() {
        let api = ApiDoc::openapi();
        for path in [
            "/api/auth/magic_link_request/",
            "/api/auth/magic_link_inspect/",
            "/api/auth/magic_link_verify/",
            "/api/auth/passkey_second_factor_start/",
            "/api/auth/session/",
            "/api/auth/logout/",
            "/api/auth/logout_all/",
            "/api/auth/sessions/",
            "/api/auth/session_revoke/",
            "/api/auth/passkeys/",
            "/api/auth/passkey_register_start/",
            "/api/auth/passkey_register_finish/",
            "/api/auth/passkey_rename/",
            "/api/auth/passkey_delete/",
            "/api/auth/totp/",
            "/api/auth/totp_register_start/",
            "/api/auth/totp_register_finish/",
            "/api/auth/totp_delete/",
            "/api/auth/dev_login/",
            "/api/get_assertion_validity_seconds/",
            "/api/get_session_cookie/",
            "/api/create_own_user/",
        ] {
            assert!(api.paths.paths.contains_key(path), "{path}");
        }
        let schemas = api.components.unwrap().schemas;
        for schema in [
            "AuthErrorBody",
            "AuthErrorCode",
            "SessionResponseBody",
            "SessionsResponseBody",
            "SessionInfo",
            "SessionDevice",
            "DeviceKind",
            "SessionRevokeRequestBody",
            "SecondFactorKind",
            "MagicLinkInspectResponseBody",
            "MagicLinkVerifyRequestBody",
            "SecondFactorBody",
            "PasskeyAnswerBody",
            "PasskeySecondFactorStartResponseBody",
            "PasskeyTransport",
            "PasskeyRegisterStartResponseBody",
            "PasskeyRequestOptions",
            "PasskeyCreationOptions",
            "PasskeyInfo",
            "TotpResponseBody",
            "TotpRegisterStartResponseBody",
            "TotpRegisterFinishRequestBody",
        ] {
            assert!(schemas.contains_key(schema), "{schema}");
        }
    }

    /// The routes under `/api/auth/` that the API documents, all of them: a route the login
    /// gains or loses changes this list, on purpose.
    #[test]
    fn the_documented_auth_routes_are_exactly_these() {
        let api = ApiDoc::openapi();
        let mut routes: Vec<&str> = api
            .paths
            .paths
            .keys()
            .map(String::as_str)
            .filter(|path| path.starts_with("/api/auth/"))
            .collect();
        routes.sort_unstable();
        assert_eq!(
            routes,
            [
                "/api/auth/dev_login/",
                "/api/auth/logout/",
                "/api/auth/logout_all/",
                "/api/auth/magic_link_inspect/",
                "/api/auth/magic_link_request/",
                "/api/auth/magic_link_verify/",
                "/api/auth/passkey_delete/",
                "/api/auth/passkey_register_finish/",
                "/api/auth/passkey_register_start/",
                "/api/auth/passkey_rename/",
                "/api/auth/passkey_second_factor_start/",
                "/api/auth/passkeys/",
                "/api/auth/session/",
                "/api/auth/session_revoke/",
                "/api/auth/sessions/",
                "/api/auth/totp/",
                "/api/auth/totp_delete/",
                "/api/auth/totp_register_finish/",
                "/api/auth/totp_register_start/",
            ]
        );
    }

    /// The dev login is documented as what a server without `dev.enabled` answers too: the
    /// login's fallback, 400 `invalid_request`, never 404.
    #[test]
    fn the_dev_login_is_documented_with_the_answer_of_a_server_without_it() {
        let api = ApiDoc::openapi();
        let operation = api.paths.paths["/api/auth/dev_login/"]
            .post
            .as_ref()
            .unwrap();
        let statuses: Vec<&str> = operation
            .responses
            .responses
            .keys()
            .map(String::as_str)
            .collect();
        assert!(statuses.contains(&"400"), "{statuses:?}");
        assert!(!statuses.contains(&"404"), "{statuses:?}");
        let utoipa::openapi::RefOr::T(bad_request) = &operation.responses.responses["400"] else {
            panic!("the 400 is described inline");
        };
        assert!(
            bad_request.description.contains("without dev.enabled"),
            "{}",
            bad_request.description
        );
    }

    #[test]
    fn the_documents_are_documented() {
        let api = ApiDoc::openapi();
        for path in [
            "/api/documents/",
            "/api/document/",
            "/api/search_documents/",
            "/api/document_versions/",
            "/api/create_document/",
            "/api/set_document_groups/",
            "/api/delete_document/",
            "/api/create_document_group/",
            "/api/rename_document_group/",
            "/api/delete_document_group/",
            "/api/order_document_groups/",
            "/api/order_group_documents/",
        ] {
            assert!(api.paths.paths.contains_key(path), "{path}");
        }
        assert!(api.components.unwrap().schemas.contains_key("WikiDocument"));
    }
}
