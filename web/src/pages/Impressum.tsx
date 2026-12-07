import { Component } from "preact";
import Address from "../components/Address";

interface ImpressumProps {}
interface ImpressumState {}
export default class Impressum extends Component<ImpressumProps, ImpressumState> {
    render = () => {
        return (
            <div className="Impressum Pad">
                <h1>Impressum</h1>
                <h2>Angaben gemäß §5 TMG</h2>
                <Address />
                <p>
                    Queer Augsburg ist eingetragen im Vereinsregister des Amtsgerichts Augsburg: VR
                    202787
                    <p>
                        Der Verein ist gemeinnützig nach §§ 51 ff. AO, Finanzamt Augsburg-Stadt:
                        St.-Nr. 103/110/21937
                    </p>
                    <p>
                        Du kannst steuerlich absetzbar spenden an:
                        <br />
                        Kontoinhaber: Queer Augsburg e.V.
                        <br />
                        IBAN: DE30 8306 5408 0005 3703 96
                        <br />
                        BIC: GENODEF1SLR
                    </p>
                    <p>
                        Unser Vorstand nach § 26 BGB:
                        <ul>
                            <li>Aiden Lane Ziegler (er/ihm)</li>
                            <li>Paul Kunstmann (er/ihm)</li>
                            <li>Lara Kosch (sie/ihr)</li>
                        </ul>
                    </p>
                </p>
                <h2>Kontakt</h2>
                <p>
                    <a href="mailto:mail@queer-augsburg.de">mail@queer-augsburg.de</a>
                </p>

                <h2>Haftung für Inhalte</h2>
                <p>
                    Als Diensteanbieter sind wir gemäß § 7 Abs.1 TMG für eigene Inhalte auf diesen
                    Seiten nach den allgemeinen Gesetzen verantwortlich. Nach §§ 8 bis 10 TMG sind
                    wir als Diensteanbieter jedoch nicht verpflichtet, übermittelte oder
                    gespeicherte fremde Informationen zu überwachen oder nach Umständen zu forschen,
                    die auf eine rechtswidrige Tätigkeit hinweisen.
                </p>
                <p>
                    Verpflichtungen zur Entfernung oder Sperrung der Nutzung von Informationen nach
                    den allgemeinen Gesetzen bleiben hiervon unberührt. Eine diesbezügliche Haftung
                    ist jedoch erst ab dem Zeitpunkt der Kenntnis einer konkreten Rechtsverletzung
                    möglich. Bei Bekanntwerden von entsprechenden Rechtsverletzungen werden wir
                    diese Inhalte umgehend entfernen.
                </p>
                <br />
                <h2>Haftung für Links</h2>
                <p>
                    Unser Angebot enthält Links zu externen Websites Dritter, auf deren Inhalte wir
                    keinen Einfluss haben. Deshalb können wir für diese fremden Inhalte auch keine
                    Gewähr übernehmen. Für die Inhalte der verlinkten Seiten ist stets der jeweilige
                    Anbieter oder Betreiber der Seiten verantwortlich. Die verlinkten Seiten wurden
                    zum Zeitpunkt der Verlinkung auf mögliche Rechtsverstöße überprüft.
                    Rechtswidrige Inhalte waren zum Zeitpunkt der Verlinkung nicht erkennbar.
                </p>
                <p>
                    Eine permanente inhaltliche Kontrolle der verlinkten Seiten ist jedoch ohne
                    konkrete Anhaltspunkte einer Rechtsverletzung nicht zumutbar. Bei Bekanntwerden
                    von Rechtsverletzungen werden wir derartige Links umgehend entfernen.
                </p>
                <br />
                <h2>Urheberrecht</h2>
                <p>
                    Die durch die Seitenbetreiber erstellten Inhalte und Werke auf diesen Seiten
                    unterliegen dem deutschen Urheberrecht. Die Vervielfältigung, Bearbeitung,
                    Verbreitung und jede Art der Verwertung außerhalb der Grenzen des Urheberrechtes
                    bedürfen der schriftlichen Zustimmung des jeweiligen Autors bzw. Erstellers.
                    Downloads und Kopien dieser Seite sind nur für den privaten, nicht kommerziellen
                    Gebrauch gestattet.
                </p>
                <p>
                    Soweit die Inhalte auf dieser Seite nicht vom Betreiber erstellt wurden, werden
                    die Urheberrechte Dritter beachtet. Insbesondere werden Inhalte Dritter als
                    solche gekennzeichnet. Sollten Sie trotzdem auf eine Urheberrechtsverletzung
                    aufmerksam werden, bitten wir um einen entsprechenden Hinweis. Bei Bekanntwerden
                    von Rechtsverletzungen werden wir derartige Inhalte umgehend entfernen.
                </p>

                <h1>Datenschutzhinweise gemäß Art. 13 DSGVO</h1>
                <h2>Verantwortliche Stelle</h2>
                <Address />
                <p>
                    <a href="mailto:mail@queer-augsburg.de">mail@queer-augsburg.de</a>
                </p>
                <p>
                    Bei Fragen zum Datenschutz stehen wir Ihnen unter{" "}
                    <a href="mailto:mail@queer-augsburg.de">mail@queer-augsburg.de</a> oder unter
                    der oben angegebenen postalischen Anschrift zur Verfügung.
                </p>
                <h2>Datenverarbeitung auf unserer Webseite und weiteren Online-Angeboten</h2>
                <h3>Abonnement unseres Newsletter</h3>
                <p>
                    Wenn Sie auf unserer Vereinswebseite den Newsletter abonniert haben, verwenden
                    wir Ihre E-Mail-Adresse oder Informationen zu Social-Media-Konten, um Ihnen
                    regelmäßig den Newsletter zuzusenden und Sie mit Wissenswertem über den Verein
                    zu versorgen. Die Rechtsgrundlage für den Newsletter-Versand ist Ihre
                    Einwilligung (Artikel 6 Absatz 1 Satz 1 a) DSGVO). Die Einwilligung können Sie
                    jederzeit widerrufen, um den Newsletter nicht weiter zu bekommen. Dazu können
                    Sie unten in der Newsletter-Nachricht auf „abbestellen“ oder „unsubscribe“
                    klicken. Oder Sie schreiben uns an{" "}
                    <a href="mailto:mail@queer-augsburg.de">mail@queer-augsburg.de</a> oder per
                    Post. Die E-Mail-Adresse oder die Informationen zu Social-Media-Konten, die Sie
                    für den Versand des Newsletters angegeben haben, wird gelöscht, sobald Sie Ihre
                    Einwilligung in den Newsletter widerrufen, es sei denn, dass diese
                    E-Mail-Adresse auch für andere Kommunikation als zum Newletter-Versand zwischen
                    dem Verein und Ihnen verwendet wird.
                </p>
                <h2>Datenverarbeitung im Rahmen unserer Vereinsarbeit</h2>
                <h3>Mitgliederverwaltung</h3>
                <p>
                    Mitgliedsdaten (Rufnamen, Nachnamen, Namen im Personenstandsregister, Anreden,
                    genutzte Pronomen, Anschrift, Telefonnummern, E-Mail-Adressen,
                    Zahlungsinformationen, Informationen zu Social-Media-Konten, Informationen zur
                    Rechtsform) werden von den jeweiligen Funktionsträger*innen unseres Vereins nur
                    für die ihnen zugeordnete Aufgabenerfüllung verarbeitet. Im Einzelnen bedeutet
                    dies:
                </p>
                <ul>
                    <li>
                        Wenn der Vorstand oder der Senat Mitgliedsdaten benötigen, um ihre Aufgaben
                        zu erledigen, dürfen sie auf alle hierfür erforderlichen Mitgliedsdaten
                        zugreifen. Zu diesen Aufgaben gehören insbesondere die Aufnahme eines
                        Mitgliedes, die Planung, Durchführung und Bewerbung von Treffen, Workshops
                        und anderen Veranstaltungen und die Durchführung von
                        Mitgliederversammlungen.
                    </li>
                    <li>
                        Queer Augsburg ist sich der besonderen Tragweite der Veröffentlichung und
                        Verwendung von Deadnames bewusst. Der Umgang mit diesen wird auf ein
                        rechtlich erforderliches Minimum beschränkt.
                    </li>
                    <li>
                        Aktive Mitglieder, die nicht Teil des Vorstandes oder des Senats sind,
                        dürfen für die Planung und Durchführung von Treffen, Workshops und anderen
                        Veranstaltungen einfache Mitgliederdaten (z.B. Rufname, Nachname und
                        Telefonnummer) verwenden, sofern zuvor die (konkludente) Einwilligung
                        gegeben wurde.
                    </li>
                    <li>
                        Die finanzbeauftragte Person und von ihr explizit Bevollmächtigte
                        verarbeiten die Mitgliedsdaten, die für Spenden und die Kassenprüfung
                        relevant sind. Darunter können abhängig von der Zahlungsart Vorname,
                        Nachname, E-Mail, Telefonnummer, Anschrift und Zahlungsinformationen (z.B.
                        IBAN oder Kreditkartennummer) sowie ggf. Zugriff auf die
                        Lastschriftsverfahrensgenehmigung inklusive Unterschrift, sofern das
                        Mitglied dem Verein ein Lastschriftmandat erteilt hat, fallen.
                    </li>
                    <li>
                        Die transparenzbeauftragte Person hat als Hüterin des Vereins das besondere
                        satzungsmäßige Recht, Nachforschungen zu internen Vorgängen anzustellen.
                        Dafür darf sie alle nötigen Mitgliederdaten verarbeiten.
                    </li>
                    <li>
                        Die Digital- und Datenschutzbeauftragte und die mit der Vereinsverwaltung
                        beauftragte Person hat im Zuge des Datenbankmanagements und anderer
                        administrativer Aufgaben Zugriff auf alle Mitgliedsdaten.
                    </li>
                </ul>
                <p>
                    Zweck für die Verarbeitung der Mitgliedsdaten ist die Verfolgung des
                    Vereinszwecks und die -verwaltung. Rechtsgrundlage ist die Vereinsmitgliedschaft
                    (Artikel 6 Absatz 1 b) DSGVO).
                </p>
                <p>
                    Die Mitgliedsdaten werden für die Dauer der Mitgliedschaft gespeichert. Eine
                    Speicherung kann darüber hinaus erfolgen, wenn dies durch Gesetzgeber rechtlich
                    vorgesehen wurde oder für einen Vertragsabschluss oder eine Vertragserfüllung
                    erforderlich ist.
                </p>
                <br />
                <b>Technische Details</b>
                <p>
                    Deine Mitgliedsdaten sind an deine Anmelde-E-Mail-Adresse bzw. an den Zugang zu
                    dieser geknüpft. Solange du keinen zweiten Schritt bei der Anmeldung
                    eingerichtet hast (einen Passkey oder eine Authenticator-App), hat jeder mit
                    Zugang zu deiner E-Mail-Adresse Zugang zu deinen Daten (das unterscheidet sich
                    nicht von den allermeisten anderen Onlinediensten); danach braucht es dazu
                    außerdem deinen Passkey oder einen Code deiner Authenticator-App. Die
                    Bestätigung, dass du deine Mitgliedsdaten gespeichert hast, schicken wir an
                    deine Anmelde-E-Mail-Adresse, nicht an die E-Mail-Adresse im Formular. Die
                    Anmeldung läuft über unseren eigenen Server. Dafür speichern wir:
                </p>
                <ul>
                    <li>
                        deine Anmelde-E-Mail-Adresse, wann sie bestätigt wurde, wann dein Konto
                        angelegt wurde und wann du dich zuletzt angemeldet hast, und sobald du das
                        erste Mal einen Passkey einrichten möchtest, eine zufällige Kennung, unter
                        der deine Passkeys dein Konto kennen, solange dein Konto besteht;
                    </li>
                    <li>
                        zu jedem Anmeldelink die E-Mail-Adresse, für die er angefordert wurde, die
                        Seite, auf die er führt, wann er angefordert und benutzt wurde, wie oft der
                        zweite Schritt der Anmeldung damit nicht geklappt hat und wann er deshalb
                        ungültig wurde (nach 5 Fehlversuchen), und einen Hashwert der IP-Adresse,
                        von der er angefordert wurde (bei IPv6 nur der ersten 48 Bit), gebildet mit
                        einem Schlüssel, den nur der laufende Server kennt. Der Link gilt 10 Minuten
                        und nur einmal; den Link selbst speichern wir nur als Hashwert. Der Eintrag
                        wird einen Tag nach der Anforderung gelöscht;
                    </li>
                    <li>
                        zu jeder Anmeldung eine Sitzung mit einer zufälligen Kennung: wann du dich
                        angemeldet hast, ob die Sitzung den zweiten Schritt der Anmeldung gemacht
                        hat, mit einem Passkey (und mit welchem) oder mit der Authenticator-App, und
                        wann (auch durch das Einrichten eines Passkeys oder der Authenticator-App),
                        wann die Sitzung zuletzt benutzt wurde und wann sie abläuft. Dein Browser
                        erhält dafür das Cookie <code>__Host-qa_session</code>, von dem wir nur
                        einen Hashwert speichern. Eine Sitzung endet 30 Tage nach ihrer letzten
                        Benutzung, spätestens 90 Tage nach der Anmeldung, wenn du dich unter „Ich“
                        abmeldest („Abmelden“, „Überall abmelden“) oder sie dort bei deinen
                        Anmeldungen beendest, wenn der Passkey oder die Authenticator-App entfernt
                        wird, mit dem bzw. der sie den zweiten Schritt gemacht hat, und eine Sitzung
                        ohne zweiten Schritt, sobald dein Konto einen bekommt. 7 Tage nach ihrem
                        Ende wird sie gelöscht. Zu jeder Anmeldung speichern wir außerdem, mit
                        welchem Browser, welchem Betriebssystem und welcher Art von Gerät (Computer,
                        Smartphone oder Tablet) sie gemacht wurde. Das leiten wir bei der Anmeldung
                        aus der Kennung ab, die dein Browser mitschickt; die Kennung selbst und
                        deine IP-Adresse speichern wir dabei nicht. Du siehst diese Angaben unter
                        „Ich“ bei deinen Anmeldungen, damit du sie wiedererkennen und einzeln
                        beenden kannst. Sie werden mit der Sitzung gelöscht;
                    </li>
                    <li>
                        zu jedem Passkey seinen öffentlichen Schlüssel mit den technischen Angaben,
                        die zur Prüfung des zweiten Schritts einer Anmeldung nötig sind, den Namen,
                        den du ihm gibst, und wann er eingerichtet und zuletzt benutzt wurde, bis du
                        ihn löschst oder der Vorstand ihn entfernt. Fingerabdruck, Gesicht oder PIN
                        verlassen dein Gerät nie. Dein Gerät bzw. Passwort-Manager speichert deine
                        Anmelde-E-Mail-Adresse als Namen des Passkeys; synchronisiert dein Anbieter
                        Passkeys (z. B. Apple, Google, Microsoft), liegt sie auch dort;
                    </li>
                    <li>
                        zu deiner Authenticator-App, wenn du eine einrichtest, ihren geheimen
                        Schlüssel (TOTP nach RFC 6238), aus dem sie und unser Server die Codes
                        berechnen. Er liegt in der Datenbank ohne weitere Verschlüsselung. Dazu
                        speichern wir, wann du sie eingerichtet und mit einem Code bestätigt hast,
                        den Zeitabschnitt des zuletzt angenommenen Codes (damit jeder Code nur
                        einmal gilt) und wie viele falsche Codes seit wann eingegeben wurden: Nach
                        10 falschen Codes innerhalb von 24 Stunden nehmen wir bis zum Ende dieser 24
                        Stunden keinen Code an. Das alles wird gelöscht, wenn du die
                        Authenticator-App entfernst, der Vorstand sie entfernt oder dein Konto
                        gelöscht wird; eine Einrichtung, die nicht innerhalb von 15 Minuten mit
                        einem Code bestätigt wird, schon nach diesen 15 Minuten;
                    </li>
                    <li>
                        zu jedem Hinzufügen und Entfernen eines Passkeys seinen Namen und den
                        Zeitpunkt, ebenso den Zeitpunkt, wenn eine Authenticator-App eingerichtet
                        oder entfernt wird, wenn der Vorstand den zweiten Schritt der Anmeldung
                        entfernt und wenn die Codes deiner Authenticator-App nach zu vielen falschen
                        gesperrt werden, und wenn deine Anmelde-E-Mail-Adresse geändert wird, die
                        bisherige Adresse und den Zeitpunkt, um dir darüber eine E-Mail zu schicken,
                        bei einer geänderten Anmelde-E-Mail-Adresse an die bisherige: höchstens eine
                        je Adresse alle 10 Minuten (sofort aber, wenn dein Konto damit zum ersten
                        Mal einen zweiten Schritt bekommt oder die Codes deiner Authenticator-App
                        gesperrt werden), was sich dazwischen ändert, steht gesammelt in der
                        nächsten. Beim Hinzufügen eines Passkeys und beim Einrichten einer
                        Authenticator-App speichern wir außerdem, ob dein Konto damit zum ersten Mal
                        einen zweiten Schritt bei der Anmeldung bekommen hat. Der Eintrag wird einen
                        Tag nach dieser E-Mail gelöscht, auch wenn du den Passkey schon gelöscht
                        hast. Lässt sich die E-Mail nicht verschicken, wird der Eintrag ohne E-Mail
                        einen Tag nach der Änderung gelöscht;
                    </li>
                    <li>
                        während des zweiten Schritts einer Anmeldung mit einem Passkey und beim
                        Einrichten eines Passkeys eine Prüfaufgabe, beim zweiten Schritt mit einem
                        Verweis auf den Anmeldelink, zu dem sie gehört. Sie läuft nach 6 Minuten ab
                        und wird spätestens eine Minute danach gelöscht.
                    </li>
                </ul>
                <p>
                    Wo oben steht, dass ein Eintrag nach einer Frist gelöscht wird, geschieht das
                    spätestens eine Stunde nach ihrem Ende (bei den Prüfaufgaben wie angegeben); war
                    der Server da nicht in Betrieb, sobald er wieder läuft.
                </p>
                <p>
                    Ein Konto legt der Server an, sobald jemand zum ersten Mal einen Anmeldelink für
                    eine E-Mail-Adresse benutzt, für die es noch keines gibt, auch ohne
                    Mitgliedschaft. Rechtsgrundlage dafür und für die Einträge oben, soweit im
                    Folgenden nichts anderes steht, ist die Nutzung unserer Webseite, um die du mit
                    dem Anmeldelink bittest (Artikel 6 Absatz 1 b) DSGVO). Ein Konto ohne
                    Mitgliedschaft löschen wir auf Anfrage an{" "}
                    <a href="mailto:mail@queer-augsburg.de">mail@queer-augsburg.de</a>, mit allen
                    oben genannten Einträgen zu diesem Konto und zu seiner Anmelde-E-Mail-Adresse.
                </p>
                <p>
                    Um zu viele Anmeldeversuche abzuwehren, zählt der Server die Versuche jeder
                    IP-Adresse (bei IPv6 nur der ersten 64 Bit) pro Minute im Arbeitsspeicher, nicht
                    in der Datenbank. Ebenso zählt er beim Speichern deiner Mitgliedsdaten die
                    Bestätigungs-E-Mails jeder IP-Adresse (bei IPv6 nur der ersten 64 Bit) und jedes
                    Kontos pro Stunde. Eine Adresse oder ein Konto vergisst er spätestens eine
                    Minute, nachdem die gezählten Versuche bzw. E-Mails wieder voll zur Verfügung
                    stehen. Diese Begrenzungen und die Einträge zu Anmeldelinks dienen der Abwehr
                    von Missbrauch, etwa dem massenhaften Versand von Anmeldelinks an fremde
                    Adressen. Rechtsgrundlage dafür ist unser berechtigtes Interesse an einem
                    sicheren Betrieb der Anmeldung und des Mitgliederbereichs (Artikel 6 Absatz 1
                    Satz 1 f) DSGVO).
                </p>
                <p>
                    Die Angaben zum Gerät einer Anmeldung, die Sperre der Codes deiner
                    Authenticator-App und die Hinweis-E-Mails über Änderungen an deiner Anmeldung
                    und über eine solche Sperre samt den Einträgen dafür dienen der Sicherheit
                    deines Kontos, damit du eine Anmeldung, die nicht von dir ist, erkennen und
                    beenden kannst, deine Codes nicht durch Ausprobieren erraten werden können und
                    du von Änderungen und einer Sperre erfährst, die du nicht selbst verursacht
                    hast. Rechtsgrundlage dafür ist ebenfalls unser berechtigtes Interesse an einem
                    sicheren Betrieb der Anmeldung und des Mitgliederbereichs (Artikel 6 Absatz 1
                    Satz 1 f) DSGVO).
                </p>
                <p>
                    Die E-Mails der Anmeldung (Anmeldelinks und Hinweise), die Bestätigungen zu
                    deinen Mitgliedsdaten und alle weiteren E-Mails an Mitglieder verschickt unser
                    Server über den Mailserver mx.vindelicum.eu, betrieben von Paul Colin Hennig
                    (firstdorsal – IT-Dienstleistungen, Mundingstraße 2, 86159 Augsburg). Er erhält
                    dafür die Empfängeradresse und den Inhalt der E-Mail.
                </p>
                <p>
                    Eine Sicherungskopie der gesamten Datenbank, also auch aller oben genannten
                    Einträge, wird einmal pro Woche verschlüsselt bei Amazon Web Services in
                    Frankfurt am Main gespeichert. Weitere Sicherungskopien des Servers, die auch
                    die Datenbank enthalten, liegen auf verschlüsselten Datenträgern der Person, die
                    unseren Server betreibt. Die Löschfristen oben und Löschungen auf Anfrage gelten
                    für die laufende Datenbank; in den Sicherungskopien bleiben gelöschte Daten
                    weiter erhalten, eine feste Löschfrist gibt es für sie derzeit nicht.
                    {/* No period until the owner sets one and every copy keeps to it
                        (deployment/README.md "Backups off-host"). */}
                </p>
                <h3>Fotos bei Veranstaltungen</h3>
                <p>
                    Fotos über unser Vereinsgeschehen können zum Zweck der Außendarstellung auf
                    unserer Webseite veröffentlicht werden. Für die Veröffentlichung folgender Fotos
                    von Erwachsenen auf unserer Webseite ist die Rechtsgrundlage das nachfolgend
                    beschriebene berechtigte Interesse unseres Vereins nach Artikel 6 Absatz 1 Satz
                    1 f) DSGVO:
                </p>
                <ul>
                    <li>
                        Fotos von Funktionsträgern des Vereins aufgrund unseres berechtigten
                        Interesses, über den Vereinsaufbau- und die Arbeitsweise zu informieren,
                    </li>
                    <li>
                        Fotos mit Bezug zu Veranstaltungen des Vereins aufgrund unseres berechtigten
                        Interesses, über das Geschehen zu berichten,
                    </li>
                    <li>
                        Fotos vom Publikum oder sonstigen passiven Beteiligten der Veranstaltung
                        oder Fotos, auf denen die Personen nur als Beiwerk erscheinen, aufgrund
                        unseres berechtigten Interesses, über die Veranstaltung und deren Erfolg zu
                        berichten.
                    </li>
                </ul>
                <p>
                    Sie haben die Möglichkeit, der Verwendung eines solchen Fotos, auf dem Sie zu
                    sehen sind, gemäß Artikel 21 Absatz 1 DSGVO zu widersprechen. Das Foto wird dann
                    umgehend gelöscht, wenn nicht im Ausnahmefall zwingende schutzwürdige Gründe
                    überwiegen.
                </p>
                <p>
                    Andere Fotos, auf denen eine erwachsene Person (Vereinsmitglied oder aus dem
                    Publikum) im Mittelpunkt steht oder gezielt nur diese Person fotografiert wurde,
                    veröffentlichen wir nur mit der Einwilligung dieser Person (Artikel 6 Absatz 1
                    Satz 1 a) DSGVO). Diese Einwilligung kann jederzeit für die Zukunft widerrufen
                    werden.
                </p>
                <h2>Betroffenenrechte</h2>
                <p>
                    Wenn wir personenbezogene Daten von Ihnen verarbeiten, haben Sie folgende
                    Betroffenenrechte:
                </p>
                <ul>
                    <li>ein Recht auf Auskunft über die verarbeiteten Daten und auf Kopie,</li>
                    <li>ein Berichtigungsrecht, wenn wir falsche Daten über Sie verarbeiten,</li>
                    <li>
                        ein Recht auf Löschung, es sei denn, dass noch Ausnahmen greifen, warum wir
                        die Daten noch speichern, also zum Beispiel Aufbewahrungspflichten oder
                        Verjährungsfristen
                    </li>
                    <li>ein Recht auf Einschränkung der Verarbeitung,</li>
                    <li>
                        ein jederzeitiges Recht, Einwilligungen in die Datenverarbeitung zu
                        widerrufen,
                    </li>
                    <li>
                        ein Widerspruchsrecht gegen eine Verarbeitung im öffentlichen oder bei
                        berechtigtem Interesse,
                    </li>
                    <li>ein Recht auf Datenübertragbarkeit,</li>
                    <li>
                        ein Beschwerderecht bei einer Datenschutz-Aufsichtsbehörde, wenn Sie finden,
                        dass wir Ihre Daten nicht ordnungsgemäß verarbeiten. Für unseren Verein ist
                        das Bayerische Landesamt für Datenschutzaufsicht zuständig. Wenn Sie sich in
                        einem anderen Bundesland oder nicht in Deutschland aufhalten, können Sie
                        sich aber auch an die dortige Datenschutzbehörde wenden.
                    </li>
                </ul>
            </div>
        );
    };
}
