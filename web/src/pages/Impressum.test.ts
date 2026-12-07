// @vitest-environment happy-dom
import { readFileSync } from "node:fs";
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
/** The login's tables and columns. It never changes after it ran in production. */
const loginMigration = readFileSync(
    resolve(here, "../../../server/migrations-sql/0002_own_auth.sql"),
    "utf8"
);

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
        "zu jedem Hinzufügen und Entfernen eines Passkeys seinen Namen und den Zeitpunkt, und wenn deine Anmelde-E-Mail-Adresse geändert wird, die bisherige Adresse und den Zeitpunkt",
    webauthn_ceremonies:
        "während einer Anmeldung mit Passkey und beim Einrichten eines Passkeys eine Prüfaufgabe",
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
    magic_link_tokens: "address"
};
/** The migration's `CREATE TABLE` statement of `table`. */
const tableOf = (table: string): string => {
    const match = new RegExp(`^CREATE TABLE ${table} \\(\n[^]*?\n\\);$`, "m").exec(loginMigration);
    if (!match) throw new Error(`no CREATE TABLE ${table} in 0002_own_auth.sql`);
    return match[0];
};

/**
 * What stood in the page for the values only the owner can give. O1 of the rollout refuses a
 * release whose source still has one (deployment/own-auth/o1-checkout.sh).
 */
const OWNER_PLACEHOLDERS = ["<MAIL_OPERATOR>", "<RETENTION_MONTHS>"];
const impressumSource = readFileSync(resolve(here, "Impressum.tsx"), "utf8");

/** The same for each column the migration adds to `users`. */
const NOTICE_OF_USERS_COLUMN: Record<string, string> = {
    email: "deine Anmelde-E-Mail-Adresse",
    email_verified_at: "wann sie bestätigt wurde",
    created_at: "wann dein Konto angelegt wurde",
    last_login_at: "wann du dich zuletzt angemeldet hast",
    webauthn_user_id: "eine zufällige Kennung, unter der deine Passkeys dein Konto kennen"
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
            /Prüfaufgabe, die nach (\d+) Minuten abläuft/,
            "ceremony_lifetime_ms",
            MINUTE_MS
        ],
        [
            "how soon an expired ceremony is removed",
            /abläuft und spätestens (eine|\d+) Minuten? danach gelöscht/,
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

    it("tells about every table and users column the login's migration creates", () => {
        const tables = [...loginMigration.matchAll(/^CREATE TABLE (\w+)/gm)].map((m) => m[1]);
        expect(tables.sort()).toEqual(Object.keys(NOTICE_OF_TABLE).sort());
        const columns = [...loginMigration.matchAll(/^ +ADD COLUMN (\w+)/gm)].map((m) => m[1]);
        expect(columns.sort()).toEqual(Object.keys(NOTICE_OF_USERS_COLUMN).sort());
        // Only users gains columns.
        expect([...loginMigration.matchAll(/^ALTER TABLE (\w+)/gm)].map((m) => m[1])).toEqual([
            "users",
            "users"
        ]);
        for (const phrase of [
            ...Object.values(NOTICE_OF_TABLE),
            ...Object.values(NOTICE_OF_USERS_COLUMN)
        ]) {
            if (phrase !== null) expect(notice).toContain(phrase);
        }
    });

    it("says which passkey a session logged in with, and that deleting it ends the session", () => {
        expect(loginMigration).toMatch(/^ {4}credential_id +text/m);
        expect(notice).toContain("ob du dich mit Link oder Passkey (und mit welchem) angemeldet");
        expect(notice).toContain(
            "oder wenn du den Passkey löschst, mit dem du dich angemeldet hast"
        );
    });

    it("says that a deleted passkey's name stays until its notice mail is a day old", () => {
        expect(notice).toContain("auch wenn du den Passkey schon gelöscht hast");
    });

    it("says that a changed login email is told to the old address", () => {
        expect(loginMigration).toMatch(/'LoginEmailChanged'/);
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

    it("can keep its promise to delete an account with every entry of it", () => {
        const personal = Object.entries(NOTICE_OF_TABLE)
            .filter(([, phrase]) => phrase !== null)
            .map(([table]) => table);
        expect(Object.keys(ROWS_OF_A_DELETED_ACCOUNT).sort()).toEqual(personal.sort());
        for (const [table, how] of Object.entries(ROWS_OF_A_DELETED_ACCOUNT)) {
            const statement = tableOf(table);
            if (how === "cascade") {
                expect(statement, table).toMatch(
                    /^ +user_id +text COLLATE "C"( NOT NULL)? REFERENCES users\(_id\) ON DELETE CASCADE,$/m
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
