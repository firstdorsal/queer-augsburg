-- The second factor: a passkey no longer logs in by itself. Every login is the mailed link
-- first; an account that has a passkey or an Authenticator-App (TOTP, RFC 6238) then proves
-- one of them, and the session records which and when.
-- And for the list of an account's own logins: each session gets an id of its own for the API
-- (public_id, random and UNIQUE) and the device it was made on (three nullable texts, each
-- with a CHECK).
-- And for the notice mails: whether a notice is of the account's first second factor
-- (account_notices.first_second_factor).
-- Everything here is additive: nullable columns, columns with a default, constraints on new
-- columns, new enum values, a new table and type, two new functions, and one CHECK of sessions
-- made wider. The server from before this migration therefore still runs on it, once its row
-- in _sqlx_migrations is parked (deployment/README.md "The own login", going back). This file
-- must never change after it ran in production: its checksum is in that row.
--
-- 0002_own_auth.sql cannot change either, so these comments of it are history from here on.
-- They describe the login by passkey alone (email-first with decoys, and discoverable), which
-- is gone:
-- - at webauthn_credentials.credential_id, "the decoys of an email-first login";
-- - at webauthn_ceremonies.user_id, "Authentication: the account of the email if it has
--   passkeys, else null (a decoy: …)" and "Discoverable: null";
-- - at auth_keys, the key `email_first_decoy`;
-- - at sessions.credential_id, "the passkey of a passkey login".
-- What they describe stays in the schema, because an older server reads and writes it during
-- a way back: the ceremony kind 'DiscoverableAuthentication', the session method 'Passkey' and
-- the table auth_keys.

-- sessions ---------------------------------------------------------------------------------

CREATE TYPE session_second_factor AS ENUM ('Passkey', 'Totp');

ALTER TABLE sessions
    -- What the session proved after the mailbox, and when: at its login, or later by setting
    -- a second factor up (the session that registers a passkey has proven it). Null: nothing.
    -- Such a session is a login only while its account has no second factor, or if it is of
    -- the dev login (session_is_login below).
    -- `method` keeps meaning the proof of the mailbox: 'MagicLink' or 'Dev'. 'Passkey' is only
    -- on rows from before this migration, and on those an older server writes during a way
    -- back.
    ADD COLUMN second_factor session_second_factor,
    ADD COLUMN second_factor_at bigint,
    ADD CONSTRAINT sessions_second_factor_with_its_time
        CHECK ((second_factor IS NULL) = (second_factor_at IS NULL));

-- A session names a passkey only if it was made with one: as its second factor, or (rows of an
-- older server) as its method. 0002 gave the narrower rule `credential_id IS NULL OR method =
-- 'Passkey'` no name, so Postgres generated one. It is found by what it says, not by that name,
-- and the migration fails rather than drop anything else: sessions has exactly one CHECK that
-- mentions credential_id (the wider rule is added only after this block).
DO $$
DECLARE
    narrower_rule text[];
BEGIN
    SELECT array_agg(conname::text ORDER BY conname) INTO narrower_rule
    FROM pg_constraint
    WHERE conrelid = 'sessions'::regclass AND contype = 'c'
        AND strpos(pg_get_constraintdef(oid), 'credential_id') > 0;
    IF narrower_rule IS NULL OR cardinality(narrower_rule) <> 1 THEN
        RAISE EXCEPTION
            'sessions must have exactly one CHECK that mentions credential_id, found: %',
            COALESCE(array_to_string(narrower_rule, ', '), 'none');
    END IF;
    EXECUTE format('ALTER TABLE sessions DROP CONSTRAINT %I', narrower_rule[1]);
END
$$;
-- IS NOT DISTINCT FROM, not `=`: without a second factor `second_factor = 'Passkey'` is null,
-- and a CHECK that is null passes, so a link login could name a passkey it never used.
ALTER TABLE sessions
    ADD CONSTRAINT sessions_credential_factor
        CHECK (credential_id IS NULL OR method = 'Passkey'
            OR second_factor IS NOT DISTINCT FROM 'Passkey');

ALTER TABLE sessions
    -- The session's id in the API: the list of an account's own logins names each by it, and
    -- one of them is ended by it. Random, where the running `id` would tell anyone with an
    -- account (which needs no membership) how many logins the site had between two of their
    -- own. `id` stays the key inside the database. The default is volatile, so Postgres
    -- rewrites the table and asks it once per row: every row from before this migration gets
    -- a value of its own. The rewrite holds sessions under an ACCESS EXCLUSIVE lock; the
    -- hourly purge keeps the table to the live sessions and those ended within 7 days, so it
    -- takes a moment. It first waits for every transaction that holds a lock on the table, a
    -- running pg_dump included, and the server starts serving only after its migrations: the
    -- release is not applied while a dump runs.
    ADD COLUMN public_id uuid NOT NULL DEFAULT gen_random_uuid(),
    -- The device of the login, by which a member recognises their own logins in that list:
    -- the browser, the operating system and the kind of device. The server reduces them from
    -- the User-Agent header of the request that makes the session, each to a value of a
    -- closed list in its code; the header itself is not stored, and no address of the
    -- connection. Text and no enum type, so a browser the server learns later needs no
    -- migration, and a server reads a value it does not know as none. Null: the header was
    -- missing or named nothing the server knows, or the row is from before this migration or
    -- of a server from before it. They go with the row, which the server's hourly purge
    -- deletes 7 days after the session ended.
    ADD COLUMN device_browser text,
    ADD COLUMN device_os text,
    ADD COLUMN device_kind text,
    ADD CONSTRAINT sessions_public_id_key UNIQUE (public_id),
    ADD CONSTRAINT sessions_device_browser_length CHECK (char_length(device_browser) <= 32),
    ADD CONSTRAINT sessions_device_os_length CHECK (char_length(device_os) <= 32),
    ADD CONSTRAINT sessions_device_kind_known
        CHECK (device_kind IN ('Desktop', 'Phone', 'Tablet'));

-- authenticator apps -----------------------------------------------------------------------

-- The key of an account's Authenticator-App. One per account: user_id is UNIQUE, so a second
-- app per account is later a dropped constraint, not a new table.
CREATE TABLE totp_secrets (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id        text COLLATE "C" NOT NULL UNIQUE REFERENCES users(_id) ON DELETE CASCADE,
    -- The RFC 6238 key (20 bytes, HMAC-SHA-1) as the code app holds it, stored as it is and
    -- not encrypted with a further key. Such a key would protect against a reader of a copy
    -- of the database who also holds the member's mailbox. It would not protect the copies
    -- that hold the server's secrets next to the database, and losing it would void every
    -- Authenticator-App.
    secret         bytea NOT NULL CHECK (octet_length(secret) = 20),
    created_at     bigint NOT NULL,
    -- Null: set up but not yet confirmed by a code. Such a row is NO second factor: nothing
    -- asks for it at a login, and has_second_factor does not count it.
    confirmed_at   bigint,
    -- The 30-second step (Unix time / 30 s) of the last accepted code, also of the one that
    -- confirmed the setup. A code of that step or of an earlier one is refused, so a code that
    -- was read along works once. Null until a code was accepted.
    last_used_step bigint,
    -- Wrong codes in the window that began at failures_since, over all links of the account.
    -- At the server's limit the account's codes are refused unchecked until the window is
    -- over. Only the window's end sets both back (with the next wrong code after it), a right
    -- code does not. So guessing is bounded per account, not only per link. The limit and the
    -- window's length are set in the server's code.
    failures       integer NOT NULL DEFAULT 0 CHECK (failures >= 0),
    failures_since bigint,
    CHECK ((failures = 0) = (failures_since IS NULL)),
    -- A confirmed secret has the step of the code that confirmed it. Without it that code
    -- would be accepted once more, at a login.
    CONSTRAINT totp_secrets_confirmed_with_its_step
        CHECK (confirmed_at IS NULL OR last_used_step IS NOT NULL)
);

-- magic links ------------------------------------------------------------------------------

ALTER TABLE magic_link_tokens
    -- Wrong second-factor proofs given with this link (a refused passkey answer, a wrong
    -- code). At the server's limit, which is set in its code, it voids the link.
    ADD COLUMN second_factor_failures integer NOT NULL DEFAULT 0
        CHECK (second_factor_failures >= 0),
    -- When the link was voided. Voiding also sets expires_at to that moment, and that is what
    -- refuses the link, also for a server from before this migration. This column only says
    -- which answer the link gets: "void", not "expired".
    ADD COLUMN voided_at bigint,
    -- A voided link is expired and was not used. expires_at is what a server from before this
    -- migration obeys: a link voided without it would still log in there. And a link is voided
    -- or used, never both.
    ADD CONSTRAINT magic_link_tokens_voided_is_expired_and_unused
        CHECK (voided_at IS NULL OR (expires_at <= voided_at AND consumed_at IS NULL));

-- ceremonies -------------------------------------------------------------------------------

ALTER TABLE webauthn_ceremonies
    -- The link that proved the mailbox before this ceremony was started. From this migration
    -- on, kind 'Authentication' means an assertion for a known account, bound to that link:
    -- the ceremony is taken only together with the link it names, which is checked where it is
    -- taken. No CHECK demands it, because a server from before this migration still writes
    -- 'Authentication' rows without a link during a way back. A link that is purged takes its
    -- ceremonies along.
    ADD COLUMN magic_link_token_id bigint REFERENCES magic_link_tokens(id) ON DELETE CASCADE;
-- The cascade from a purged link.
CREATE INDEX webauthn_ceremonies_magic_link_token ON webauthn_ceremonies (magic_link_token_id)
    WHERE magic_link_token_id IS NOT NULL;

-- account notices --------------------------------------------------------------------------

-- An Authenticator-App added or removed, every second factor removed by the board, and the
-- account's codes blocked after too many wrong ones. Nothing in this migration may name these
-- values as values of the type: Postgres refuses a new enum value inside the transaction that
-- added it. No CHECK needs to: the detail rule of account_notices already demands NULL for
-- every kind that is not a passkey's, and these name nothing. They are the only values here
-- that a server from before this migration cannot read.
ALTER TYPE account_notice_kind ADD VALUE 'TotpAdded';
ALTER TYPE account_notice_kind ADD VALUE 'TotpRemoved';
ALTER TYPE account_notice_kind ADD VALUE 'SecondFactorsRemoved';
ALTER TYPE account_notice_kind ADD VALUE 'TotpBlocked';

ALTER TABLE account_notices
    -- The change gave the account its first second factor: a passkey or an Authenticator-App
    -- added while it had neither, from which on every login needs the second step. Its mail
    -- says so, and it goes out at once instead of after the 10 minutes between two notice
    -- mails: whoever set the factor up can lock the member out until the board removes it. A
    -- server from before this migration writes false and reads it nowhere. The CHECK compares
    -- the kind as text, which names no new value of the type.
    ADD COLUMN first_second_factor boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT account_notices_first_second_factor_is_an_addition
        CHECK (NOT first_second_factor OR kind::text IN ('PasskeyAdded', 'TotpAdded'));

-- second factors ---------------------------------------------------------------------------

-- Whether the account `user_id` has a second factor: a passkey, or an Authenticator-App whose
-- setup a code confirmed. The definition of it for SQL: every statement that asks whether a
-- login needs a second step, or whether a session without one is still a login, asks here.
-- The server's `second_factors_of` names the same two conditions, one per kind of factor; the
-- server's tests hold the two equal.
CREATE FUNCTION has_second_factor(user_id text) RETURNS boolean
    LANGUAGE sql STABLE STRICT PARALLEL SAFE
    BEGIN ATOMIC
        SELECT EXISTS (
                SELECT FROM webauthn_credentials c
                WHERE c.user_id = has_second_factor.user_id COLLATE "C"
            )
            OR EXISTS (
                SELECT FROM totp_secrets t
                WHERE t.user_id = has_second_factor.user_id COLLATE "C"
                    AND t.confirmed_at IS NOT NULL
            );
    END;

-- Whether the session is a login at `now`: it is live, and it proved a second factor, or it is
-- of the dev login, or its account has no second factor to prove. So a session that proved
-- none stops being a login the moment its account has a second factor, whatever made it: a
-- link alone, a passkey alone on a row from before this migration, or an older server during
-- a way back. Every statement that reads a session as somebody's login asks here; session_live
-- alone says only that the row has not ended.
-- Not STRICT, so the planner inlines it.
CREATE FUNCTION session_is_login(session sessions, now bigint) RETURNS boolean
    LANGUAGE sql STABLE PARALLEL SAFE
    RETURN session_live(session, now)
        AND (session.second_factor IS NOT NULL OR session.method = 'Dev'
            OR NOT has_second_factor(session.user_id));
