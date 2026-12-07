import { AUTH_POLICY, type FactorAction } from "../auth";
import { Button, Message } from "./ui";

const RECENT = `in den letzten ${AUTH_POLICY.recent_login_ms / 60_000} Minuten angemeldet haben`;

/** Why a change needs a new login first (the server's limit), and what follows it. */
export const RELOGIN_REASON: Record<FactorAction, string> = {
    "passkey-add": `Zum Einrichten eines Passkeys musst du dich ${RECENT}. Melde dich dafür neu an, danach kannst du den Passkey gleich hinzufügen.`,
    "passkey-delete": `Zum Löschen dieses Passkeys musst du dich ${RECENT}. Melde dich dafür neu an, danach kannst du ihn gleich löschen.`,
    "totp-add": `Zum Einrichten der Authenticator-App musst du dich ${RECENT}. Melde dich dafür neu an, danach kannst du sie gleich einrichten.`,
    "totp-delete": `Zum Entfernen der Authenticator-App musst du dich ${RECENT}. Melde dich dafür neu an, danach kannst du sie gleich entfernen.`
};

export const RELOGIN_BUTTON: Record<FactorAction, string> = {
    "passkey-add": "Neu anmelden und Passkey hinzufügen",
    "passkey-delete": "Neu anmelden und Passkey löschen",
    "totp-add": "Neu anmelden und Authenticator-App einrichten",
    "totp-delete": "Neu anmelden und Authenticator-App entfernen"
};

interface LoginReloginProps {
    readonly action: FactorAction;
    readonly busy: boolean;
    readonly onRelogin: () => void;
}

/**
 * The new login a change on /ich needs first, in place of the control it replaces. No alert:
 * when it replaces a control that had the focus, the focus goes to its button (`data-focus`
 * `relogin-<action>`), which carries the reason as its description.
 */
export const LoginRelogin = ({ action, busy, onRelogin }: LoginReloginProps) => (
    <>
        <Message showIcon type="info" role="none" className="LoginRelogin">
            <span id={`relogin-reason-${action}`}>{RELOGIN_REASON[action]}</span>
        </Message>
        <div className="LoginActions">
            <Button
                loading={busy}
                disabled={busy}
                aria-describedby={`relogin-reason-${action}`}
                data-focus={`relogin-${action}`}
                onClick={onRelogin}
            >
                {RELOGIN_BUTTON[action]}
            </Button>
        </div>
    </>
);
