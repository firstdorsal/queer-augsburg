import { Component } from "preact";
import { route } from "preact-router";
import type { AccountState } from "../api";
import { loginPath } from "../auth";
import LoginSecurity from "../components/LoginSecurity";
import MyData from "../components/MyData";
import { G } from "../types";

interface IchProps {
    readonly g: G;
    readonly onSessionLost: () => Promise<AccountState>;
    readonly onLoggedOut: () => void;
    /** The member saved their data: the account loads again. */
    readonly onAccountChanged: () => Promise<void>;
}
interface IchState {
    /** The login email, once "Anmeldung" has loaded the session; null before or without one. */
    readonly loginEmail: string | null;
}

/**
 * /ich: "Anmeldung" and "Mitgliedschaft". The account comes from App and the session from
 * "Anmeldung", which hands its login email on, so each is loaded once.
 */
export default class Ich extends Component<IchProps, IchState> {
    state: IchState = { loginEmail: null };

    componentDidMount = () => {
        this.redirectIfNotLoggedIn();
    };

    componentDidUpdate = () => {
        this.redirectIfNotLoggedIn();
    };

    redirectIfNotLoggedIn = () => {
        if (this.props.g.loggedIn === false) {
            route(loginPath("/ich"), true);
        }
    };

    private sessionLoaded = (loginEmail: string | null) => this.setState({ loginEmail });

    render = () => {
        const { g } = this.props;
        if (g.qaClient === null || !g.loggedIn || g.account === null) {
            return <div className="Ich"></div>;
        }
        return (
            <div className="Ich">
                <LoginSecurity
                    g={g}
                    onSessionLost={this.props.onSessionLost}
                    onLoggedOut={this.props.onLoggedOut}
                    onSessionLoaded={this.sessionLoaded}
                />
                <MyData
                    g={g}
                    account={g.account}
                    loginEmail={this.state.loginEmail}
                    onSaved={this.props.onAccountChanged}
                />
            </div>
        );
    };
}
