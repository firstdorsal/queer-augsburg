# 0. BUILD STAGE
FROM clux/muslrust:stable AS build
# build deps
USER root
RUN apt-get update && apt-get install upx -y

COPY Cargo.toml Cargo.lock ./
# Only the build configuration: audit.toml configures cargo-audit and changes no build.
COPY .cargo/config.toml .cargo/config.toml
# Stub lib and bin, so that this layer compiles only the locked dependencies and stays cached
# until they change. New targets in Cargo.toml need a stub here too.
RUN mkdir -p src/bin && echo 'fn main() {}' > src/main.rs && touch src/lib.rs \
    && echo 'fn main() {}' > src/bin/migrate-from-mongo.rs \
    && echo 'fn main() {}' > src/bin/anonymize-dump.rs \
    && echo 'fn main() {}' > src/bin/import-login-emails.rs \
    && echo 'fn main() {}' > src/bin/change-login-email.rs \
    && cargo build --release --locked --bin main --bin change-login-email \
    && rm -rf src
# build
COPY --chown=root:root src src
# The schema is embedded (`sqlx::migrate!`) and the queries are checked against the
# committed cache: there is no database in the image build.
COPY --chown=root:root migrations-sql migrations-sql
COPY --chown=root:root .sqlx .sqlx
ENV SQLX_OFFLINE=true
# Cargo compares modification times, and the copied sources can be older than the stubs,
# which would leave the stub binary in place.
RUN find src -name '*.rs' -exec touch {} + \
    && cargo build --release --locked --bin main --bin change-login-email
RUN strip target/x86_64-unknown-linux-musl/release/main \
    target/x86_64-unknown-linux-musl/release/change-login-email
RUN upx --best --lzma target/x86_64-unknown-linux-musl/release/main \
    target/x86_64-unknown-linux-musl/release/change-login-email
RUN useradd -u 50001 -N qa-server
RUN groupadd -g 50001 qa-server

# create readonly dirs


# 1. APP STAGE
FROM scratch
WORKDIR /app
COPY --from=build /volume/target/x86_64-unknown-linux-musl/release/main ./qa-server
# The owner's tool to give an account another login email, run as a one-off container of the
# image qa-server runs, so that it always matches the schema
# (deployment/README.md "The own login", "Login support"):
#     docker run --rm --network qa-pg -e DATABASE_URL --entrypoint /app/change-login-email <image> …
COPY --from=build /volume/target/x86_64-unknown-linux-musl/release/change-login-email ./change-login-email
COPY --from=build /etc/passwd /etc/passwd
COPY --from=build /etc/group /etc/group


USER qa-server
# The server saves open documents on SIGTERM; compose gives it `stop_grace_period`.
STOPSIGNAL SIGTERM
EXPOSE 80
# run it 
ENTRYPOINT ["./qa-server"]
