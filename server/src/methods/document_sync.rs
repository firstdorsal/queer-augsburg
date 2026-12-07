//! The WebSocket of the live editor: the y-websocket protocol, see `web/README.md`.

use axum::{
    extract::{
        ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade},
        Path, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use std::time::Duration;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::time::{interval, timeout, Instant};

use crate::{
    auth::{now_ms, store::EditorSession, Revocation, SessionRef, SessionUser},
    document_rooms::{
        Connection, JoinError, Outbound, CLOSE_BUSY, CLOSE_DELETED, CLOSE_NO_PERMISSION,
        CLOSE_RESTART, CLOSE_ROOM_FAILED, CLOSE_SESSION, MAX_SOCKET_MESSAGE_BYTES,
        MAX_SOCKET_WRITE_BUFFER_BYTES,
    },
    extractors::AuthExtractor,
    state::AppState,
    types::{User, UserCapabilities},
};

const PING_INTERVAL: Duration = Duration::from_secs(25);
const PEER_TIMEOUT: Duration = Duration::from_secs(70);
/// A stuck peer or database must not stop the rest of the loop.
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// Session checks in a row that get no answer from the database (an error or no answer within
/// [`STEP_TIMEOUT`]) before the socket is closed: a session that cannot be confirmed for this
/// long is not kept open. The editor then checks its session and reconnects once the server
/// answers again.
pub const MAX_UNANSWERED_SESSION_CHECKS: u32 = 3;

/// How the others see this person in the editor. From the record, never from the client.
pub fn display_name(user: &User) -> String {
    let member = user.member.as_ref();
    member
        .and_then(|member| member.name.as_ref())
        .map(|name| name.first_name.clone())
        .or_else(|| member.and_then(|member| member.institution.clone()))
        .unwrap_or_else(|| "Mitglied".to_string())
}

/// Refusals a browser can only see as a failed connection stay HTTP; everything the editor
/// must explain is a close frame after the upgrade.
pub async fn document_sync(
    State(state): State<AppState>,
    Path(document_id): Path<String>,
    headers: HeaderMap,
    AuthExtractor(auth): AuthExtractor,
    upgrade: WebSocketUpgrade,
) -> Response {
    if state.document_rooms.is_shutting_down() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // The cookie is SameSite=Lax, but sibling hosts of the website are the same site and CORS
    // does not cover WebSockets, so without this check a page on such a host could open a
    // socket with a member's session. The origins are the ones of the origin guard and CORS.
    let origin_allowed = headers
        .get(header::ORIGIN)
        .and_then(|origin| origin.to_str().ok())
        .is_some_and(|origin| state.auth.origin_allowed(origin));
    if !origin_allowed {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(SessionUser { user_id, session }) = auth.into_user() else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    // Before the upgrade, so a logout between the two cannot be missed.
    let revocations = state.auth.subscribe_revocations();
    let tasks = state.document_rooms.tasks().clone();
    upgrade
        .max_message_size(MAX_SOCKET_MESSAGE_BYTES)
        .max_frame_size(MAX_SOCKET_MESSAGE_BYTES)
        .max_write_buffer_size(MAX_SOCKET_WRITE_BUFFER_BYTES)
        .on_upgrade(move |socket| {
            let editor = Editor {
                user_id,
                session,
                revocations,
            };
            tasks.track_future(serve(socket, state, document_id, editor))
        })
}

/// Who holds the socket, and the channel that tells it of logouts.
struct Editor {
    user_id: String,
    session: SessionRef,
    revocations: broadcast::Receiver<Revocation>,
}

const SESSION_ENDED: &str = "Die Sitzung ist abgelaufen.";
const NO_PERMISSION: &str = "Keine Berechtigung zum Bearbeiten.";

async fn close(socket: &mut WebSocket, code: u16, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: Utf8Bytes::from(reason),
    };
    let _ = timeout(STEP_TIMEOUT, socket.send(Message::Close(Some(frame)))).await;
}

async fn send(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        timeout(STEP_TIMEOUT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

/// What a session check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCheck {
    Live,
    /// Close with this code and reason.
    Ended(u16, &'static str),
    /// The database gave no answer (an error, or none within [`STEP_TIMEOUT`]).
    Unanswered,
}

/// The session is still live (it slides, so an open editor keeps it) and its user may still
/// edit: one query.
pub async fn may_stay(state: &AppState, session: SessionRef, user_id: &str) -> SessionCheck {
    match timeout(
        STEP_TIMEOUT,
        state.db.editor_session(session, user_id, now_ms()),
    )
    .await
    {
        Ok(Ok(EditorSession::Live)) => SessionCheck::Live,
        Ok(Ok(EditorSession::Gone)) => SessionCheck::Ended(CLOSE_SESSION, SESSION_ENDED),
        Ok(Ok(EditorSession::NoPermission)) => {
            SessionCheck::Ended(CLOSE_NO_PERMISSION, NO_PERMISSION)
        }
        Ok(Err(e)) => {
            eprintln!("document_sync: session {} check failed: {e:#}", session.id);
            SessionCheck::Unanswered
        }
        Err(_) => {
            eprintln!("document_sync: session {} check got no answer", session.id);
            SessionCheck::Unanswered
        }
    }
}

const SESSION_UNCONFIRMED: &str = "Die Sitzung konnte nicht geprüft werden.";

/// The session checks of one socket: an unanswered check is no reason to throw an editor out
/// at once (the next one decides), but [`MAX_UNANSWERED_SESSION_CHECKS`] in a row are.
#[derive(Debug, Default)]
struct SessionChecks {
    unanswered_in_a_row: u32,
}

impl SessionChecks {
    /// `Some((code, reason))` when the socket must close after `check`.
    fn after(&mut self, check: SessionCheck) -> Option<(u16, &'static str)> {
        match check {
            SessionCheck::Live => {
                self.unanswered_in_a_row = 0;
                None
            }
            SessionCheck::Ended(code, reason) => Some((code, reason)),
            SessionCheck::Unanswered => {
                self.unanswered_in_a_row += 1;
                (self.unanswered_in_a_row >= MAX_UNANSWERED_SESSION_CHECKS)
                    .then_some((CLOSE_SESSION, SESSION_UNCONFIRMED))
            }
        }
    }
}

/// What a message of the revocation channel means for a socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pushed {
    /// A logout of this socket's session or user.
    EndsThis,
    /// Somebody else's.
    Other,
    /// Some were missed: the database knows.
    Missed,
    /// The channel is gone, which happens only when the server's state is: the socket ends.
    ChannelGone,
}

fn pushed(received: Result<Revocation, RecvError>, editor: &Editor) -> Pushed {
    match received {
        Ok(revocation) if ends(&revocation, editor) => Pushed::EndsThis,
        Ok(_) => Pushed::Other,
        Err(RecvError::Lagged(_)) => Pushed::Missed,
        Err(RecvError::Closed) => Pushed::ChannelGone,
    }
}

/// Whether a pushed logout ends this socket.
fn ends(revocation: &Revocation, editor: &Editor) -> bool {
    match revocation {
        Revocation::Session(id) => *id == editor.session.id,
        Revocation::User(user_id) => *user_id == editor.user_id,
    }
}

async fn serve(mut socket: WebSocket, state: AppState, document_id: String, editor: Editor) {
    let user_id = editor.user_id.clone();
    let user = match state.db.get_user(&user_id).await {
        Ok(Some(user)) if user.has_capability(&UserCapabilities::UpdateDocuments) => user,
        Ok(_) => {
            return close(&mut socket, CLOSE_NO_PERMISSION, NO_PERMISSION).await;
        }
        Err(e) => {
            eprintln!("document_sync: user {user_id} lookup failed: {e:#}");
            return close(&mut socket, CLOSE_ROOM_FAILED, "Datenbankfehler").await;
        }
    };
    // Before a room is opened for it: unknown ids must not use up the rooms.
    match state.db.get_document(&document_id).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            let reason = "Dieses Dokument gibt es nicht mehr.";
            return close(&mut socket, CLOSE_DELETED, reason).await;
        }
        Err(e) => {
            eprintln!("document_sync: document {document_id} lookup failed: {e:#}");
            return close(&mut socket, CLOSE_ROOM_FAILED, "Datenbankfehler").await;
        }
    }
    let joined = state
        .document_rooms
        .join(&document_id, &user_id, &display_name(&user));
    let connection = match joined {
        Ok(connection) => connection,
        Err(JoinError::ShuttingDown) => return close(&mut socket, CLOSE_RESTART, "Neustart").await,
        Err(e) => return close(&mut socket, CLOSE_BUSY, &e.to_string()).await,
    };
    relay(socket, connection, &state, editor).await;
}

/// Passes frames between the socket and the room until one of them ends, or the session does.
async fn relay(
    mut socket: WebSocket,
    mut connection: Connection,
    state: &AppState,
    mut editor: Editor,
) {
    let token = state.document_rooms.shutdown_token();
    let mut ping = interval(PING_INTERVAL);
    // `auth::EDITOR_CHECK_INTERVAL`: the one deliberate poll.
    let mut permission_check = interval(state.auth.editor_check_interval());
    permission_check.reset();
    let mut checks = SessionChecks::default();
    let mut last_seen = Instant::now();
    loop {
        tokio::select! {
            outbound = connection.next() => match outbound {
                Outbound::Frame(frame) => {
                    if !send(&mut socket, Message::Binary(frame)).await {
                        return;
                    }
                }
                Outbound::Close(code, reason) => return close(&mut socket, code, &reason).await,
                // Clients reconnect and refill a fresh room.
                Outbound::Gone if token.is_cancelled() => {
                    return close(&mut socket, CLOSE_RESTART, "Neustart").await
                }
                Outbound::Gone => {
                    return close(&mut socket, CLOSE_ROOM_FAILED, "Der Raum ist ausgefallen.").await
                }
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Binary(data))) => {
                    last_seen = Instant::now();
                    if !connection.send_frame(data).await {
                        return close(&mut socket, CLOSE_ROOM_FAILED, "Der Raum ist ausgefallen.").await;
                    }
                }
                Some(Ok(Message::Close(_))) => {
                    // Reading on completes the closing handshake, else browsers report 1006.
                    while let Some(Ok(_)) = socket.recv().await {}
                    return;
                }
                Some(Ok(_)) => last_seen = Instant::now(),
                Some(Err(_)) | None => return,
            },
            _ = ping.tick() => {
                if last_seen.elapsed() > PEER_TIMEOUT
                    || !send(&mut socket, Message::Ping(Default::default())).await
                {
                    return;
                }
            }
            _ = permission_check.tick() => {
                let check = may_stay(state, editor.session, &editor.user_id).await;
                if let Some((code, reason)) = checks.after(check) {
                    return close(&mut socket, code, reason).await;
                }
            }
            received = editor.revocations.recv() => match pushed(received, &editor) {
                Pushed::EndsThis => {
                    return close(&mut socket, CLOSE_SESSION, SESSION_ENDED).await;
                }
                Pushed::Other => {}
                Pushed::Missed => {
                    let check = may_stay(state, editor.session, &editor.user_id).await;
                    if let Some((code, reason)) = checks.after(check) {
                        return close(&mut socket, code, reason).await;
                    }
                }
                Pushed::ChannelGone => {
                    return close(&mut socket, CLOSE_RESTART, "Neustart").await;
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_unanswered_checks_in_a_row_close_the_socket() {
        let mut checks = SessionChecks::default();
        assert_eq!(checks.after(SessionCheck::Unanswered), None);
        assert_eq!(checks.after(SessionCheck::Unanswered), None);
        // An answer in between starts the count again.
        assert_eq!(checks.after(SessionCheck::Live), None);
        assert_eq!(checks.after(SessionCheck::Unanswered), None);
        assert_eq!(checks.after(SessionCheck::Unanswered), None);
        assert_eq!(
            checks.after(SessionCheck::Unanswered),
            Some((CLOSE_SESSION, SESSION_UNCONFIRMED))
        );
        let mut checks = SessionChecks::default();
        assert_eq!(
            checks.after(SessionCheck::Ended(CLOSE_NO_PERMISSION, NO_PERMISSION)),
            Some((CLOSE_NO_PERMISSION, NO_PERMISSION))
        );
        assert_eq!(MAX_UNANSWERED_SESSION_CHECKS, 3);
    }

    /// Every message of the revocation channel has its meaning; a closed channel ends the
    /// socket instead of being subscribed to again.
    #[test]
    fn what_the_revocation_channel_says_to_a_socket() {
        let (_sender, revocations) = broadcast::channel(1);
        let editor = Editor {
            user_id: "a".to_string(),
            session: SessionRef {
                id: 7,
                created_at: 0,
                method: crate::types::SessionMethod::MagicLink,
                second_factor: None,
                expires_at: 1,
            },
            revocations,
        };
        assert_eq!(
            pushed(Ok(Revocation::Session(7)), &editor),
            Pushed::EndsThis
        );
        assert_eq!(pushed(Ok(Revocation::Session(8)), &editor), Pushed::Other);
        assert_eq!(pushed(Err(RecvError::Lagged(3)), &editor), Pushed::Missed);
        assert_eq!(pushed(Err(RecvError::Closed), &editor), Pushed::ChannelGone);
    }

    #[test]
    fn a_logout_ends_the_sockets_of_its_session_or_user_only() {
        let (sender, revocations) = broadcast::channel(1);
        drop(sender);
        let editor = Editor {
            user_id: "a".to_string(),
            session: SessionRef {
                id: 7,
                created_at: 0,
                method: crate::types::SessionMethod::MagicLink,
                second_factor: None,
                expires_at: 1,
            },
            revocations,
        };
        assert!(ends(&Revocation::Session(7), &editor));
        assert!(!ends(&Revocation::Session(8), &editor));
        assert!(ends(&Revocation::User("a".to_string()), &editor));
        assert!(!ends(&Revocation::User("b".to_string()), &editor));
    }

    #[test]
    fn the_name_comes_from_the_record() {
        let mut user: User = serde_json::from_value(serde_json::json!({
            "_id": "u", "capabilities": [],
            "member": {
                "type": "Active", "natural_person": true,
                "name": {"passport": "Alex Beispiel", "first_name": "Alex", "last_name": "Beispiel"},
                "institution": null, "pronouns": null,
                "address": {"street": "S", "number": "1", "addition": null, "zip": "86150",
                            "city": "Augsburg", "country": "DE"},
                "email": "a@b.de", "phone": null, "start_time_ms": 1, "end_time_ms": null,
                "status": "Approved", "user_notes": null, "admin_notes": null, "reference": null,
                "approved_charter": true, "approved_privacy": true, "above_18": true,
                "honorary": false
            }
        }))
        .unwrap();
        assert_eq!(display_name(&user), "Alex");
        user.member = None;
        assert_eq!(display_name(&user), "Mitglied");
    }
}
