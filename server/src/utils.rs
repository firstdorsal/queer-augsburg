use crate::{config::MailConfig, types::EmailAttachment};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use lettre::{
    message::{header, Attachment, Mailbox, MessageBuilder, MultiPart, SinglePart},
    transport::smtp::authentication::Credentials,
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
};
use std::time::Duration;
use tokio::sync::Semaphore;

/// The server's mail submission to the relay of the `mail:` block, built once by `main` and
/// shared by every mail: SMTPS (implicit TLS, port 465) to `mail.smtpServer`, its certificate
/// checked against the webpki roots, a connection of its own per mail. The login's mails
/// (links, account notices: [`Self::send_login`]) and all other mails ([`Self::send`],
/// [`Self::send_with_attachments`]) each have `mail.concurrentSends` connections of their own:
/// any account can have the server send other mails (its member data), and those must never
/// keep the login's mails waiting. Each send, its wait for a free connection included, ends
/// within `mail.timeoutSeconds`: one that runs out of time is cancelled, its connection
/// closed, and fails with [`MailTimedOut`].
pub struct SmtpMail {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    reply_to: Mailbox,
    user_agent: String,
    connections: Semaphore,
    login_connections: Semaphore,
    timeout: Duration,
}

/// The recipient of a mail as [`SmtpMail`] addresses it. The login checks its addresses with
/// this too (`auth::email::parse_login_email`), so it takes none the transport then refuses.
pub fn mailbox_of(recipient: &str) -> Result<Mailbox, lettre::address::AddressError> {
    recipient.parse()
}

/// A mail that did not go out within `mail.timeoutSeconds`.
#[derive(Debug, thiserror::Error)]
#[error("the mail did not go out within {0:?}")]
pub struct MailTimedOut(pub Duration);

impl SmtpMail {
    /// Checks the addresses of the config; connects to nothing.
    pub fn new(config: &MailConfig) -> anyhow::Result<Self> {
        Self::with_transport(
            config,
            AsyncSmtpTransport::<Tokio1Executor>::relay(&config.smtp_server)?,
        )
    }

    fn with_transport(
        config: &MailConfig,
        transport: lettre::transport::smtp::AsyncSmtpTransportBuilder,
    ) -> anyhow::Result<Self> {
        let timeout = Duration::from_secs(config.timeout_seconds);
        Ok(Self {
            transport: transport
                .credentials(Credentials::new(
                    config.username.clone(),
                    config.password.clone(),
                ))
                // `deliver` bounds the whole send, connection and TLS included.
                .timeout(None)
                .build(),
            from: format!("{} <{}>", config.from_name, config.from_address).parse()?,
            reply_to: config.reply_to.parse()?,
            user_agent: config.user_agent.clone(),
            connections: Semaphore::new(usize::try_from(config.concurrent_sends.get())?),
            login_connections: Semaphore::new(usize::try_from(config.concurrent_sends.get())?),
            timeout,
        })
    }

    /// A mail with a text and an HTML part.
    pub async fn send(
        &self,
        recipient: &str,
        subject: &str,
        body_text: String,
        body_html: String,
    ) -> anyhow::Result<()> {
        let email = self.text_and_html(recipient, subject, body_text, body_html)?;
        self.deliver(email, &self.connections).await
    }

    /// A mail of the login, with a text and an HTML part, over the login's own connections.
    pub async fn send_login(
        &self,
        recipient: &str,
        subject: &str,
        body_text: String,
        body_html: String,
    ) -> anyhow::Result<()> {
        let email = self.text_and_html(recipient, subject, body_text, body_html)?;
        self.deliver(email, &self.login_connections).await
    }

    fn text_and_html(
        &self,
        recipient: &str,
        subject: &str,
        body_text: String,
        body_html: String,
    ) -> anyhow::Result<Message> {
        Ok(self.message(recipient, subject, None)?.multipart(
            MultiPart::alternative()
                .singlepart(
                    SinglePart::builder()
                        .header(header::ContentType::TEXT_PLAIN)
                        .body(body_text),
                )
                .singlepart(
                    SinglePart::builder()
                        .header(header::ContentType::TEXT_HTML)
                        .body(body_html),
                ),
        )?)
    }

    /// A text mail with attachments; `reply_to` instead of the config's `mail.replyTo`.
    pub async fn send_with_attachments(
        &self,
        recipient: &str,
        subject: &str,
        body_text: String,
        attachments: &[EmailAttachment],
        reply_to: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut multipart = MultiPart::mixed().singlepart(
            SinglePart::builder()
                .header(header::ContentType::TEXT_PLAIN)
                .body(body_text),
        );
        for attachment in attachments {
            let data = BASE64.decode(&attachment.data)?;
            let content_type: header::ContentType = attachment.content_type.parse()?;
            multipart = multipart
                .singlepart(Attachment::new(attachment.filename.clone()).body(data, content_type));
        }
        let email = self
            .message(recipient, subject, reply_to)?
            .multipart(multipart)?;
        self.deliver(email, &self.connections).await
    }

    fn message(
        &self,
        recipient: &str,
        subject: &str,
        reply_to: Option<&str>,
    ) -> anyhow::Result<MessageBuilder> {
        let reply_to = match reply_to {
            Some(address) => address.parse()?,
            None => self.reply_to.clone(),
        };
        Ok(Message::builder()
            .from(self.from.clone())
            .to(mailbox_of(recipient)?)
            .reply_to(reply_to)
            .user_agent(self.user_agent.clone())
            .subject(subject))
    }

    async fn deliver(&self, email: Message, connections: &Semaphore) -> anyhow::Result<()> {
        let send = async {
            // Never closed: a permit is always granted in the end.
            let _connection = connections.acquire().await?;
            self.transport.send(email).await?;
            anyhow::Ok(())
        };
        tokio::time::timeout(self.timeout, send)
            .await
            .map_err(|_| MailTimedOut(self.timeout))?
    }
}

#[cfg(any(test, feature = "test-support"))]
impl SmtpMail {
    /// [`Self::new`], but to `mail.smtpServer` on `port` instead of 465: for a test's own
    /// listener.
    pub fn with_port(config: &MailConfig, port: u16) -> anyhow::Result<Self> {
        Self::with_transport(
            config,
            AsyncSmtpTransport::<Tokio1Executor>::relay(&config.smtp_server)?.port(port),
        )
    }

    /// The connections free for mails outside the login.
    pub fn free_connections(&self) -> usize {
        self.connections.available_permits()
    }

    /// The connections free for the login's mails.
    pub fn free_login_connections(&self) -> usize {
        self.login_connections.available_permits()
    }
}

/// `count` distinct ids from `generate` that are not in `taken`.
pub fn fresh_ids(
    count: usize,
    taken: &std::collections::HashSet<String>,
    mut generate: impl FnMut() -> String,
) -> Vec<String> {
    let mut ids = std::collections::HashSet::new();
    let mut ordered = Vec::with_capacity(count);
    while ordered.len() < count {
        let id = generate();
        if !taken.contains(&id) && ids.insert(id.clone()) {
            ordered.push(id);
        }
    }
    ordered
}

pub fn generate_id(len: usize) -> String {
    use rand::Rng;
    const CHARSET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut rng = rand::thread_rng();

    (0..len)
        .map(|_| {
            let idx = rng.gen_range(0..CHARSET.len());
            CHARSET[idx] as char
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    use std::num::NonZeroU32;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::sync::Notify;
    use tokio_rustls::rustls;

    impl SmtpMail {
        /// To `mail.smtpServer` on `port`, SMTPS like [`SmtpMail::new`], also trusting the test
        /// CA `root_pem`.
        fn with_test_root(config: &MailConfig, port: u16, root_pem: &str) -> anyhow::Result<Self> {
            use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
            let tls = TlsParameters::builder(config.smtp_server.clone())
                .add_root_certificate(Certificate::from_pem(root_pem.as_bytes())?)
                .build_rustls()?;
            Self::with_transport(
                config,
                AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.smtp_server)
                    .port(port)
                    .tls(Tls::Wrapper(tls)),
            )
        }
    }

    fn config(timeout_seconds: u64, concurrent_sends: u32) -> MailConfig {
        MailConfig {
            username: "no-reply@example.org".to_string(),
            password: "geheim".to_string(),
            smtp_server: "localhost".to_string(),
            from_name: "Queer Augsburg".to_string(),
            from_address: "no-reply@example.org".to_string(),
            user_agent: "qa-test".to_string(),
            reply_to: "vorstand@example.org".to_string(),
            timeout_seconds,
            concurrent_sends: NonZeroU32::new(concurrent_sends).unwrap(),
        }
    }

    /// A test CA, and a certificate for `localhost` it signed.
    struct TestCa {
        root_pem: String,
        server: Arc<rustls::ServerConfig>,
    }

    fn test_ca() -> TestCa {
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = rcgen::CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();
        let leaf_key = rcgen::KeyPair::generate().unwrap();
        let leaf = rcgen::CertificateParams::new(vec!["localhost".to_string()])
            .unwrap()
            .signed_by(&leaf_key, &ca)
            .unwrap();
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            rustls::pki_types::PrivateKeyDer::try_from(leaf_key.serialize_der()).unwrap(),
        )
        .unwrap();
        TestCa {
            root_pem: ca.pem(),
            server: Arc::new(server),
        }
    }

    /// An SMTPS server for one mail: TLS with `ca`'s certificate, then the commands of a
    /// submission, each answered as mailcow does. Returns the lines the client sent.
    async fn smtps_server(listener: TcpListener, ca: &TestCa) -> Vec<String> {
        let (tcp, _) = listener.accept().await.unwrap();
        smtps_session(tcp, ca).await
    }

    /// [`smtps_server`] on a connection it accepted.
    async fn smtps_session(tcp: tokio::net::TcpStream, ca: &TestCa) -> Vec<String> {
        let tls = tokio_rustls::TlsAcceptor::from(ca.server.clone())
            .accept(tcp)
            .await
            .unwrap();
        let (read, mut write) = tokio::io::split(tls);
        let mut lines = BufReader::new(read).lines();
        let mut received = Vec::new();
        write.write_all(b"220 localhost ESMTP\r\n").await.unwrap();
        let mut in_data = false;
        while let Some(line) = lines.next_line().await.unwrap() {
            received.push(line.clone());
            let answer: &[u8] = if in_data {
                if line != "." {
                    continue;
                }
                in_data = false;
                b"250 2.0.0 queued\r\n"
            } else if line.starts_with("EHLO") {
                b"250-localhost\r\n250 AUTH PLAIN LOGIN\r\n"
            } else if line.starts_with("AUTH PLAIN") {
                b"235 2.7.0 authenticated\r\n"
            } else if line.starts_with("MAIL FROM") || line.starts_with("RCPT TO") {
                b"250 2.1.0 ok\r\n"
            } else if line == "DATA" {
                in_data = true;
                b"354 go ahead\r\n"
            } else if line == "QUIT" {
                write.write_all(b"221 2.0.0 bye\r\n").await.unwrap();
                break;
            } else {
                b"502 5.5.2 unknown\r\n"
            };
            write.write_all(answer).await.unwrap();
        }
        received
    }

    async fn relay_socket() -> (TcpListener, u16) {
        let listener = TcpListener::bind("[::1]:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    /// A mail goes out over TLS checked against the configured roots, logged in with the
    /// config's credentials, from, to and with the headers of the config.
    #[tokio::test]
    async fn a_mail_goes_out_over_tls_with_the_configs_login_and_headers() {
        let ca = test_ca();
        let (listener, port) = relay_socket().await;
        let mail = SmtpMail::with_test_root(&config(10, 2), port, &ca.root_pem).unwrap();
        let (received, sent) = tokio::join!(
            smtps_server(listener, &ca),
            mail.send(
                "anna@example.org",
                "Betreff",
                "Hallo Text".to_string(),
                "<p>Hallo HTML</p>".to_string(),
            )
        );
        sent.unwrap();
        let plain = BASE64.encode("\0no-reply@example.org\0geheim");
        assert!(
            received.contains(&format!("AUTH PLAIN {plain}")),
            "{received:#?}"
        );
        assert!(received.contains(&"MAIL FROM:<no-reply@example.org>".to_string()));
        assert!(received.contains(&"RCPT TO:<anna@example.org>".to_string()));
        for header in [
            "From: \"Queer Augsburg\" <no-reply@example.org>",
            "Reply-To: vorstand@example.org",
            "To: anna@example.org",
            "Subject: Betreff",
            "User-Agent: qa-test",
            "Hallo Text",
            "<p>Hallo HTML</p>",
        ] {
            assert!(
                received.iter().any(|line| line == header),
                "{header}: {received:#?}"
            );
        }
        assert_eq!(mail.free_connections(), 2);

        // Attachments, and a reply address of their own.
        let (listener, port) = relay_socket().await;
        let mail = SmtpMail::with_test_root(&config(10, 2), port, &ca.root_pem).unwrap();
        let attachment = EmailAttachment {
            filename: "a.txt".to_string(),
            content_type: "text/plain".to_string(),
            data: BASE64.encode("Anhang"),
        };
        let attachments = [attachment];
        let (received, sent) = tokio::join!(
            smtps_server(listener, &ca),
            mail.send_with_attachments(
                "anna@example.org",
                "Rundmail",
                "Text".to_string(),
                &attachments,
                Some("antwort@example.org"),
            )
        );
        sent.unwrap();
        assert!(received.contains(&"Reply-To: antwort@example.org".to_string()));
        assert!(received
            .iter()
            .any(|line| line.contains("filename=\"a.txt\"")));
    }

    /// The relay's certificate must be signed by a trusted root: a server whose CA is not one
    /// gets no mail.
    #[tokio::test]
    async fn a_relay_with_a_certificate_of_another_ca_gets_nothing() {
        let (trusted, other) = (test_ca(), test_ca());
        let (listener, port) = relay_socket().await;
        let mail = SmtpMail::with_test_root(&config(10, 1), port, &trusted.root_pem).unwrap();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            tokio_rustls::TlsAcceptor::from(other.server.clone())
                .accept(tcp)
                .await
                .is_ok()
        });
        let error = mail
            .send("anna@example.org", "s", "t".to_string(), "h".to_string())
            .await
            .unwrap_err();
        assert!(
            error.is::<lettre::transport::smtp::Error>()
                && format!("{error:#}").contains("invalid peer certificate"),
            "{error:#}"
        );
        assert!(!server.await.unwrap(), "the handshake failed");
    }

    /// A relay that takes the connection and never answers: the send is cancelled at its
    /// timeout and fails as timed out. Meanwhile the runtime, one thread here, runs other
    /// tasks.
    #[tokio::test]
    async fn a_relay_that_never_answers_ends_the_send_at_its_timeout() {
        let (listener, port) = relay_socket().await;
        let silent = tokio::spawn(async move {
            let (mut connection, _) = listener.accept().await.unwrap();
            // Reads the client's TLS hello and answers nothing, until the client closes it.
            let mut buffer = [0u8; 1024];
            while tokio::io::AsyncReadExt::read(&mut connection, &mut buffer)
                .await
                .is_ok_and(|read| read > 0)
            {}
        });
        let mail = SmtpMail::with_test_root(&config(1, 1), port, &test_ca().root_pem).unwrap();
        let started = std::time::Instant::now();
        let ticks = Arc::new(Mutex::new(0u32));
        let ticker = {
            let ticks = ticks.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    *ticks.lock().unwrap() += 1;
                }
            })
        };
        let error = tokio::time::timeout(
            Duration::from_secs(10),
            mail.send("anna@example.org", "s", "t".to_string(), "h".to_string()),
        )
        .await
        .expect("the send ends by itself")
        .unwrap_err();
        let took = started.elapsed();
        ticker.abort();
        assert!(error.is::<MailTimedOut>(), "{error:#}");
        assert!(
            (Duration::from_secs(1)..Duration::from_secs(5)).contains(&took),
            "{took:?}"
        );
        assert!(
            *ticks.lock().unwrap() >= 10,
            "the runtime ran other tasks meanwhile"
        );
        // The cancelled send closed its connection.
        silent.await.unwrap();
        assert_eq!(mail.free_connections(), 1);
    }

    /// A mail that waits for a free connection ends at its timeout too: the wait is part of
    /// the time a send may take. One connection, taken by a mail to a relay that never
    /// answers; a second mail started with it is over when the first is, not a timeout later.
    /// On a clock that moves only when both wait, so the times are exact.
    #[tokio::test(start_paused = true)]
    async fn a_mail_waiting_for_a_free_connection_ends_at_its_timeout_too() {
        // Bound and never accepted from: the connection opens and nothing answers.
        let (_listener, port) = relay_socket().await;
        let mail = SmtpMail::with_test_root(&config(1, 1), port, &test_ca().root_pem).unwrap();
        let started = tokio::time::Instant::now();
        let send = || async {
            let sent = mail
                .send("anna@example.org", "s", "t".to_string(), "h".to_string())
                .await;
            (sent, started.elapsed())
        };
        let ((first, first_took), (second, second_took)) = tokio::join!(send(), send());
        for (sent, took) in [(first, first_took), (second, second_took)] {
            let error = sent.unwrap_err();
            assert!(error.is::<MailTimedOut>(), "{error:#}");
            assert_eq!(took, Duration::from_secs(1));
        }
        assert_eq!(mail.free_connections(), 1);
    }

    /// The login takes no address the transport refuses, and the transport addresses a mail
    /// to every address the login takes: both read a recipient with [`mailbox_of`].
    #[tokio::test]
    async fn the_transport_addresses_what_the_login_takes_and_nothing_it_refuses() {
        use crate::auth::email::parse_login_email;
        let mail = SmtpMail::new(&config(10, 1)).unwrap();
        let message = |to: &str| mail.text_and_html(to, "s", "t".to_string(), "h".to_string());
        for address in [
            "anna@example.org",
            "anna+qa@example.org",
            "jörg@bücher.example",
        ] {
            assert_eq!(parse_login_email(address).as_deref(), Some(address));
            let message = message(address).unwrap();
            assert_eq!(
                message.envelope().to()[0].to_string(),
                address,
                "the envelope names it"
            );
        }
        // A quoted local part goes into the envelope as it is spelled, not as the address
        // without the quotes; the login refuses it all the same.
        for address in ["\"a b\"@example.org", "\"anna\"@example.org"] {
            assert_eq!(parse_login_email(address), None, "{address}");
            let message = message(address).unwrap();
            assert_eq!(
                message.envelope().to()[0].to_string(),
                address,
                "the envelope names it"
            );
        }
        // IP addresses in place of a domain: the transport sends to them (bracketed and bare
        // IPv6 since lettre 0.11.26), the login refuses them all the same; a literal that
        // names no IP address the transport refuses too.
        for address in [
            "a@[127.0.0.1]",
            "a@[IPv6:::1]",
            "a@192.0.2.1",
            "a@2001:db8::1",
        ] {
            assert_eq!(parse_login_email(address), None, "{address}");
            let message = message(address).unwrap();
            assert_eq!(
                message.envelope().to()[0].to_string(),
                address,
                "the envelope names it"
            );
        }
        for address in ["a@[example]", "a@[999.0.0.1]"] {
            assert_eq!(parse_login_email(address), None, "{address}");
            let error = message(address).unwrap_err();
            assert!(
                error.is::<lettre::address::AddressError>(),
                "{address}: {error:#}"
            );
        }
    }

    /// A relay that holds every connection: no more mails than `concurrentSends` are on their
    /// way at once, the others wait for a free connection.
    #[tokio::test]
    async fn at_most_the_configured_number_of_mails_are_sent_at_once() {
        struct Relay {
            held: Mutex<Vec<tokio::net::TcpStream>>,
            accepted: Mutex<usize>,
            open: Mutex<(usize, usize)>,
            arrived: Notify,
            released: Mutex<bool>,
        }
        let (listener, port) = relay_socket().await;
        let relay = Arc::new(Relay {
            held: Mutex::default(),
            accepted: Mutex::default(),
            open: Mutex::default(),
            arrived: Notify::new(),
            released: Mutex::default(),
        });
        let server = {
            let relay = relay.clone();
            tokio::spawn(async move {
                loop {
                    let (connection, _) = listener.accept().await.unwrap();
                    *relay.accepted.lock().unwrap() += 1;
                    {
                        let mut open = relay.open.lock().unwrap();
                        open.0 += 1;
                        open.1 = open.1.max(open.0);
                    }
                    if *relay.released.lock().unwrap() {
                        relay.open.lock().unwrap().0 -= 1;
                        drop(connection);
                    } else {
                        relay.held.lock().unwrap().push(connection);
                    }
                    relay.arrived.notify_one();
                }
            })
        };
        let mail =
            Arc::new(SmtpMail::with_test_root(&config(30, 2), port, &test_ca().root_pem).unwrap());
        let sends: Vec<_> = (0..5)
            .map(|i| {
                let mail = mail.clone();
                tokio::spawn(async move {
                    mail.send(
                        &format!("m{i}@example.org"),
                        "s",
                        "t".to_string(),
                        "h".to_string(),
                    )
                    .await
                })
            })
            .collect();
        while *relay.accepted.lock().unwrap() < 2 {
            relay.arrived.notified().await;
        }
        assert_eq!(mail.free_connections(), 0, "both connections are taken");
        // The relay lets go: the held two fail, and the waiting three go one after the other.
        {
            *relay.released.lock().unwrap() = true;
            let held = std::mem::take(&mut *relay.held.lock().unwrap());
            relay.open.lock().unwrap().0 -= held.len();
        }
        for send in sends {
            assert!(
                send.await.unwrap().is_err(),
                "the relay closes every connection"
            );
        }
        server.abort();
        assert_eq!(*relay.accepted.lock().unwrap(), 5);
        assert_eq!(relay.open.lock().unwrap().1, 2, "at most two at once");
        assert_eq!(mail.free_connections(), 2);
    }

    /// Member-data mails holding every one of their connections, and more of them waiting,
    /// keep no login mail waiting: the server's login mailer has connections of its own, and
    /// its mail goes out at once. Both mailers as the server makes them (`SmtpMailers`).
    #[tokio::test]
    async fn member_mails_on_every_connection_keep_no_login_mail_waiting() {
        use crate::auth::mail::{Mail, SmtpMailers};
        let ca = Arc::new(test_ca());
        let (listener, port) = relay_socket().await;
        let held = Arc::new(Mutex::new(Vec::new()));
        let (login_mail, received) = tokio::sync::oneshot::channel();
        let relay = {
            let (ca, held) = (ca.clone(), held.clone());
            tokio::spawn(async move {
                // The member mails' two connections are held without a word.
                for _ in 0..2 {
                    let (tcp, _) = listener.accept().await.unwrap();
                    held.lock().unwrap().push(tcp);
                }
                let (tcp, _) = listener.accept().await.unwrap();
                login_mail.send(smtps_session(tcp, &ca).await).unwrap();
            })
        };
        let mail = Arc::new(SmtpMail::with_test_root(&config(5, 2), port, &ca.root_pem).unwrap());
        let mailers = SmtpMailers::new(mail.clone());
        let others: Vec<_> = (0..6)
            .map(|i| {
                tokio::spawn(mailers.member.send(Mail {
                    to: format!("m{i}@example.org"),
                    subject: "Deine Mitgliedsdaten".to_string(),
                    text: "t".to_string(),
                    html: "h".to_string(),
                }))
            })
            .collect();
        // A connection is taken before it is opened, so both held ones are taken.
        while held.lock().unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(mail.free_connections(), 0, "the member mails hold theirs");
        assert_eq!(mail.free_login_connections(), 2, "and none of the login's");
        mailers
            .login
            .send(Mail {
                to: "anna@example.org".to_string(),
                subject: "Dein Anmeldelink".to_string(),
                text: "t".to_string(),
                html: "h".to_string(),
            })
            .await
            .expect("the login mail goes out");
        let received = received.await.unwrap();
        assert!(received.contains(&"RCPT TO:<anna@example.org>".to_string()));
        assert!(
            others.iter().all(|other| !other.is_finished()),
            "the member mails still wait"
        );
        for other in others {
            other.abort();
        }
        relay.await.unwrap();
    }

    #[test]
    fn fresh_ids_skips_taken_and_duplicate_ids() {
        let mut sequence = ["a", "b", "a", "c", "d"].into_iter().map(str::to_string);
        let taken = HashSet::from(["b".to_string()]);
        let ids = fresh_ids(3, &taken, || sequence.next().unwrap());
        assert_eq!(ids, ["a", "c", "d"]);
    }

    #[test]
    fn fresh_ids_with_real_generator_are_distinct() {
        let ids = fresh_ids(50, &HashSet::new(), || generate_id(5));
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 50);
        assert!(ids.iter().all(|id| id.len() == 5));
    }
}
