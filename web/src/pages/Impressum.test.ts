// @vitest-environment happy-dom
import { readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { h, render } from "preact";
import { describe, expect, it } from "vitest";
import { AUTH_POLICY } from "../auth";
import Impressum from "./Impressum";

// The privacy notice states what the login stores and for how long. Its numbers are the
// server's policy (src/apiTypes/authPolicy.json), so a change there fails here until the
// notice says the same.

// Resolved by node:path: happy-dom replaces the global URL, which resolves against its page.
const here = dirname(fileURLToPath(import.meta.url));
const migrations = resolve(here, "../../../server/migrations-sql/");
/**
 * Every migration after 0001 (the schema before the own login): the login's tables and
 * columns, and whatever a later migration adds, which this notice must then describe. None of
 * them changes after it ran in production.
 */
const migrationsAfterTheFirst = readdirSync(migrations)
    .filter((name) => name.endsWith(".sql") && !name.startsWith("0001_"))
    .sort();
const loginSchema = migrationsAfterTheFirst
    .map((name) => readFileSync(resolve(migrations, name), "utf8"))
    .join("\n");
/** The same without its comments, for the statements. */
const loginStatements = loginSchema.replace(/--.*$/gm, "");

/** `parts` split at the commas outside parentheses. */
const splitClauses = (parts: string): string[] => {
    const clauses = [""];
    let depth = 0;
    for (const char of parts) {
        if (char === "(") depth++;
        if (char === ")") depth--;
        if (char === "," && depth === 0) clauses.push("");
        else clauses[clauses.length - 1] += char;
    }
    return clauses;
};

const ADDS_NO_COLUMN = /^(CONSTRAINT|PRIMARY|UNIQUE|CHECK|FOREIGN|EXCLUDE)$/i;

/**
 * `table.column` of every column the `ALTER TABLE` statements of `sql` add, in any form
 * Postgres takes (`IF EXISTS`, `ONLY`, a schema, `ADD` with or without `COLUMN`, on one line
 * or many). Throws on an `ADD` it did not read as a clause, and on a statement that has
 * `ALTER TABLE` and `ADD` but is not read as one (a block comment before it, a `DO` block), so
 * a form it does not know cannot hide a column.
 */
const addedColumnsOf = (sql: string): string[] =>
    sql
        .replace(/--.*$/gm, "")
        .split(";")
        .flatMap((statement) => {
            const alter =
                /^\s*ALTER\s+TABLE\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?(?:"?\w+"?\.)?"?(\w+)"?\s+([^]*)$/i.exec(
                    statement
                );
            if (!alter) {
                if (/\bALTER\s+TABLE\b/i.test(statement) && /\bADD\b/i.test(statement)) {
                    throw new Error(`an ALTER TABLE with ADD not read: ${statement.trim()}`);
                }
                return [];
            }
            const [, table, parts] = alter;
            const adds = splitClauses(parts).flatMap((clause) => {
                const add = /^ADD\s+(?:COLUMN\s+)?(?:IF\s+NOT\s+EXISTS\s+)?"?(\w+)"?/i.exec(
                    clause.trim()
                );
                return add ? [add[1]] : [];
            });
            if ((parts.match(/\bADD\b/gi) ?? []).length !== adds.length) {
                throw new Error(`an ADD not read as a clause in: ${statement.trim()}`);
            }
            return adds
                .filter((name) => !ADDS_NO_COLUMN.test(name))
                .map((name) => `${table}.${name}`);
        });

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const DAY_MS = 24 * HOUR_MS;

const notice = (() => {
    const root = document.createElement("div");
    render(h(Impressum, {}), root);
    return (root.textContent ?? "").replace(/\s+/g, " ");
})();

/** The number in the sentence matched by `pattern` ("ein…" is 1). */
const stated = (pattern: RegExp): number => {
    const match = pattern.exec(notice);
    if (!match) throw new Error(`${pattern} not in the privacy notice`);
    return /^ein(e|em|en|er)?$/i.test(match[1]) ? 1 : Number(match[1]);
};

/**
 * Where the notice tells about each table the login's migration creates, by a phrase of it;
 * null for a table that holds nothing about anyone, with the reason.
 */
const NOTICE_OF_TABLE: Record<string, string | null> = {
    sessions: "zu jeder Anmeldung eine Sitzung",
    magic_link_tokens: "zu jedem Anmeldelink die E-Mail-Adresse, für die er angefordert wurde",
    webauthn_credentials: "zu jedem Passkey seinen öffentlichen Schlüssel",
    account_notices:
        "zu jedem Hinzufügen und Entfernen eines Passkeys seinen Namen und den Zeitpunkt, ebenso den Zeitpunkt, wenn eine Authenticator-App eingerichtet oder entfernt wird, wenn der Vorstand den zweiten Schritt der Anmeldung entfernt und wenn die Codes deiner Authenticator-App nach zu vielen falschen gesperrt werden",
    webauthn_ceremonies:
        "während des zweiten Schritts einer Anmeldung mit einem Passkey und beim Einrichten eines Passkeys eine Prüfaufgabe",
    totp_secrets: "zu deiner Authenticator-App, wenn du eine einrichtest, ihren geheimen Schlüssel",
    // The server's own keys: the one a release with a login by passkey alone made at its
    // start, random bytes.
    auth_keys: null
};
/**
 * How deleting an account on request removes each table's rows of it: by the cascade from its
 * `users` row, or, for a table keyed by address, by its login email. Tables that hold nothing
 * about anyone are not listed.
 */
const ROWS_OF_A_DELETED_ACCOUNT: Record<string, "cascade" | "address"> = {
    sessions: "cascade",
    webauthn_credentials: "cascade",
    account_notices: "cascade",
    webauthn_ceremonies: "cascade",
    totp_secrets: "cascade",
    magic_link_tokens: "address"
};
/** The migrations' `CREATE TABLE` statement of `table`. */
const tableOf = (table: string): string => {
    const match = new RegExp(`^CREATE TABLE ${table} \\(\n[^]*?\n\\);$`, "m").exec(loginSchema);
    if (!match) throw new Error(`no CREATE TABLE ${table} in ${migrationsAfterTheFirst}`);
    return match[0];
};

/**
 * What stood in the page for the values only the owner can give. O1 of the rollout refuses a
 * release whose source still has one (deployment/own-auth/o1-checkout.sh).
 */
const OWNER_PLACEHOLDERS = ["<MAIL_OPERATOR>", "<RETENTION_MONTHS>"];
const impressumSource = readFileSync(resolve(here, "Impressum.tsx"), "utf8");

/** The same for each column the migrations add to a table that exists before them. */
const NOTICE_OF_ADDED_COLUMN: Record<string, string> = {
    "users.email": "deine Anmelde-E-Mail-Adresse",
    "users.email_verified_at": "wann sie bestätigt wurde",
    "users.created_at": "wann dein Konto angelegt wurde",
    "users.last_login_at": "wann du dich zuletzt angemeldet hast",
    "users.webauthn_user_id": "eine zufällige Kennung, unter der deine Passkeys dein Konto kennen",
    "sessions.second_factor":
        "ob die Sitzung den zweiten Schritt der Anmeldung gemacht hat, mit einem Passkey (und mit welchem) oder mit der Authenticator-App",
    "sessions.second_factor_at":
        "und wann (auch durch das Einrichten eines Passkeys oder der Authenticator-App)",
    "sessions.public_id": "eine Sitzung mit einer zufälligen Kennung",
    "sessions.device_browser": "mit welchem Browser",
    "sessions.device_os": "welchem Betriebssystem",
    "sessions.device_kind": "welcher Art von Gerät (Computer, Smartphone oder Tablet)",
    "magic_link_tokens.second_factor_failures":
        "wie oft der zweite Schritt der Anmeldung damit nicht geklappt hat",
    "magic_link_tokens.voided_at": "und wann er deshalb ungültig wurde",
    "webauthn_ceremonies.magic_link_token_id":
        "beim zweiten Schritt mit einem Verweis auf den Anmeldelink, zu dem sie gehört",
    "account_notices.first_second_factor":
        "Beim Hinzufügen eines Passkeys und beim Einrichten einer Authenticator-App speichern wir außerdem, ob dein Konto damit zum ersten Mal einen zweiten Schritt bei der Anmeldung bekommen hat"
};

describe("privacy notice of the login", () => {
    it.each([
        ["a link's validity", /Der Link gilt (\d+) Minuten/, "magic_link_lifetime_ms", MINUTE_MS],
        [
            "a link's row",
            /Eintrag wird (einen|\d+) Tage? nach der Anforderung gelöscht/,
            "magic_link_retention_ms",
            DAY_MS
        ],
        ["the idle end", /Sitzung endet (\d+) Tage nach ihrer letzten/, "session_idle_ms", DAY_MS],
        [
            "the absolute end",
            /spätestens (\d+) Tage nach der Anmeldung/,
            "session_absolute_ms",
            DAY_MS
        ],
        [
            "an ended session's row",
            /(\d+) Tage nach ihrem Ende wird sie gelöscht/,
            "ended_session_retention_ms",
            DAY_MS
        ],
        [
            "the notice mails' interval",
            /höchstens eine je Adresse alle (\d+) Minuten/,
            "notice_interval_ms",
            MINUTE_MS
        ],
        [
            "a notice's row",
            /Eintrag wird (einen|\d+) Tage? nach dieser E-Mail gelöscht/,
            "notice_retention_ms",
            DAY_MS
        ],
        [
            "an unsent notice's row",
            /ohne E-Mail (einen|\d+) Tage? nach der Änderung gelöscht/,
            "notice_give_up_ms",
            DAY_MS
        ],
        [
            "a passkey ceremony",
            /Sie läuft nach (\d+) Minuten ab/,
            "ceremony_lifetime_ms",
            MINUTE_MS
        ],
        [
            "the wrong second factors a link allows",
            /ungültig wurde \(nach (\d+) Fehlversuchen\)/,
            "second_factor_failures_per_link",
            1
        ],
        [
            "the wrong codes that block the Authenticator-App",
            /Nach (\d+) falschen Codes innerhalb/,
            "totp_failures_per_window",
            1
        ],
        [
            "the window of those codes",
            /innerhalb von (\d+) Stunden nehmen wir bis zum Ende dieser \d+ Stunden keinen Code an/,
            "totp_failure_window_ms",
            HOUR_MS
        ],
        [
            "the block's end",
            /nehmen wir bis zum Ende dieser (\d+) Stunden keinen Code an/,
            "totp_failure_window_ms",
            HOUR_MS
        ],
        [
            "how long a setup of the Authenticator-App waits for its code",
            /nicht innerhalb von (\d+) Minuten mit einem Code bestätigt wird/,
            "totp_pending_ms",
            MINUTE_MS
        ],
        [
            "how soon an expired ceremony is removed",
            /Minuten ab und wird spätestens (eine|\d+) Minuten? danach gelöscht/,
            "housekeeping_interval_ms",
            MINUTE_MS
        ],
        [
            "how soon a row past its time is removed",
            /geschieht das spätestens (eine|\d+) Stunden? nach ihrem Ende/,
            "purge_interval_ms",
            HOUR_MS
        ],
        [
            "how soon the rate limits forget an address",
            /Eine Adresse oder ein Konto vergisst er spätestens (eine|\d+) Minuten?, nachdem die gezählten Versuche bzw\. E-Mails wieder voll zur Verfügung stehen/,
            "housekeeping_interval_ms",
            MINUTE_MS
        ]
    ] as const)("states %s as the server's policy has it", (_name, pattern, field, unit) => {
        expect(stated(pattern) * unit).toBe(AUTH_POLICY[field]);
    });

    it("says that rows of a stopped server go once it runs again", () => {
        expect(notice).toContain("war der Server da nicht in Betrieb, sobald er wieder läuft.");
    });

    it("states how much of an IPv6 address the link's requester and the rate limits keep", () => {
        const site = AUTH_POLICY.ipv6_site_prefix_bits;
        const client = AUTH_POLICY.ipv6_client_prefix_bits;
        expect(site).toBeLessThan(client);
        expect(notice).toContain(
            `Hashwert der IP-Adresse, von der er angefordert wurde (bei IPv6 nur der ersten ${site} Bit)`
        );
        expect(notice).toContain(
            `Versuche jeder IP-Adresse (bei IPv6 nur der ersten ${client} Bit) pro Minute im Arbeitsspeicher, nicht in der Datenbank`
        );
    });

    it("states that the member data's confirmation mails are counted per address and account per hour", () => {
        // "pro Stunde" is the server's period.
        expect(AUTH_POLICY.member_mail_period_ms).toBe(HOUR_MS);
        expect(notice).toContain(
            `Ebenso zählt er beim Speichern deiner Mitgliedsdaten die Bestätigungs-E-Mails jeder IP-Adresse (bei IPv6 nur der ersten ${AUTH_POLICY.ipv6_client_prefix_bits} Bit) und jedes Kontos pro Stunde.`
        );
    });

    it("says that the member data's confirmation goes to the login email", () => {
        expect(notice).toContain(
            "Die Bestätigung, dass du deine Mitgliedsdaten gespeichert hast, schicken wir an deine Anmelde-E-Mail-Adresse, nicht an die E-Mail-Adresse im Formular."
        );
    });

    it("reads every migration after the first: the own login's and at least one more", () => {
        expect(migrationsAfterTheFirst[0]).toBe("0002_own_auth.sql");
        expect(migrationsAfterTheFirst.length).toBeGreaterThan(1);
    });

    it("finds the columns of every form of ALTER TABLE", () => {
        expect(
            addedColumnsOf(`
ALTER TABLE users
    -- A comment, ADD COLUMN not_one text;
    ADD COLUMN email text COLLATE "C",
    ADD COLUMN amount numeric(10, 2),
    ADD CONSTRAINT users_amount CHECK (amount >= 0);
ALTER TABLE users ADD COLUMN nick text;
ALTER TABLE ONLY sessions ADD device text, ADD UNIQUE (device);
ALTER TABLE IF EXISTS ONLY "notes" ADD COLUMN IF NOT EXISTS "seen" bigint DEFAULT (1);
ALTER TABLE public.users ADD COLUMN shown boolean;
ALTER TABLE users DROP COLUMN old;
ALTER TYPE kind ADD VALUE 'New';
DO $$ BEGIN EXECUTE format('ALTER TABLE sessions DROP CONSTRAINT %I', 'c'); END $$;
`)
        ).toEqual([
            "users.email",
            "users.amount",
            "users.nick",
            "sessions.device",
            "notes.seen",
            "users.shown"
        ]);
        expect(() => addedColumnsOf("ALTER TABLE t ADD COLUMN a int ADD COLUMN b int;")).toThrow();
        // Forms it does not read are an error, not silence.
        expect(() => addedColumnsOf("/* new */ ALTER TABLE t ADD COLUMN a int;")).toThrow();
        expect(() =>
            addedColumnsOf("DO $$ BEGIN ALTER TABLE t ADD COLUMN a int; END $$;")
        ).toThrow();
    });

    it("tells about every table and added column the migrations after the first create", () => {
        const tables = [...loginStatements.matchAll(/^CREATE TABLE (\w+)/gm)].map((m) => m[1]);
        expect(tables.sort()).toEqual(Object.keys(NOTICE_OF_TABLE).sort());
        // Every column they add, also to tables they do not create, and no other.
        expect(addedColumnsOf(loginStatements).sort()).toEqual(
            Object.keys(NOTICE_OF_ADDED_COLUMN).sort()
        );
        const phrases = [
            ...Object.values(NOTICE_OF_TABLE),
            ...Object.values(NOTICE_OF_ADDED_COLUMN)
        ].filter((phrase) => phrase !== null);
        for (const phrase of phrases) expect(notice).toContain(phrase);
        // One phrase per table or column: none stands for another.
        for (const [i, phrase] of phrases.entries()) {
            for (const [j, other] of phrases.entries()) {
                if (i !== j) expect(other.includes(phrase), `${phrase} in ${other}`).toBe(false);
            }
        }
    });

    it("says that a mailbox alone opens the account only while it has no second factor", () => {
        expect(notice).not.toMatch(/Jeder mit Zugang zu deiner E-Mail-Adresse hat Zugang/);
        expect(notice).toContain(
            "Solange du keinen zweiten Schritt bei der Anmeldung eingerichtet hast (einen Passkey oder eine Authenticator-App), hat jeder mit Zugang zu deiner E-Mail-Adresse Zugang zu deinen Daten"
        );
    });

    it("says how the Authenticator-App's key is stored and when it goes", () => {
        expect(notice).toContain("Er liegt in der Datenbank ohne weitere Verschlüsselung.");
        expect(notice).toContain(
            "Das alles wird gelöscht, wenn du die Authenticator-App entfernst, der Vorstand sie entfernt oder dein Konto gelöscht wird; eine Einrichtung, die nicht innerhalb von 15 Minuten mit einem Code bestätigt wird, schon nach diesen 15 Minuten"
        );
    });

    it("says which second factor a session proved, and that removing it ends the session", () => {
        expect(loginSchema).toMatch(/^ {4}credential_id +text/m);
        expect(notice).toContain(
            "wenn der Passkey oder die Authenticator-App entfernt wird, mit dem bzw. der sie den zweiten Schritt gemacht hat, und eine Sitzung ohne zweiten Schritt, sobald dein Konto einen bekommt"
        );
    });

    // The sentence of .plans/session-devices/PLAN.md T5, ending the sessions' item of the list.
    it("says where the device of a login comes from and that it goes with the session", () => {
        expect(notice).toContain(
            "Zu jeder Anmeldung speichern wir außerdem, mit welchem Browser, welchem Betriebssystem und welcher Art von Gerät (Computer, Smartphone oder Tablet) sie gemacht wurde. Das leiten wir bei der Anmeldung aus der Kennung ab, die dein Browser mitschickt; die Kennung selbst und deine IP-Adresse speichern wir dabei nicht. Du siehst diese Angaben unter „Ich“ bei deinen Anmeldungen, damit du sie wiedererkennen und einzeln beenden kannst. Sie werden mit der Sitzung gelöscht;"
        );
    });

    it("names the two notices the interval between mails does not hold back", () => {
        expect(notice).toContain(
            "höchstens eine je Adresse alle 10 Minuten (sofort aber, wenn dein Konto damit zum ersten Mal einen zweiten Schritt bekommt oder die Codes deiner Authenticator-App gesperrt werden)"
        );
    });

    it("says that the board's removal deletes passkeys and the Authenticator-App too", () => {
        expect(notice).toContain("bis du ihn löschst oder der Vorstand ihn entfernt.");
        expect(notice).toContain("der Vorstand sie entfernt oder dein Konto gelöscht wird");
    });

    it("says that a deleted passkey's name stays until its notice mail is a day old", () => {
        expect(notice).toContain("auch wenn du den Passkey schon gelöscht hast");
    });

    it("says that a changed login email is told to the old address", () => {
        expect(loginSchema).toMatch(/'LoginEmailChanged'/);
        expect(notice).toContain(
            "um dir darüber eine E-Mail zu schicken, bei einer geänderten Anmelde-E-Mail-Adresse an die bisherige"
        );
    });

    it("says what the passkey itself keeps on the device and at its sync provider", () => {
        expect(notice).toContain(
            "Dein Gerät bzw. Passwort-Manager speichert deine Anmelde-E-Mail-Adresse als Namen des Passkeys; synchronisiert dein Anbieter Passkeys (z. B. Apple, Google, Microsoft), liegt sie auch dort"
        );
    });

    it("says that anyone who uses a link gets an account, and how it goes away", () => {
        expect(notice).toContain(
            "Ein Konto legt der Server an, sobald jemand zum ersten Mal einen Anmeldelink für eine E-Mail-Adresse benutzt, für die es noch keines gibt, auch ohne Mitgliedschaft."
        );
        expect(notice).toContain(
            "Ein Konto ohne Mitgliedschaft löschen wir auf Anfrage an mail@queer-augsburg.de, mit allen oben genannten Einträgen zu diesem Konto und zu seiner Anmelde-E-Mail-Adresse."
        );
    });

    it("names the legal basis of the account and of the entries above it", () => {
        expect(notice).toContain(
            "Rechtsgrundlage dafür und für die Einträge oben, soweit im Folgenden nichts anderes steht, ist die Nutzung unserer Webseite, um die du mit dem Anmeldelink bittest (Artikel 6 Absatz 1 b) DSGVO)."
        );
    });

    it("says that a session also ends when it is ended in the list of logins", () => {
        expect(notice).toContain(
            "wenn du dich unter „Ich“ abmeldest („Abmelden“, „Überall abmelden“) oder sie dort bei deinen Anmeldungen beendest, wenn der Passkey"
        );
    });

    it("can keep its promise to delete an account with every entry of it", () => {
        const personal = Object.entries(NOTICE_OF_TABLE)
            .filter(([, phrase]) => phrase !== null)
            .map(([table]) => table);
        expect(Object.keys(ROWS_OF_A_DELETED_ACCOUNT).sort()).toEqual(personal.sort());
        for (const [table, how] of Object.entries(ROWS_OF_A_DELETED_ACCOUNT)) {
            const statement = tableOf(table);
            if (how === "cascade") {
                expect(statement, table).toMatch(
                    /^ +user_id +text COLLATE "C"( NOT NULL)?( UNIQUE)? REFERENCES users\(_id\) ON DELETE CASCADE,$/m
                );
            } else {
                expect(statement, table).not.toMatch(/^ +user_id /m);
                expect(statement, table).toMatch(/^ +email +text COLLATE "C" NOT NULL$/m);
            }
        }
    });

    it("names the legal basis of the abuse protection", () => {
        expect(notice).toMatch(
            /Diese Begrenzungen und die Einträge zu Anmeldelinks dienen der Abwehr von Missbrauch.*Rechtsgrundlage dafür ist unser berechtigtes Interesse an einem sicheren Betrieb der Anmeldung und des Mitgliederbereichs \(Artikel 6 Absatz 1 Satz 1 f\) DSGVO\)/
        );
    });

    it("names the legal basis of the device of a login, the notice mails and the block of the codes", () => {
        expect(notice).toContain(
            "Die Angaben zum Gerät einer Anmeldung, die Sperre der Codes deiner Authenticator-App und die Hinweis-E-Mails über Änderungen an deiner Anmeldung und über eine solche Sperre samt den Einträgen dafür dienen der Sicherheit deines Kontos, damit du eine Anmeldung, die nicht von dir ist, erkennen und beenden kannst, deine Codes nicht durch Ausprobieren erraten werden können und du von Änderungen und einer Sperre erfährst, die du nicht selbst verursacht hast. Rechtsgrundlage dafür ist ebenfalls unser berechtigtes Interesse an einem sicheren Betrieb der Anmeldung und des Mitgliederbereichs (Artikel 6 Absatz 1 Satz 1 f) DSGVO)."
        );
    });

    it("names the mail server that carries every mail to a member, and its operator", () => {
        const match =
            /Die E-Mails der Anmeldung \(Anmeldelinks und Hinweise\), die Bestätigungen zu deinen Mitgliedsdaten und alle weiteren E-Mails an Mitglieder verschickt unser Server über den Mailserver mx\.vindelicum\.eu, betrieben von (.+?)\. Er erhält dafür die Empfängeradresse und den Inhalt der E-Mail\./.exec(
                notice
            );
        expect(match?.[1]).toBe(
            "Paul Colin Hennig (firstdorsal – IT-Dienstleistungen, Mundingstraße 2, 86159 Augsburg)"
        );
    });

    it("renders no placeholder, and its source has none of the owner's left", () => {
        expect(notice.match(/<[^<>]*>?|>/g)).toBeNull();
        for (const placeholder of OWNER_PLACEHOLDERS) {
            expect(impressumSource).not.toContain(placeholder);
        }
    });

    it("says that backups outlive the deletion times, and promises no period for them", () => {
        // The backup container uploads to S3 in this region (Frankfurt am Main).
        const compose = readFileSync(
            resolve(here, "../../../deployment/templates/docker-compose.yml"),
            "utf8"
        );
        expect(compose).toMatch(/^ +AWS_DEFAULT_REGION: eu-central-1$/m);
        expect(notice).toContain(
            "wird einmal pro Woche verschlüsselt bei Amazon Web Services in Frankfurt am Main gespeichert"
        );
        // The server's operator keeps copies of the whole server. No copy has a period yet
        // (deployment/README.md "Backups off-host"), so the notice must not name one.
        expect(notice).toContain(
            "in Frankfurt am Main gespeichert. Weitere Sicherungskopien des Servers, die auch die Datenbank enthalten, liegen auf verschlüsselten Datenträgern der Person, die unseren Server betreibt. Die Löschfristen oben und Löschungen auf Anfrage gelten für die laufende Datenbank; in den Sicherungskopien bleiben gelöschte Daten weiter erhalten, eine feste Löschfrist gibt es für sie derzeit nicht."
        );
        expect(notice).not.toMatch(/Sicherungskopien werden spätestens nach/);
    });

    it("names the session cookie, the logout and the passkeys", () => {
        expect(notice).toContain(`Cookie ${AUTH_POLICY.session_cookie},`);
        expect(notice).toContain("„Abmelden“, „Überall abmelden“");
        expect(notice).toContain("öffentlichen Schlüssel");
    });

    it("no longer says that a login lasts until the cookies are deleted", () => {
        expect(notice).not.toMatch(/bis zur Löschung deiner Cookies/);
    });
});
