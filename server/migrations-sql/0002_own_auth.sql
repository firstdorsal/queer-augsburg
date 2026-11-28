-- The own login: magic links and passkeys instead of Interossea.
-- Everything here is new: nullable columns and new tables, types and functions. The server
-- from before this migration therefore still runs on it, once its row in _sqlx_migrations is
-- parked (deployment/README.md "The own login", going back). This file must never change after
-- it ran in production: its checksum is in that row.
--
-- citext is not possible: qa_app may not create extensions (config/pg-init.sql).

-- login emails -----------------------------------------------------------------------------

-- The one spelling of a login email: without the spaces around it, lower case by the builtin
-- provider's Unicode case mapping (the same in the server, the import tool and the tests
-- whatever the database's default; under the columns' "C" collation lower() would fold ASCII
-- only), in Unicode normalization form NFC, so an "ö" typed as one code point and one typed as
-- "o" and a combining diaeresis are one address. Every statement that stores or looks up a
-- login email folds it with this function, and the CHECKs below accept only what it returns.
-- The result has the collation of the argument, as any function's has.
CREATE FUNCTION fold_login_email(email text) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
    RETURN normalize(lower(btrim(email) COLLATE pg_c_utf8), NFC);

-- users ------------------------------------------------------------------------------------

ALTER TABLE users
    -- The login identity. Not members.email, which is the contact address the member edits.
    -- Null for users nobody has given one yet (import-login-emails reports them).
    ADD COLUMN email text COLLATE "C",
    -- Null: the address came from the membership form (import rule 2, admin_create_member)
    -- or from the owner (change-login-email), and no link to it has been opened yet.
    ADD COLUMN email_verified_at bigint,
    -- Null for every user from before the own login.
    ADD COLUMN created_at bigint,
    ADD COLUMN last_login_at bigint,
    -- The WebAuthn user handle, given at the first passkey registration.
    ADD COLUMN webauthn_user_id uuid;
ALTER TABLE users
    ADD CONSTRAINT users_email_key UNIQUE (email),
    ADD CONSTRAINT users_email_normalized
        CHECK (email = fold_login_email(email) AND email <> ''),
    ADD CONSTRAINT users_email_verified_has_email
        CHECK (email_verified_at IS NULL OR email IS NOT NULL),
    ADD CONSTRAINT users_webauthn_user_id_key UNIQUE (webauthn_user_id);

-- Whether a link to the folded address `folded` must not log in: no account has it as login
-- email, but it is the contact address of a member whose account has none. Opening the link
-- would make a second, empty account for that member, and the board's later login email for
-- the member would clash with it; the board sets the member's login email instead.
CREATE INDEX members_folded_email ON members (fold_login_email(email));
CREATE FUNCTION login_needs_board(folded text) RETURNS boolean
    LANGUAGE sql STABLE STRICT PARALLEL SAFE
    BEGIN ATOMIC
        SELECT NOT EXISTS (SELECT FROM users WHERE email = folded COLLATE "C")
            AND EXISTS (
                SELECT FROM members m JOIN users u ON u._id = m.user_id
                WHERE u.email IS NULL AND fold_login_email(m.email) = folded
            );
    END;

-- passkeys ---------------------------------------------------------------------------------

CREATE TABLE webauthn_credentials (
    -- generate_id(16), the id the API uses.
    _id           text COLLATE "C" PRIMARY KEY,
    user_id       text COLLATE "C" NOT NULL REFERENCES users(_id) ON DELETE CASCADE,
    -- Unique per user, not over all users: with attestation "none" a logged-in client can
    -- register any credential id it likes, and a refused clash with another user's would tell
    -- real ids from the decoys of an email-first login. Every login looks a credential up
    -- under the user it expects. 16 to 1023 bytes, as the server registers them
    -- (`webauthn::CREDENTIAL_ID_LENGTHS`).
    credential_id bytea NOT NULL CHECK (octet_length(credential_id) BETWEEN 16 AND 1023),
    -- webauthn_rs::prelude::Passkey as serde JSON (public key, counter, backup flags).
    passkey       jsonb NOT NULL,
    name          text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64),
    created_at    bigint NOT NULL,
    last_used_at  bigint,
    UNIQUE (user_id, credential_id)
);
CREATE INDEX webauthn_credentials_user ON webauthn_credentials (user_id, created_at DESC);

-- sessions ---------------------------------------------------------------------------------

CREATE TYPE session_method AS ENUM ('MagicLink', 'Passkey', 'Dev');

-- One row per login. The cookie `__Host-qa_session` holds 32 random bytes; only their
-- SHA-256 is stored, so a copy of the database cannot be used to log in.
CREATE TABLE sessions (
    id                  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    token_hash          bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    user_id             text COLLATE "C" NOT NULL REFERENCES users(_id) ON DELETE CASCADE,
    method              session_method NOT NULL,
    -- The passkey of a passkey login. Deleting the passkey ends its sessions first (a lost
    -- device's session goes with its passkey); the reference then becomes null.
    credential_id       text COLLATE "C"
        REFERENCES webauthn_credentials(_id) ON DELETE SET NULL,
    created_at          bigint NOT NULL,
    last_seen_at        bigint NOT NULL,
    -- Sliding (30 days after the last request), never past the absolute expiry (90 days).
    idle_expires_at     bigint NOT NULL,
    absolute_expires_at bigint NOT NULL,
    revoked_at          bigint,
    CHECK (idle_expires_at <= absolute_expires_at),
    CHECK (credential_id IS NULL OR method = 'Passkey')
);
CREATE INDEX sessions_user_live ON sessions (user_id) WHERE revoked_at IS NULL;
CREATE INDEX sessions_credential ON sessions (credential_id) WHERE credential_id IS NOT NULL;
-- When a session ended: revoked, or idle (the idle expiry is never after the absolute one).
-- The hourly purge removes sessions by it.
CREATE INDEX sessions_ended ON sessions (LEAST(idle_expires_at, revoked_at));

-- Whether a session is live at `now`. The idle expiry is never past the absolute one (CHECK
-- above), so it alone decides.
-- Not STRICT, so the planner inlines it.
CREATE FUNCTION session_live(session sessions, now bigint) RETURNS boolean
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    RETURN session.revoked_at IS NULL AND session.idle_expires_at > now;

-- A request of the live session `session_id` at `now`: its idle expiry moves to `idle_ms`
-- after `now` (never past the absolute expiry) if it was last seen at or before
-- `touched_before`, so a session is written at most once per interval. That is asked of the
-- row the UPDATE locks: requests of one session that arrive together wait for the row one
-- after the other, and each then sees the move of the one before it and writes nothing.
-- Returns when the session ends after the move (without a move: as this request read it,
-- never later than it ends); null for a session that is not live.
CREATE FUNCTION slide_session(session_id bigint, now bigint, idle_ms bigint,
        touched_before bigint) RETURNS bigint
    LANGUAGE sql VOLATILE STRICT
    BEGIN ATOMIC
        WITH live AS (
            SELECT s.id, s.last_seen_at, s.idle_expires_at FROM sessions s
            WHERE s.id = slide_session.session_id AND session_live(s, slide_session.now)
        ),
        touched AS (
            UPDATE sessions s SET last_seen_at = slide_session.now,
                idle_expires_at = LEAST(slide_session.now + idle_ms, s.absolute_expires_at)
            FROM live WHERE s.id = live.id AND s.last_seen_at <= touched_before
            RETURNING s.idle_expires_at
        )
        SELECT COALESCE((SELECT touched.idle_expires_at FROM touched), live.idle_expires_at)
        FROM live;
    END;

-- magic links ------------------------------------------------------------------------------

-- One row per mailed link. Keyed by email, not user: a link to a new address creates the
-- account when it is opened.
CREATE TABLE magic_link_tokens (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    token_hash  bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    email       text COLLATE "C" NOT NULL
        CHECK (email = fold_login_email(email) AND email <> ''),
    redirect_to text NOT NULL,
    -- Who asked for it: HMAC-SHA256 of the requesting site (an IPv4 address, or an IPv6 /48:
    -- coarser than the per-client rate limits, which count an IPv6 client per /64, so that
    -- the 65,536 /64s of one site are one requester) under a key that lives only in the server
    -- process, so the table holds no address of anyone's connection, and after a restart
    -- nothing maps back to one. The cooldown and the hourly cap count per address and
    -- requester, so one client cannot use up another's allowance; a looser cap per address
    -- counts every requester. A link whose mail the server's mail budget held back is kept
    -- like a mailed one.
    requester   bytea NOT NULL CHECK (octet_length(requester) = 32),
    created_at  bigint NOT NULL,
    expires_at  bigint NOT NULL,
    consumed_at bigint
);
-- The cooldown and the hourly caps per address.
CREATE INDEX magic_link_tokens_email_created ON magic_link_tokens (email, created_at DESC);
CREATE INDEX magic_link_tokens_created ON magic_link_tokens (created_at);

-- account notices --------------------------------------------------------------------------

CREATE TYPE account_notice_kind AS ENUM ('PasskeyAdded', 'PasskeyRemoved', 'LoginEmailChanged');

-- What an account is told by mail about a change to it, written with the change itself: a
-- passkey added or removed (to the login email the account has when the mail goes out), the
-- login email changed by the owner (to the old address, `to_email`). At most one notice mail
-- per account and recipient every 10 minutes: what changed in between waits and goes out in
-- one mail, so a burst of changes is one mail and none is dropped. A row counts as mailed only
-- once its mail was sent: a send that failed, or a server that stopped while sending, leaves
-- it waiting, and it is sent again, less often the longer it waits; a change not mailed within
-- a day of it is given up and deleted. Kept a day after its mail, then purged.
CREATE TABLE account_notices (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id     text COLLATE "C" NOT NULL REFERENCES users(_id) ON DELETE CASCADE,
    kind        account_notice_kind NOT NULL,
    -- What the mail names: the passkey's name at the change. Null for a kind that names nothing.
    detail      text CHECK (char_length(detail) BETWEEN 1 AND 64),
    -- The recipient, fixed with the change. Null: the account's login email when the mail is
    -- sent.
    to_email    text COLLATE "C"
        CHECK (to_email = fold_login_email(to_email) AND to_email <> ''),
    changed_at  bigint NOT NULL,
    -- When a mail that names it was started: while it is being sent nobody else takes the
    -- notices of its account and recipient. Null again after a failed send; a claim older than
    -- a send can take (5 minutes: the server stopped meanwhile, or the send's end is unknown)
    -- is taken again.
    claimed_at  bigint,
    -- When the mail that names it went out (its claim's time, set once the send succeeded);
    -- null while it waits.
    mailed_at   bigint,
    -- After a failed send: not taken again before this time. Null until a send failed.
    next_try_at bigint,
    CHECK (mailed_at IS NULL OR (claimed_at IS NOT NULL AND mailed_at = claimed_at)),
    CHECK ((kind IN ('PasskeyAdded', 'PasskeyRemoved')) = (detail IS NOT NULL)),
    CHECK (kind <> 'LoginEmailChanged' OR to_email IS NOT NULL)
);
CREATE INDEX account_notices_waiting ON account_notices (user_id) WHERE mailed_at IS NULL;
CREATE INDEX account_notices_mailed ON account_notices (user_id, mailed_at);
CREATE INDEX account_notices_purge ON account_notices (mailed_at) WHERE mailed_at IS NOT NULL;

-- ceremonies -------------------------------------------------------------------------------

CREATE TYPE webauthn_ceremony_kind AS ENUM (
    'Registration', 'Authentication', 'DiscoverableAuthentication'
);

-- The server half of a WebAuthn ceremony (webauthn-rs state, feature
-- danger-allow-state-serialisation: it never leaves the server). Taken exactly once.
CREATE TABLE webauthn_ceremonies (
    -- generate_id(32), handed to the browser.
    _id        text COLLATE "C" PRIMARY KEY,
    kind       webauthn_ceremony_kind NOT NULL,
    -- Registration: the session's user. Authentication: the account of the email if it has
    -- passkeys, else null (a decoy: an address without an account and an account without
    -- passkeys are stored alike). Discoverable: null.
    user_id    text COLLATE "C" REFERENCES users(_id) ON DELETE CASCADE,
    -- Registration only: the session that started it.
    session_id bigint REFERENCES sessions(id) ON DELETE CASCADE,
    state      jsonb NOT NULL,
    created_at bigint NOT NULL,
    expires_at bigint NOT NULL,
    CHECK ((kind = 'Registration') = (session_id IS NOT NULL)),
    CHECK (kind <> 'Registration' OR user_id IS NOT NULL),
    CHECK (kind <> 'DiscoverableAuthentication' OR user_id IS NULL)
);
CREATE INDEX webauthn_ceremonies_expires ON webauthn_ceremonies (expires_at);
-- The cascades from a deleted user and from a purged session.
CREATE INDEX webauthn_ceremonies_user ON webauthn_ceremonies (user_id) WHERE user_id IS NOT NULL;
CREATE INDEX webauthn_ceremonies_session ON webauthn_ceremonies (session_id)
    WHERE session_id IS NOT NULL;

-- Server keys that must survive restarts, made by the server at its first start.
-- `email_first_decoy`: the HMAC key of the decoy credential ids, stable, so an address
-- without an account always gets the same decoy.
CREATE TABLE auth_keys (
    name text COLLATE "C" PRIMARY KEY,
    key  bytea NOT NULL CHECK (octet_length(key) = 32)
);
