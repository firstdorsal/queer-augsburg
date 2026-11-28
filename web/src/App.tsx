import "@fontsource-variable/inter";
import { Component } from "preact";
import Router from "preact-router";
import { lazy, Suspense } from "preact/compat";
import Logo from "./components/Logo";
import Nav from "./components/Nav";
import Redirect from "./components/Redirect";
import Kontakt from "./pages/Kontakt";
import Treffen from "./pages/Treffen";
import Wir from "./pages/Wir";

import update from "immutability-helper";
import { meetingsCacheOwner, QaClient, type AccountState, type OwnAccount } from "./api";
import Admin from "./pages/Admin";
import Documents from "./pages/Documents";
import Ich from "./pages/Ich";
import Impressum from "./pages/Impressum";
import Login from "./pages/Login";
import LoginVerify from "./pages/LoginVerify";
import { PasskeyCeremonies } from "./passkeys";
import { G, UiConfig } from "./types";

// Lazy load quiz components - only loaded when /quiz/* routes are accessed
const LazyQuizBoard = lazy(() => import("./quiz/QuizBoard"));
const LazyQuizControl = lazy(() => import("./quiz/QuizControl"));

// Route wrapper components that handle Suspense
function QuizBoardRoute(_props: { path?: string }) {
    return (
        <Suspense fallback={<div style={{ padding: "2rem", textAlign: "center" }}>Lädt...</div>}>
            <LazyQuizBoard />
        </Suspense>
    );
}

function QuizControlRoute(_props: { path?: string }) {
    return (
        <Suspense fallback={<div style={{ padding: "2rem", textAlign: "center" }}>Lädt...</div>}>
            <LazyQuizControl />
        </Suspense>
    );
}

interface AppProps {}
interface AppState {
    g: G;
    isQuizRoute: boolean;
}

export default class App extends Component<AppProps, AppState> {
    constructor(props: AppProps) {
        /*
        try {
            navigator.serviceWorker.getRegistrations().then(function (registrations) {
                for (let registration of registrations) {
                    registration.unregister();
                }
            });
        } catch (e) {
            console.log(e);
        }
        */

        // parse ref query parameter and save it to localStorage
        const urlParams = new URLSearchParams(window.location.search);
        let ref = urlParams.get("ref");
        if (ref) {
            localStorage.setItem("ref", ref);
        } else {
            ref = localStorage.getItem("ref");
        }

        const meetingId = urlParams.get("m");

        super(props);
        const isQuizRoute = window.location.pathname.startsWith("/quiz");
        this.state = {
            g: {
                uiConfig: null,
                qaClient: null,
                passkeyCeremonies: new PasskeyCeremonies(),
                loggedIn: null,
                account: null,
                ref,
                meetingId
            },
            isQuizRoute
        };
    }

    handleRoute = (e: { url: string }) => {
        const isQuizRoute = e.url.startsWith("/quiz");
        if (isQuizRoute !== this.state.isQuizRoute) {
            this.setState({ isQuizRoute });
        }
    };

    componentDidMount = async () => {
        const uiConfig: UiConfig = await fetch("/config.json").then((res) => res.json());

        const client = new QaClient(uiConfig.qaServerAddress);

        await client.init().catch(() => {});

        this.setState((state) => {
            return update(state, {
                g: {
                    uiConfig: { $set: uiConfig },
                    qaClient: {
                        $set: client
                    }
                }
            });
        });

        await this.loadAccount(client);
    };

    /**
     * Asks the server who is logged in: at start, after a login and when a session is lost.
     * Without an answer the page shows "logged out" as before, but the login pages learn that
     * nothing is known (`unreachable`), and the meetings cache keeps its owner.
     */
    loadAccount = async (
        client: QaClient | null = this.state.g.qaClient
    ): Promise<AccountState> => {
        if (!client) return "unreachable";
        const account = await client.own_account();
        this.applyAccount(client, account);
        return account.state;
    };

    /**
     * Reloads the account after the member changed it on /ich, so every page shows the new
     * data. Without an answer the known account stays: the change itself went through.
     */
    refreshAccount = async (): Promise<void> => {
        const client = this.state.g.qaClient;
        if (!client) return;
        const account = await client.own_account();
        if (account.state !== "unreachable") this.applyAccount(client, account);
    };

    private applyAccount = (client: QaClient, account: OwnAccount) => {
        client.settleMeetingsCache(meetingsCacheOwner(account));
        if (account.state === "loggedIn") {
            this.setState((state) => {
                return update(state, {
                    g: {
                        loggedIn: { $set: true },
                        account: { $set: account.user }
                    }
                });
            });
        } else {
            this.loggedOut();
        }
    };

    loggedOut = () => {
        this.setState((state) => {
            return update(state, {
                g: {
                    loggedIn: { $set: false },
                    account: { $set: null }
                }
            });
        });
    };

    render = () => {
        const { isQuizRoute } = this.state;

        return (
            <div className="App">
                {!isQuizRoute && (
                    <div className="Header">
                        <Logo />
                        <Nav g={this.state.g} />
                    </div>
                )}

                <div className={isQuizRoute ? "Page Page--fullscreen" : "Page"}>
                    <Router onChange={this.handleRoute}>
                        <Treffen g={this.state.g} path="/" />
                        <Wir g={this.state.g} path="/wir" />
                        <Kontakt path="/kontakt" />
                        <Ich
                            g={this.state.g}
                            path="/ich"
                            onSessionLost={this.loadAccount}
                            onLoggedOut={this.loggedOut}
                            onAccountChanged={this.refreshAccount}
                        />
                        <Login g={this.state.g} path="/login" onLogin={this.loadAccount} />
                        <LoginVerify
                            g={this.state.g}
                            path="/login/verify"
                            onLogin={this.loadAccount}
                        />
                        <Admin g={this.state.g} path="/admin" />
                        <Impressum path="/impressum" />
                        <Documents g={this.state.g} path="/dokumente/:documentId?" />
                        <Redirect external={true} path="/dashboard/" to="/dokumente" />
                        <QuizBoardRoute path="/quiz/board" />
                        <QuizControlRoute path="/quiz/control" />
                        <Redirect
                            external={true}
                            path="/data/"
                            to="https://cloud.vindelicum.eu/s/rnTcKo9zrRkXR25"
                        />
                        <Redirect
                            external={true}
                            path="/shop/"
                            to="https://queer-augsburg.myspreadshop.de/"
                        />
                    </Router>
                </div>
            </div>
        );
    };
}
