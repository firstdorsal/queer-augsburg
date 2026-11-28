import { Component } from "preact";
import { CSSProperties } from "preact/compat";
import type { AdminCreateMemberLoginEmail } from "../apiTypes/AdminCreateMemberLoginEmail";
import { G } from "../types";
import { Button, Message, Textarea, toaster, type ToastOptions } from "./ui";

interface AdminCreateMemberProps {
    readonly className?: string;
    readonly style?: CSSProperties;
    readonly g: G;
}

interface AdminCreateMemberState {
    readonly newMember: string;
}

const toastParams: ToastOptions = { placement: "bottomEnd", duration: 10000 };
/** Stays until it is closed: no other page shows that the new member has no login email. */
const warningToastParams: ToastOptions = { placement: "bottomEnd", duration: 0 };

/** What the board is told about the new member's login email. */
export const LOGIN_EMAIL_OUTCOME: Record<
    AdminCreateMemberLoginEmail,
    { readonly type: "success" | "warning"; readonly text: string }
> = {
    Set: {
        type: "success",
        text: "Das Mitglied kann sich mit seiner E-Mail-Adresse anmelden: Sie ist seine Anmelde-E-Mail-Adresse, bestätigt, sobald es den ersten Anmeldelink öffnet."
    },
    Taken: {
        type: "warning",
        text: "Das Mitglied hat noch keine Anmelde-E-Mail-Adresse: Mit seiner E-Mail-Adresse meldet sich schon ein anderes Konto an. Die Anmelde-E-Mail-Adresse muss gesondert von der Vereinsverwaltung gesetzt werden."
    },
    Unusable: {
        type: "warning",
        text: "Das Mitglied hat noch keine Anmelde-E-Mail-Adresse: An seine E-Mail-Adresse kann der Server keine E-Mails schicken. Die Anmelde-E-Mail-Adresse muss gesondert von der Vereinsverwaltung gesetzt werden."
    }
};

export default class AdminCreateMember extends Component<
    AdminCreateMemberProps,
    AdminCreateMemberState
> {
    constructor(props: AdminCreateMemberProps) {
        super(props);
        this.state = {
            newMember: ""
        };
    }

    componentDidMount = async () => {};

    createMember = async () => {
        const client = this.props.g.qaClient;
        if (!client) return;
        const result = await client.admin_create_member(this.state.newMember);
        if (!result.ok) {
            toaster.push(
                <Message showIcon type="error" header="Fehler beim Erstellen" closable>
                    {result.message}
                </Message>,
                toastParams
            );
            return;
        }
        const { type, text } = LOGIN_EMAIL_OUTCOME[result.login_email];
        toaster.push(
            <Message showIcon type={type} header="Mitglied erstellt" closable>
                {text}
            </Message>,
            type === "warning" ? warningToastParams : toastParams
        );
    };

    render = () => {
        return (
            <div
                style={{ ...this.props.style, margin: "40px" }}
                className={`AdminCreateMember ${this.props.className ?? ""}`}
            >
                <h1>Mitglied erstellen</h1>
                <h3>
                    <a
                        target="_blank"
                        rel="noreferrer"
                        href="https://git.vindelicum.eu/firstdorsal/queer-augsburg/-/blob/5c98a1c11a78c41977c03ed5d8fce102906b71e4/server/src/types.rs#L110"
                    >
                        Format
                    </a>
                </h3>
                <Textarea
                    rows={30}
                    placeholder={placeholder}
                    value={this.state.newMember}
                    onValueChange={(value) => this.setState({ newMember: value })}
                />
                <br />
                <Button onClick={this.createMember}>Mitglied erstellen</Button>
            </div>
        );
    };
}

const placeholder = `{
"type": "Active",
"natural_person": true,
"name": {
    "passport": "Adam Mustermensch",
    "first_name": "Adam",
    "last_name": "Mustermensch"
},
"institution": null,
"pronouns": null,
"address": {
    "street": "Rathausplatz",
    "number": "1",
    "addition": null,
    "zip": "86159",
    "city": "Augsburg",
    "country": "Deutschland"
},
"email": "adam@example.com",
"phone": null,
"user_notes": "Daten aus Papierantrag aufgenommen.",
"reference": null,
"approved_charter": true,
"approved_privacy": true,
"above_18": true 
}`;
